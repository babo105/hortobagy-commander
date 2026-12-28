//! The operations of `std::fs` for local paths and for paths on servers.
use crate::{platform, remote, safe};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Default, Debug)]
pub struct Meta {
    pub dir: bool,
    pub link: bool,
    /// Something with content, not a device or a pipe.
    pub file: bool,
    pub len: u64,
    pub time: Option<SystemTime>,
    /// Rights in the Unix way, where there are any.
    pub mode: Option<u32>,
    pub readonly: bool,
}

impl From<std::fs::Metadata> for Meta {
    fn from(m: std::fs::Metadata) -> Meta {
        #[cfg(unix)]
        let mode = Some(std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777);
        #[cfg(not(unix))]
        let mode = None;
        Meta {
            dir: m.is_dir(),
            link: m.file_type().is_symlink(),
            file: m.is_file(),
            len: m.len(),
            time: m.modified().ok(),
            mode,
            readonly: m.permissions().readonly(),
        }
    }
}

pub fn lstat(p: &Path) -> io::Result<Meta> {
    if remote::is(p) { remote::lstat(p) } else { std::fs::symlink_metadata(p).map(Meta::from) }
}

pub fn stat(p: &Path) -> io::Result<Meta> {
    if remote::is(p) { remote::stat(p) } else { std::fs::metadata(p).map(Meta::from) }
}

pub fn exists(p: &Path) -> bool {
    lstat(p).is_ok()
}

pub fn is_dir(p: &Path) -> bool {
    stat(p).is_ok_and(|m| m.dir)
}

pub fn join(dir: &Path, name: impl AsRef<OsStr>) -> PathBuf {
    if remote::is(dir) { remote::join(dir, name.as_ref()) } else { dir.join(name.as_ref()) }
}

pub fn parent(p: &Path) -> Option<PathBuf> {
    if remote::is(p) { remote::parent(p) } else { p.parent().map(PathBuf::from) }
}

pub fn temp_beside(p: &Path) -> PathBuf {
    let t = platform::temp_beside(p);
    match (remote::parent(p), t.file_name()) {
        (Some(d), Some(n)) => remote::join(&d, n),
        _ => t,
    }
}

/// Names with what the directory itself tells about them.
pub fn read_dir(p: &Path) -> io::Result<Vec<(OsString, Meta)>> {
    if remote::is(p) {
        return remote::read_dir(p);
    }
    std::fs::read_dir(p)?
        .map(|e| {
            let e = e?;
            // A file that has just vanished is reported when its turn comes.
            Ok((e.file_name(), e.metadata().map(Meta::from).unwrap_or_default()))
        })
        .collect()
}

pub fn canonical(p: &Path) -> io::Result<PathBuf> {
    if remote::is(p) { remote::canonical(p) } else { p.canonicalize() }
}

pub fn create_dir(p: &Path) -> io::Result<()> {
    if remote::is(p) { remote::create_dir(p) } else { std::fs::create_dir(p) }
}

pub fn create_dir_all(p: &Path) -> io::Result<()> {
    if !remote::is(p) {
        return std::fs::create_dir_all(p);
    }
    if is_dir(p) {
        return Ok(());
    }
    if let Some(d) = remote::parent(p) {
        create_dir_all(&d)?;
    }
    remote::create_dir(p)
}

pub fn remove_dir(p: &Path) -> io::Result<()> {
    if remote::is(p) { remote::remove_dir(p) } else { std::fs::remove_dir(p) }
}

pub fn remove_file(p: &Path) -> io::Result<()> {
    if remote::is(p) {
        return remote::remove_file(p);
    }
    std::fs::remove_file(p).or_else(|e| {
        // Directory links and junctions on Windows are removed as directories.
        let link = cfg!(windows) && std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
        if link { std::fs::remove_dir(p) } else { Err(e) }
    })
}

/// `Ok(false)`: the two are on different volumes, so the file has to be copied.
pub fn rename(src: &Path, dst: &Path, replace: bool) -> io::Result<bool> {
    match (remote::is(src), remote::is(dst)) {
        (true, true) => remote::rename(src, dst, replace),
        (false, false) => match std::fs::rename(src, dst) {
            Err(e) if platform::cross_device(&e) => Ok(false),
            r => r.map(|()| true),
        },
        _ => Ok(false),
    }
}

