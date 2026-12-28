//! Files on SFTP servers. They have paths like `sftp://user@host/dir/file`, so that most of the
//! program does not have to know about them; see `vfs`. Everything here blocks.
//! Open encrypted containers, `hcv://name/dir/file`, take the same way; see `safe`.
use crate::panel::Entry;
use crate::safe;
use crate::ssh::{self, Client, Past};
use crate::vfs::Meta;
use russh_sftp::client::error::Error;
use russh_sftp::client::fs::File;
use russh_sftp::client::{Config, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpString, StatusCode};
use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("threads for the network")
});

pub fn wait<F: Future>(f: F) -> F::Output {
    RT.block_on(f)
}

// ---------------------------------------------------------------- paths

fn bytes(p: &Path) -> Vec<u8> {
    let mut b = p.as_os_str().as_encoded_bytes().to_vec();
    if cfg!(windows) {
        b.iter_mut().filter(|c| **c == b'\\').for_each(|c| *c = b'/');
    }
    b
}

#[cfg(unix)]
fn os(b: Vec<u8>) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(b)
}
#[cfg(not(unix))]
fn os(b: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&b).into_owned().into()
}

pub fn is(p: &Path) -> bool {
    bytes(p).starts_with(b"sftp:/") || safe::is(p)
}

fn scheme(p: &Path) -> &'static str {
    if safe::is(p) { safe::SCHEME } else { "sftp" }
}

/// Host (with user and port, as typed) or container, and path. An empty path is the home directory.
pub fn split(p: &Path) -> Option<(String, Vec<u8>)> {
    let b = bytes(p);
    let b = b.strip_prefix(b"sftp:/").or_else(|| b.strip_prefix(b"hcv:/"))?;
    let b = &b[b.iter().take_while(|c| **c == b'/').count()..];
    let n = b.iter().position(|c| *c == b'/').unwrap_or(b.len());
    (n > 0).then(|| (String::from_utf8_lossy(&b[..n]).into_owned(), b[n..].to_vec()))
}

fn make(scheme: &str, host: &str, path: &[u8]) -> PathBuf {
    os([scheme.as_bytes(), b"://", host.as_bytes(), path].concat()).into()
}

/// Resolves `.` and `..`.
fn clean(path: &[u8]) -> Vec<u8> {
    let mut v: Vec<&[u8]> = vec![];
    for part in path.split(|c| *c == b'/') {
        match part {
            b"" | b"." => {}
            b".." => drop(v.pop()),
            p => v.push(p),
        }
    }
    [b"/", &v.join(&b'/')[..]].concat()
}

pub fn root(p: &Path) -> Option<PathBuf> {
    split(p).map(|(h, _)| make(scheme(p), &h, b"/"))
}

pub fn parent(p: &Path) -> Option<PathBuf> {
    let (h, path) = split(p)?;
    let path = path.strip_suffix(b"/").unwrap_or(&path);
    let i = path.iter().rposition(|c| *c == b'/')?;
    Some(make(scheme(p), &h, &path[..i.max(1)]))
}

pub fn join(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let Some((h, mut path)) = split(dir) else { return dir.join(name) };
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend(name.as_encoded_bytes());
    make(scheme(dir), &h, &path)
}

/// The path that the user means by `to` in the directory `dir`, if it is on a server.
pub fn typed(dir: &Path, to: &str) -> Option<PathBuf> {
    for scheme in ["sftp", safe::SCHEME] {
        let n = scheme.len() + 2;
        if to.get(..n).is_some_and(|s| s.eq_ignore_ascii_case(&format!("{scheme}:/"))) {
            let (h, path) = split(Path::new(&format!("{scheme}:/{}", &to[n..])))?;
            // A container has no home directory.
            let home = path.is_empty() && scheme != safe::SCHEME;
            return Some(if home { make(scheme, &h, b"") } else { make(scheme, &h, &clean(&path)) });
        }
    }
    let local = to.starts_with(['/', '~']) || (cfg!(windows) && (to.starts_with('\\') || to.get(1..2) == Some(":")));
    if local || !is(dir) {
        return None;
    }
    let (h, path) = split(&join(dir, to.as_ref()))?;
    Some(make(scheme(dir), &h, &clean(&path)))
}

// ---------------------------------------------------------------- connections

pub struct Conn {
    ssh: russh::client::Handle<Client>,
    sftp: SftpSession,
}

static CONNS: Mutex<Vec<(String, Arc<Conn>)>> = Mutex::new(vec![]);
/// How to log in again when a connection breaks. Kept in memory only.
static PAST: LazyLock<Mutex<HashMap<String, Arc<Past>>>> = LazyLock::new(Default::default);

