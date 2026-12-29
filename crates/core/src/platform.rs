//! Everything that differs between Windows, macOS and other systems.
use std::io;
use std::path::{Component, Path, PathBuf};

pub struct Disk {
    pub total: u64,
    pub free: u64,
}

/// Resolves `.` and `..` without touching the disk, so that drive letters stay as typed.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

pub fn home() -> PathBuf {
    let v = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(v).map(PathBuf::from).unwrap_or_else(|| root(Path::new(".")))
}

pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("HC_CONFIG") {
        return d.into();
    }
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(home).join("Hortobagy Commander")
    } else if cfg!(target_os = "macos") {
        home().join("Library/Application Support/Hortobagy Commander")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
            .join("hortobagy-commander")
    }
}

/// Where files that extend the program are looked for, the most important place first: beside the program, and
/// among the settings of the user.
pub fn data_dirs(name: &str) -> Vec<PathBuf> {
    let mut all = vec![];
    if let Ok(exe) = std::env::current_exe() {
        // The program may have been started through a link.
        let exe = exe.canonicalize().unwrap_or(exe);
        let beside = exe.parent().unwrap_or(Path::new("")).to_path_buf();
        if cfg!(target_os = "macos") && beside.ends_with("Contents/MacOS") {
            // Beside the application, and in it: the system may start it from another place than where it seems to be.
            all.extend(beside.ancestors().nth(3).map(|d| d.join(name)));
            all.push(beside.with_file_name("Resources").join(name));
        } else {
            all.push(plain(beside).join(name));
        }
    }
    all.push(config_dir().join(name));
    all
}

/// Windows gives real paths as `\\?\C:\...`, which nobody wants to read.
fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if cfg!(windows) && s.as_bytes().get(1) == Some(&b':') => s.into(),
        _ => p,
    }
}

/// The files with this extension, by directory and name. A name that was already in an earlier directory is left out.
pub fn files_in(dirs: &[PathBuf], ext: &str) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = vec![];
    for d in dirs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
        files.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) && p.is_file());
        files.sort();
        files.retain(|p| !all.iter().any(|q| q.file_name() == p.file_name()));
        all.extend(files);
    }
    all
}

/// Root of the drive that holds `p`.
pub fn root(p: &Path) -> PathBuf {
    p.ancestors().last().filter(|r| !r.as_os_str().is_empty()).map(PathBuf::from).unwrap_or_else(|| "/".into())
}

/// A private directory, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> std::io::Result<TempDir> {
        TempDir::new_beside(&std::env::temp_dir().join("x"))
    }
    /// In the directory of another file, so on the same volume.
    pub fn new_beside(p: &Path) -> std::io::Result<TempDir> {
        let p = temp_beside(p);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&p)?;
        Ok(TempDir(p))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A temporary name next to the target, so that the final rename stays on one volume.
pub fn temp_beside(dst: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    dst.with_file_name(format!(".hc-{}-{}.tmp", std::process::id(), n))
}

/// The name the system uses for its trash.
pub const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
#[cfg(not(target_os = "macos"))]
const NO_TRASH: &str = "This drive has no trash. Shift-F8 deletes for good.";

/// Result of the callback of a copy: `false` asks for a stop.
pub type OnBytes<'a> = &'a mut dyn FnMut(u64) -> bool;

#[cfg(not(windows))]
fn copy_data(src: &Path, dst: &Path, sync: bool, on: OnBytes) -> io::Result<bool> {
    use std::io::{Read, Write};
    let mut i = std::fs::File::open(src)?;
    let mut o = std::fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = match i.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            break;
        }
        o.write_all(&buf[..n])?;
        done += n as u64;
        if !on(done) {
            return Ok(false);
        }
    }
    if sync {
        o.sync_all()?;
    }
    Ok(true)
}

#[cfg(windows)]
mod sys {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    pub fn wide(p: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        p.as_ref().encode_wide().chain(Some(0)).collect()
    }