pub fn make_writable(p: &Path) -> io::Result<()> {
    if remote::is(p) {
        return remote::set_mode(p, remote::stat(p)?.mode.unwrap_or(0o600) | 0o200);
    }
    platform::make_writable(p)
}

/// A server has the rights of Unix, whatever this computer has.
pub const MODES: &[(&str, u32)] = &[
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

pub fn attr_names(p: &Path) -> &'static [(&'static str, u32)] {
    if remote::is(p) { MODES } else { platform::ATTRS }
}

pub fn attrs(p: &Path) -> io::Result<u32> {
    if remote::is(p) {
        return remote::stat(p)?.mode.ok_or_else(|| io::Error::other("The server does not tell the attributes"));
    }
    platform::attrs(p)
}

pub fn set_attrs(p: &Path, a: u32) -> io::Result<()> {
    if remote::is(p) { remote::set_mode(p, a & 0o7777) } else { platform::set_attrs(p, a) }
}

pub fn set_time(p: &Path, t: SystemTime) -> io::Result<()> {
    if remote::is(p) { remote::set_time(p, t) } else { platform::set_time(p, t) }
}

pub fn read_link(p: &Path) -> io::Result<PathBuf> {
    if remote::is(p) { remote::read_link(p) } else { std::fs::read_link(p) }
}

pub fn symlink(target: &Path, link: &Path, dir: bool) -> io::Result<()> {
    if remote::is(link) { remote::symlink(target, link) } else { platform::symlink(target, link, dir) }
}

pub fn open(p: &Path) -> io::Result<Box<dyn Read + Send>> {
    Ok(if remote::is(p) { Box::new(remote::open(p)?) } else { Box::new(std::fs::File::open(p)?) })
}

/// What a file is read from when any part of it may be needed.
pub trait Stream: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> Stream for T {}
pub type Source = Box<dyn Stream>;

/// For the viewers. Files of servers are fetched first, so only their copies come here.
pub fn source(p: &Path) -> io::Result<(Source, u64)> {
    // Files of containers are never fetched: nothing of them may get on the disk.
    if safe::is(p) {
        let r = safe::open(p)?;
        let n = r.len();
        return Ok((Box::new(r), n));
    }
    // Opening a named pipe would wait for ever.
    let m = std::fs::metadata(p)?;
    if !m.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    Ok((Box::new(std::fs::File::open(p)?), m.len()))
}

/// Copies the content, the time and the rights to a new file. `Ok(false)`: `on` wanted to stop.
pub fn copy_file(src: &Path, dst: &Path, mode: Option<u32>, sync: bool, on: platform::OnBytes) -> io::Result<bool> {
    if !remote::is(src) && !remote::is(dst) {
        return platform::copy_file(src, dst, sync, on);
    }
    let m = stat(src)?;
    let mode = mode.or(m.mode).map(|m| m & 0o777);
    let mut rd = open(src)?;
    let mut buf = vec![0; 1 << 18];
    let mut done = 0;
    let mut pump = |out: &mut dyn Write| -> io::Result<bool> {
        loop {
            let n = match rd.read(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                n => n?,
            };
            if n == 0 {
                return Ok(true);
            }
            out.write_all(&buf[..n])?;
            done += n as u64;
            if !on(done) {
                return Ok(false);
            }
        }
    };
    if remote::is(dst) {
        let mut out = remote::create_new(dst, mode)?;
        return Ok(pump(&mut out)? && out.end(mode, m.time, sync).map(|()| true)?);
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode.unwrap_or(0o666));
    let mut out = o.open(dst)?;
    if !pump(&mut out)? {
        return Ok(false);
    }
    if let Some(t) = m.time {
        let _ = out.set_modified(t);
    }
    #[cfg(unix)]
    if let Some(m) = mode {
        out.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(m))?;
    }
    if sync {
        out.sync_all()?;
    }
    Ok(true)
}
