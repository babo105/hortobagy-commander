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