pub async fn start(ssh: russh::client::Handle<Client>) -> Result<Conn, String> {
    let ch = ssh.channel_open_session().await.map_err(|e| e.to_string())?;
    ch.request_subsystem(true, "sftp").await.map_err(|e| e.to_string())?;
    let cfg = Config { max_concurrent_writes: 64, request_timeout_secs: 60, ..Default::default() };
    let sftp = SftpSession::new_with_config(ch.into_stream(), cfg).await;
    Ok(Conn { ssh, sftp: sftp.map_err(|e| format!("The server does not offer SFTP ({e})"))? })
}

pub fn keep(host: &str, c: Conn, past: Past) {
    PAST.lock().unwrap().insert(host.into(), Arc::new(past));
    let mut v = CONNS.lock().unwrap();
    v.retain(|x| x.0 != host);
    v.push((host.into(), Arc::new(c)));
}

/// The connection to a host; if it is broken, a new one in the same way as before.
fn conn(host: &str) -> io::Result<Arc<Conn>> {
    // Held on purpose while connecting, so that it happens only once.
    let mut v = CONNS.lock().unwrap();
    if let Some((_, c)) = v.iter().find(|x| x.0 == host) {
        if !c.ssh.is_closed() {
            return Ok(c.clone());
        }
    }
    let past = PAST.lock().unwrap().get(host).cloned();
    let past = past.ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "There is no connection to the server"))?;
    let c = wait(ssh::again(&past)).map_err(|e| {
        io::Error::new(io::ErrorKind::NotConnected, format!("The connection to the server is lost: {e}"))
    })?;
    let c = Arc::new(c);
    v.retain(|x| x.0 != host);
    v.push((host.into(), c.clone()));
    Ok(c)
}

pub fn connected(host: &str) -> bool {
    conn(host).is_ok()
}

fn fail(e: Error) -> io::Error {
    use io::ErrorKind::*;
    match e {
        Error::Status(s) => {
            let (kind, text) = match s.status_code {
                StatusCode::NoSuchFile => (NotFound, "No such file or directory on the server"),
                StatusCode::PermissionDenied => (PermissionDenied, "The server denied permission"),
                StatusCode::OpUnsupported => (Unsupported, "The server does not support this"),
                _ => (Other, ""),
            };
            if text.is_empty() {
                io::Error::new(kind, Refused(s.error_message))
            } else {
                io::Error::new(kind, text)
            }
        }
        Error::Timeout => io::Error::new(TimedOut, "The server does not answer"),
        e => io::Error::other(e.to_string()),
    }
}

/// The answer of a server that tells no reason. It can be anything, for example another volume.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "The server refused it: {}", self.0)
    }
}
impl std::error::Error for Refused {}

fn at(p: &Path) -> io::Result<(Arc<Conn>, SftpString)> {
    let (h, path) = split(p).ok_or_else(|| io::Error::other("This is not a path on a server"))?;
    Ok((conn(&h)?, if path.is_empty() { ".".into() } else { path.into() }))
}

// ---------------------------------------------------------------- files

fn meta(a: &FileAttributes) -> Meta {
    Meta {
        dir: a.is_dir(),
        link: a.is_symlink(),
        file: a.permissions.is_none() || a.is_regular(),
        len: a.size.unwrap_or(0),
        time: a.mtime.map(|t| SystemTime::UNIX_EPOCH + Duration::from_secs(t.into())),
        mode: a.permissions.map(|p| p & 0o7777),
        readonly: a.permissions.is_some_and(|p| p & 0o222 == 0),
    }
}

fn attributes(mode: Option<u32>, time: Option<SystemTime>) -> FileAttributes {
    let mut a = FileAttributes { size: None, uid: None, gid: None, permissions: mode, ..FileAttributes::empty() };
    let secs = time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).and_then(|d| u32::try_from(d.as_secs()).ok());
    // The protocol has only a common flag for the two times.
    (a.mtime, a.atime) = (secs, secs);
    a
}