    /// Paths over MAX_PATH need the verbatim prefix for direct Win32 calls.
    fn wide_long(p: &Path) -> Vec<u16> {
        let s = p.as_os_str();
        if s.len() < 240 || p.to_string_lossy().starts_with(r"\\?\") {
            return wide(s);
        }
        let mut v = std::ffi::OsString::new();
        if p.to_string_lossy().starts_with(r"\\") {
            v.push(r"\\?\UNC\");
            v.push(p.to_string_lossy().trim_start_matches('\\'));
        } else {
            v.push(r"\\?\");
            v.push(s);
        }
        wide(v)
    }

    struct Ctx<'a, 'b> {
        on: &'a mut (dyn FnMut(u64) -> bool + 'b),
        stopped: bool,
    }

    unsafe extern "system" fn progress(
        _total: i64,
        done: i64,
        _ssize: i64,
        _sdone: i64,
        _stream: u32,
        _reason: u32,
        _src: windows_sys::Win32::Foundation::HANDLE,
        _dst: windows_sys::Win32::Foundation::HANDLE,
        data: *const c_void,
    ) -> u32 {
        let ctx = unsafe { &mut *(data as *mut Ctx) };
        if (ctx.on)(done as u64) {
            0 // PROGRESS_CONTINUE
        } else {
            ctx.stopped = true;
            1 // PROGRESS_CANCEL
        }
    }

    /// CopyFileEx keeps attributes, time stamps and alternate data streams.
    pub fn copy_file(src: &Path, dst: &Path, sync: bool, on: OnBytes) -> io::Result<bool> {
        let (s, d) = (wide_long(src), wide_long(dst));
        let mut ctx = Ctx { on, stopped: false };
        let ok = unsafe {
            CopyFileExW(
                s.as_ptr(),
                d.as_ptr(),
                Some(progress),
                &mut ctx as *mut Ctx as *const c_void,
                std::ptr::null_mut(),
                COPY_FILE_FAIL_IF_EXISTS,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return if ctx.stopped { Ok(false) } else { Err(e) };
        }
        if sync {
            // A read-only copy cannot be opened for writing; its data is flushed by the system.
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst) {
                f.sync_all()?;
            }
        }
        Ok(true)
    }

    pub fn disk(p: &Path) -> Option<Disk> {
        let (mut free, mut total, mut all) = (0u64, 0u64, 0u64);
        let w = wide(p);
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut all) };
        (ok != 0).then_some(Disk { total, free })
    }

    pub fn label(p: &Path) -> Option<String> {
        let w = wide(root(p));
        let mut name = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        let n = name.iter().position(|c| *c == 0)?;
        (ok != 0 && n > 0).then(|| String::from_utf16_lossy(&name[..n]))
    }

    pub fn drives() -> Vec<(String, PathBuf)> {
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| {
                let c = (b'A' + i) as char;
                (c.to_string(), PathBuf::from(format!("{c}:\\")))
            })
            .collect()
    }

    pub fn open(p: &Path) -> io::Result<()> {
        let (f, d) = (wide(p), wide(p.parent().unwrap_or(p)));
        let r = unsafe {
            ShellExecuteW(std::ptr::null_mut(), std::ptr::null(), f.as_ptr(), std::ptr::null(), d.as_ptr(), 1)
        };
        if r as usize > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!("No program is associated with this file (code {})", r as usize)))
        }
    }

    pub fn is_hidden(m: &std::fs::Metadata, _name: &str) -> bool {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }

    pub fn is_exec(p: &Path, _m: &std::fs::Metadata) -> bool {
        let e = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        matches!(e.as_str(), "exe" | "com" | "bat" | "cmd")
    }

    /// Windows (not console) programs are started on their own, without waiting for them.
    pub fn is_gui_program(p: &Path) -> bool {
        use std::io::{Read, Seek, SeekFrom};
        let read = || -> io::Result<bool> {
            let mut f = std::fs::File::open(p)?;
            let mut b = [0u8; 64];
            f.read_exact(&mut b)?;
            if &b[..2] != b"MZ" {
                return Ok(false);
            }
            let pe = u32::from_le_bytes([b[60], b[61], b[62], b[63]]) as u64;
            let mut h = [0u8; 94];
            f.seek(SeekFrom::Start(pe))?;
            f.read_exact(&mut h)?;
            Ok(&h[..4] == b"PE\0\0" && h[92] == 2)
        };
        read().unwrap_or(false)
    }

    pub fn symlink(target: &Path, link: &Path, dir: bool) -> io::Result<()> {
        if dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

    pub fn make_writable(p: &Path) -> io::Result<()> {
        let mut perm = std::fs::symlink_metadata(p)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(p, perm)
    }

    pub fn cross_device(e: &io::Error) -> bool {
        e.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }

    /// Moves a file or directory to the Recycle Bin.
    pub fn trash(p: &Path) -> io::Result<()> {
        use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        use windows_sys::Win32::UI::Shell::*;
        // On other drives the shell would delete the file for good without a word.
        if unsafe { GetDriveTypeW(wide(root(p)).as_ptr()) } != 3 {
            return Err(io::Error::other(NO_TRASH));
        }
        // The list ends with a second zero. The shell does not know verbatim paths.
        let mut from = wide(p);
        if from.len() > 260 {
            return Err(io::Error::other("The path is too long for the Recycle Bin"));
        }
        from.push(0);
        let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // The warning appears if the file does not fit in the bin.
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
        let r = unsafe {
            let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let r = SHFileOperationW(&mut op);
            if com >= 0 {
                CoUninitialize();
            }
            r
        };
        match r {
            0 if op.fAnyOperationsAborted == 0 => Ok(()),
            0 => Err(io::Error::other("The file was not moved to the Recycle Bin")),
            // Codes of its own below 0xB8, for example 0x78 for no right.
            r => Err(io::Error::other(format!("The file could not be moved to the Recycle Bin (code {r:#x})"))),
        }
    }

    pub const ATTRS: &[(&str, u32)] = &[
        ("Read only", FILE_ATTRIBUTE_READONLY),
        ("Hidden", FILE_ATTRIBUTE_HIDDEN),
        ("System", FILE_ATTRIBUTE_SYSTEM),
        ("Archive", FILE_ATTRIBUTE_ARCHIVE),
    ];

    pub fn attrs(p: &Path) -> io::Result<u32> {
        match unsafe { GetFileAttributesW(wide_long(p).as_ptr()) } {
            INVALID_FILE_ATTRIBUTES => Err(io::Error::last_os_error()),
            a => Ok(a),
        }
    }

    pub fn set_attrs(p: &Path, a: u32) -> io::Result<()> {
        // Only these can be set this way.
        let a = a & ATTRS.iter().fold(FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, |m, x| m | x.1);
        let a = if a == 0 { FILE_ATTRIBUTE_NORMAL } else { a };
        if unsafe { SetFileAttributesW(wide_long(p).as_ptr(), a) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn set_time(p: &Path, t: std::time::SystemTime) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(p)?
            .set_modified(t)
    }
}

#[cfg(not(windows))]
mod sys {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    fn cstr(p: &Path) -> io::Result<CString> {
        CString::new(p.as_os_str().as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    #[cfg(target_os = "macos")]
    pub fn copy_file(src: &Path, dst: &Path, sync: bool, on: OnBytes) -> io::Result<bool> {
        let (s, d) = (cstr(src)?, cstr(dst)?);
        // On one APFS volume a clone is instant and keeps every attribute.
        if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
            return Ok(true);
        }
        if !copy_data(src, dst, sync, on)? {
            return Ok(false);
        }
        let r = unsafe { libc::copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_METADATA) };
        if r != 0 {
            // The target volume may not support ACLs or extended attributes.
            keep_meta(src, dst)?;
        }
        Ok(true)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn copy_file(src: &Path, dst: &Path, sync: bool, on: OnBytes) -> io::Result<bool> {
        if !copy_data(src, dst, sync, on)? {
            return Ok(false);
        }
        keep_meta(src, dst)?;
        Ok(true)
    }

    fn keep_meta(src: &Path, dst: &Path) -> io::Result<()> {
        let m = std::fs::metadata(src)?;
        let f = std::fs::File::open(dst)?;
        // Some file systems (FAT, network shares) refuse these; the data is already copied.
        if let Ok(t) = m.modified() {
            let _ = f.set_modified(t);
        }
        let _ = f.set_permissions(m.permissions());
        Ok(())
    }

    #[allow(clippy::unnecessary_cast)]
    pub fn disk(p: &Path) -> Option<Disk> {
        let c = cstr(p).ok()?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return None;
        }
        let u = s.f_frsize as u64;
        Some(Disk { total: s.f_blocks as u64 * u, free: s.f_bavail as u64 * u })
    }

    pub fn label(_p: &Path) -> Option<String> {
        None
    }

    pub fn drives() -> Vec<(String, PathBuf)> {
        let mut v = vec![("/".to_string(), PathBuf::from("/")), ("~ Home".to_string(), home())];
        for base in ["/Volumes", "/media", "/mnt"] {
            let Ok(rd) = std::fs::read_dir(base) else { continue };
            let mut l: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            l.sort();
            v.extend(l.into_iter().map(|p| (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), p)));
        }
        v
    }

    pub fn open(p: &Path) -> io::Result<()> {
        let prog = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let mut child = std::process::Command::new(prog)
            .arg(p)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    pub fn is_hidden(_m: &std::fs::Metadata, name: &str) -> bool {
        name.starts_with('.')
    }

    pub fn is_exec(_p: &Path, m: &std::fs::Metadata) -> bool {
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }

    pub fn is_gui_program(_p: &Path) -> bool {
        false
    }

    pub fn symlink(target: &Path, link: &Path, _dir: bool) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Unix deletes and replaces read-only files through the directory's rights.
    pub fn make_writable(_p: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn cross_device(e: &io::Error) -> bool {
        e.raw_os_error() == Some(libc::EXDEV)
    }

    #[cfg(target_os = "macos")]
    pub fn trash(p: &Path) -> io::Result<()> {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let s = p.to_str().ok_or_else(|| io::Error::other("The Trash cannot take this name"))?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(s));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|e| io::Error::other(e.localizedDescription().to_string()))
    }

    /// The home trash of the freedesktop.org specification. Files of other volumes are refused.
    #[cfg(not(target_os = "macos"))]
    pub fn trash(p: &Path) -> io::Result<()> {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"));
        let (files, info) = (data.join("Trash/files"), data.join("Trash/info"));
        std::fs::create_dir_all(&files)?;
        std::fs::create_dir_all(&info)?;
        let name = p.file_name().ok_or_else(|| io::Error::other(NO_TRASH))?;
        let path: String = p.as_os_str().as_bytes().iter().map(|b| match b {
            b if b.is_ascii_alphanumeric() || b"/._-~".contains(b) => (*b as char).to_string(),
            b => format!("%{b:02X}"),
        }).collect();
        let text = format!("[Trash Info]\nPath={path}\nDeletionDate={}\n", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"));
        for i in 1.. {
            let mut to = name.to_os_string();
            if i > 1 {
                to.push(format!(".{i}"));
            }
            let mut note = to.clone();
            note.push(".trashinfo");
            let note = info.join(note);
            // Creating the note reserves the name.
            match std::fs::File::create_new(&note) {
                Ok(mut f) => std::io::Write::write_all(&mut f, text.as_bytes())?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
            return std::fs::rename(p, files.join(to)).map_err(|e| {
                let _ = std::fs::remove_file(&note);
                if cross_device(&e) { io::Error::other(NO_TRASH) } else { e }
            });
        }
        unreachable!()
    }

    pub const ATTRS: &[(&str, u32)] = &[
        ("Owner:  read", 0o400),
        ("        write", 0o200),
        ("        execute", 0o100),
        ("Group:  read", 0o040),
        ("        write", 0o020),
        ("        execute", 0o010),
        ("Others: read", 0o004),
        ("        write", 0o002),
        ("        execute", 0o001),
    ];

    pub fn attrs(p: &Path) -> io::Result<u32> {
        Ok(std::fs::metadata(p)?.permissions().mode() & 0o7777)
    }

    pub fn set_attrs(p: &Path, a: u32) -> io::Result<()> {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(a & 0o7777))
    }

    /// Works by name, because a file without the right to read cannot be opened.
    pub fn set_time(p: &Path, t: std::time::SystemTime) -> io::Result<()> {
        let t = chrono::DateTime::<chrono::Utc>::from(t);
        let mut v: [libc::timespec; 2] = unsafe { std::mem::zeroed() };
        v[0].tv_nsec = libc::UTIME_OMIT as _;
        v[1].tv_sec = t.timestamp() as _;
        v[1].tv_nsec = t.timestamp_subsec_nanos() as _;
        if unsafe { libc::utimensat(libc::AT_FDCWD, cstr(p)?.as_ptr(), v.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub use sys::*;

/// Quotes a file name for the system's command interpreter if it needs it.
pub fn quote(name: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "._-/:+,@=".contains(c) || (cfg!(windows) && "\\~#$".contains(c));
    if !name.is_empty() && name.chars().all(safe) {
        name.to_string()
    } else if cfg!(windows) {
        format!("\"{name}\"")
    } else {
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

/// A canonical path as people write it: Windows puts `\\?\` before those.
pub fn shown(p: &Path) -> PathBuf {
    let t = p.to_string_lossy();
    match (t.strip_prefix(r"\\?\UNC\"), t.strip_prefix(r"\\?\")) {
        (Some(s), _) => format!(r"\\{s}").into(),
        (_, Some(s)) if s.get(1..2) == Some(":") => s.into(),
        _ => p.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("/../..")), PathBuf::from("/"));
    }

    #[cfg(unix)]
    #[test]
    fn quotes_for_sh() {
        assert_eq!(quote("plain.txt"), "plain.txt");
        assert_eq!(quote("it's $(rm)"), r"'it'\''s $(rm)'");
    }
}