pub fn lstat(p: &Path) -> io::Result<Meta> {
    if safe::is(p) {
        return safe::lstat(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.symlink_metadata(path)).map(|a| meta(&a)).map_err(fail)
}

pub fn stat(p: &Path) -> io::Result<Meta> {
    if safe::is(p) {
        return safe::stat(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.metadata(path)).map(|a| meta(&a)).map_err(fail)
}

pub fn read_dir(p: &Path) -> io::Result<Vec<(OsString, Meta)>> {
    if safe::is(p) {
        return safe::read_dir(p);
    }
    let (c, path) = at(p)?;
    let list = wait(c.sftp.read_dir(path)).map_err(fail)?;
    // A name with a separator could lead anywhere.
    let bad = |n: &[u8]| n.is_empty() || n.contains(&b'/') || (cfg!(windows) && n.contains(&b'\\'));
    Ok(list.map(|e| (e.file_name(), e.metadata())).filter(|e| !bad(&e.0)).map(|(n, a)| (os(n.into_bytes()), meta(&a))).collect())
}

/// What a panel shows, with the way up at the beginning.
pub fn entries(p: &Path) -> io::Result<Vec<Entry>> {
    if safe::is(p) {
        return safe::entries(p);
    }
    let mut list = read_dir(p)?;
    // Where the links lead, many at a time: each question is a journey to the server.
    let links: Vec<usize> = (0..list.len()).filter(|i| list[*i].1.link).collect();
    for some in links.chunks(64) {
        let tasks: io::Result<Vec<_>> = some
            .iter()
            .map(|i| {
                let (c, path) = at(&join(p, &list[*i].0))?;
                Ok((*i, RT.spawn(async move { c.sftp.metadata(path).await })))
            })
            .collect();
        for (i, t) in tasks? {
            if let Ok(Ok(a)) = wait(t) {
                list[i].1 = Meta { link: true, ..meta(&a) };
            }
        }
    }
    Ok(to_entries(list))
}

/// The lines of a panel, with the way up first.
pub fn to_entries(list: Vec<(OsString, Meta)>) -> Vec<Entry> {
    let entry = |os: OsString, m: Meta| {
        let name = os.to_string_lossy().into_owned();
        Entry {
            dir: m.dir,
            link: m.link,
            hidden: name.starts_with('.') && name != "..",
            exec: false,
            size: if m.dir { 0 } else { m.len },
            time: m.time,
            mode: m.mode,
            sel: false,
            name,
            os,
        }
    };
    let up = entry("..".into(), Meta { dir: true, ..Meta::default() });
    std::iter::once(up).chain(list.into_iter().map(|(n, m)| entry(n, m))).collect()
}

/// The path with the links resolved.
pub fn canonical(p: &Path) -> io::Result<PathBuf> {
    if safe::is(p) {
        return safe::canonical(p);
    }
    let (h, _) = split(p).ok_or_else(|| io::Error::other("This is not a path on a server"))?;
    let (c, path) = at(p)?;
    let path = wait(c.sftp.canonicalize(path)).map_err(fail)?;
    Ok(make("sftp", &h, &clean(path.as_bytes())))
}

pub fn create_dir(p: &Path) -> io::Result<()> {
    if safe::is(p) {
        return safe::create_dir(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.create_dir(path)).map_err(fail)
}

pub fn remove_file(p: &Path) -> io::Result<()> {
    if safe::is(p) {
        return safe::remove(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.remove_file(path)).map_err(fail)
}

pub fn remove_dir(p: &Path) -> io::Result<()> {
    if safe::is(p) {
        return safe::remove(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.remove_dir(path)).map_err(fail)
}

pub fn read_link(p: &Path) -> io::Result<PathBuf> {
    if safe::is(p) {
        return safe::read_link(p);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.read_link(path)).map(|t| os(t.into_bytes()).into()).map_err(fail)
}

pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    if safe::is(link) {
        return safe::symlink(target, link);
    }
    let (c, path) = at(link)?;
    // OpenSSH, and everyone after it, takes the two in the opposite order to the standard.
    wait(c.sftp.symlink(bytes(target), path)).map_err(fail)
}

pub fn set_mode(p: &Path, mode: u32) -> io::Result<()> {
    if safe::is(p) {
        return safe::set_mode(p, mode);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.set_metadata(path, attributes(Some(mode), None))).map_err(fail)
}

pub fn set_time(p: &Path, t: SystemTime) -> io::Result<()> {
    if safe::is(p) {
        return safe::set_time(p, t);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.set_metadata(path, attributes(None, Some(t)))).map_err(fail)
}

/// Renames on one server. `Ok(false)`: the server cannot do it, perhaps because of another volume.
pub fn rename(src: &Path, dst: &Path, replace: bool) -> io::Result<bool> {
    if safe::is(src) || safe::is(dst) {
        return safe::rename(src, dst, replace);
    }
    let (c, from) = at(src)?;
    let (d, to) = at(dst)?;
    if !Arc::ptr_eq(&c, &d) {
        return Ok(false);
    }
    let end = |r: Result<(), Error>| match r.map_err(fail) {
        Err(e) if e.get_ref().is_some_and(|e| e.is::<Refused>()) => Ok(false),
        r => r.map(|()| true),
    };
    if !replace {
        return end(wait(c.sftp.rename(from, to)));
    }
    match wait(c.sftp.posix_rename(from.clone(), to.clone())) {
        Ok(true) => return Ok(true),
        Ok(false) => {}
        Err(e) => return end(Err(e)),
    }
    // This server renames only to a free name. The old file stays until the new one is in its place.
    let old = crate::vfs::temp_beside(dst);
    let (_, old) = at(&old)?;
    let had = wait(c.sftp.rename(to.clone(), old.clone())).is_ok();
    let r = end(wait(c.sftp.rename(from, to.clone())));
    if had {
        if matches!(r, Ok(true)) {
            let _ = wait(c.sftp.remove_file(old));
        } else {
            let _ = wait(c.sftp.rename(old, to));
        }
    }
    r
}

// Only a few of these exist at a time.
#[allow(clippy::large_enum_variant)]
pub enum Reader {
    Far(File),
    Safe(hc_vault::Reader),
}

// Only a few of these exist at a time.
#[allow(clippy::large_enum_variant)]
pub enum Writer {
    Far(File),
    Safe(hc_vault::Writer),
}

pub fn open(p: &Path) -> io::Result<Reader> {
    if safe::is(p) {
        return safe::open(p).map(Reader::Safe);
    }
    let (c, path) = at(p)?;
    wait(c.sftp.open(path)).map(Reader::Far).map_err(fail)
}

pub fn create_new(p: &Path, mode: Option<u32>) -> io::Result<Writer> {
    if safe::is(p) {
        return safe::create_new(p).map(Writer::Safe);
    }
    let (c, path) = at(p)?;
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    wait(c.sftp.open_with_flags_and_attributes(path, flags, attributes(mode, None))).map(Writer::Far).map_err(fail)
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Reader::Far(f) => wait(f.read(buf)),
            Reader::Safe(f) => f.read(buf),
        }
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Writer::Far(f) => wait(f.write(buf)),
            Writer::Safe(f) => f.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Writer::Far(f) => wait(f.flush()),
            Writer::Safe(f) => f.flush(),
        }
    }
}

impl Writer {
    /// Waits until the server has everything. A container is committed later, see `safe::flush`.
    pub fn end(self, mode: Option<u32>, time: Option<SystemTime>, sync: bool) -> io::Result<()> {
        let mut f = match self {
            Writer::Safe(f) => return Ok(f.finish(time, mode, 0)?),
            Writer::Far(f) => f,
        };
        wait(async {
            f.flush().await?;
            if sync {
                f.sync_all().await.map_err(fail)?;
            }
            // Some servers do not know these. The content is what matters.
            let _ = f.set_metadata(attributes(mode, time)).await;
            f.close().await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_on_servers() {
        let p = |s: &str| PathBuf::from(s);
        assert!(is(&p("sftp://a@b/c")) && !is(&p("/sftp:/a")) && !is(&p("sftp")));
        // What is left of the two slashes after some path functions is enough.
        assert_eq!(split(&p("sftp:/a@b:22/c/d")), Some(("a@b:22".into(), b"/c/d".to_vec())));
        assert_eq!(split(&p("sftp://b")), Some(("b".into(), vec![])));
        assert_eq!(parent(&p("sftp://b/c/d")), Some(p("sftp://b/c")));
        assert_eq!(parent(&p("sftp://b/c")).unwrap().to_str(), Some("sftp://b/"));
        assert_eq!(parent(&p("sftp://b/")), None);
        assert_eq!(join(&p("sftp://b/"), "x".as_ref()).to_str(), Some("sftp://b/x"));
        assert_eq!(join(&p("sftp://b/c"), "x y".as_ref()).to_str(), Some("sftp://b/c/x y"));
        let t = |d: &str, s: &str| typed(&p(d), s).map(|p| p.to_str().unwrap().to_string());
        assert_eq!(t("/l", "SFTP://b/c/../d/"), Some("sftp://b/d".into()));
        assert_eq!(t("/l", "sftp://b"), Some("sftp://b".into()));
        assert_eq!(t("/l", "x"), None);
        assert_eq!(t("sftp://b/c", "x/y"), Some("sftp://b/c/x/y".into()));
        assert_eq!(t("sftp://b/c", "../../../x"), Some("sftp://b/x".into()));
        assert_eq!(t("sftp://b/c", "/x"), None);
        assert_eq!(t("sftp://b/c", "~/x"), None);
    }
}
