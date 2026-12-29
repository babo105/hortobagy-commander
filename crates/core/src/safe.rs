//! Encrypted containers that are open. Their files have paths like `hcv://name/dir/file` and are
//! reached through `remote`, like those of a server.
use crate::panel::Entry;
use crate::platform;
use crate::remote::split;
use crate::vfs::Meta;
use hc_vault::{Info, Reader, Seen, Vault, Writer};
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

pub const SCHEME: &str = "hcv";

struct Open {
    name: String,
    vault: Arc<Vault>,
    /// The last error of writing in the background, until it is shown.
    trouble: Option<String>,
}

static OPEN: Mutex<Vec<Open>> = Mutex::new(vec![]);
/// Held while the background thread holds a container.
static WRITING: Mutex<()> = Mutex::new(());

pub fn is(p: &Path) -> bool {
    let b = p.as_os_str().as_encoded_bytes();
    b.starts_with(b"hcv:/") || (cfg!(windows) && b.starts_with(b"hcv:\\"))
}

pub fn root(name: &str) -> PathBuf {
    format!("{SCHEME}://{name}/").into()
}

/// Which states of the containers this computer has seen.
pub fn seen() -> Seen {
    Seen(platform::config_dir().join("containers.seen"))
}

pub fn get(name: &str) -> Option<Arc<Vault>> {
    OPEN.lock().unwrap().iter().find(|o| o.name == name).map(|o| o.vault.clone())
}

/// Name of the open container that is in this file of the disk.
pub fn at_file(p: &Path) -> Option<String> {
    let g = OPEN.lock().unwrap();
    if g.is_empty() {
        return None;
    }
    let p = p.canonicalize().ok()?;
    g.iter().find(|o| o.vault.path == p).map(|o| o.name.clone())
}

/// An open container is this file, or somewhere in this directory. Changing it would harm the container.
pub fn in_use(p: &Path) -> bool {
    let g = OPEN.lock().unwrap();
    if g.is_empty() || crate::remote::is(p) {
        return false;
    }
    p.canonicalize().is_ok_and(|p| g.iter().any(|o| o.vault.path.starts_with(&p)))
}

pub fn space(name: &str) -> Option<(u64, u64)> {
    get(name).map(|v| v.space())
}

/// Makes the container reachable. Gives its name in the paths.
pub fn keep(v: Arc<Vault>) -> String {
    let stem = v.path.file_stem().unwrap_or_default().to_string_lossy().replace([':', '/', '\\'], "_");
    let mut g = OPEN.lock().unwrap();
    let names = std::iter::once(stem.clone()).chain((2..).map(|i| format!("{stem}-{i}")));
    let name = names.into_iter().find(|n| !g.iter().any(|o| o.name == *n)).unwrap();
    if g.is_empty() {
        std::thread::spawn(write_back);
    }
    g.push(Open { name: name.clone(), vault: v, trouble: None });
    name
}

fn write_all() {
    // Weak, so that a container can be closed while another one is being written.
    let all: Vec<Weak<Vault>> = OPEN.lock().unwrap().iter().map(|o| Arc::downgrade(&o.vault)).collect();
    for v in all {
        let _writing = WRITING.lock().unwrap();
        let Some(v) = v.upgrade() else { continue };
        if let Err(e) = v.tick() {
            let mut g = OPEN.lock().unwrap();
            if let Some(o) = g.iter_mut().find(|o| Arc::ptr_eq(&o.vault, &v)) {
                o.trouble = Some(format!("{}: {e}", o.name));
            }
        }
        // Before the guard, for `close`.
        drop(v);
    }
}

/// Commits the changes a little after they were made, as long as a container is open.
fn write_back() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        write_all();
        if OPEN.lock().unwrap().is_empty() {
            // `keep` starts another thread for the next container.
            return;
        }
    }
}

pub fn troubles(names: &[String]) -> Option<String> {
    let mut g = OPEN.lock().unwrap();
    g.iter_mut().filter(|o| names.contains(&o.name)).find_map(|o| o.trouble.take())
}

/// Writes everything and forgets the keys.
pub fn close(name: &str) -> io::Result<()> {
    let Some(v) = get(name) else { return Ok(()) };
    let r = flush_vault(&v);
    OPEN.lock().unwrap().retain(|o| o.name != name);
    drop(v);
    // The background thread may still hold it, and with it the lock on the file.
    drop(WRITING.lock().unwrap());
    r
}

fn flush_vault(v: &Vault) -> io::Result<()> {
    v.commit()?;
    // Without this only the warning about old copies is lost.
    let _ = seen().record(&v.mark());
    Ok(())
}

/// What was written to this path so far survives a power cut.
pub fn flush(p: &Path) -> io::Result<()> {
    if is(p) { Ok(at(p)?.0.commit()?) } else { Ok(()) }
}

/// The container and the path in it.
fn at(p: &Path) -> io::Result<(Arc<Vault>, String)> {
    let (name, path) = split(p).ok_or(ErrorKind::InvalidInput)?;
    let v = get(&name).ok_or_else(|| io::Error::other("This container is closed"))?;
    let path = String::from_utf8(path).map_err(|_| io::Error::other("This name is not possible in a container"))?;
    Ok((v, path))
}

fn meta(i: Info) -> Meta {
    // From Windows there are no rights, but Unix will need some.
    let mode = i.mode.unwrap_or(if i.dir { 0o755 } else { 0o644 });
    Meta { dir: i.dir, link: i.link, file: !i.dir && !i.link, len: i.len, time: i.time, mode: Some(mode), readonly: mode & 0o200 == 0 }
}

pub fn lstat(p: &Path) -> io::Result<Meta> {
    let (v, path) = at(p)?;
    Ok(meta(v.info(&path)?))
}

/// Links lead only to places in the same container.
fn follow(v: &Vault, path: &str) -> io::Result<String> {
    let mut path = path.to_string();
    for _ in 0..40 {
        if !v.info(&path)?.link {
            return Ok(path);
        }
        let to = v.read_link(&path)?.replace('\\', "/");
        let mut parts: Vec<&str> = path.split('/').collect();
        parts.pop();
        if to.starts_with('/') {
            return Err(ErrorKind::NotFound.into());
        }
        for s in to.split('/') {
            match s {
                ".." => drop(parts.pop()),
                "." | "" => {}
                s => parts.push(s),
            }
        }
        path = parts.join("/");
    }
    Err(io::Error::other("The link leads to itself"))
}

pub fn stat(p: &Path) -> io::Result<Meta> {
    let (v, path) = at(p)?;
    Ok(meta(v.info(&follow(&v, &path)?)?))
}

pub fn canonical(p: &Path) -> io::Result<PathBuf> {
    let (v, path) = at(p)?;
    let name = split(p).unwrap_or_default().0;
    Ok(format!("{SCHEME}://{name}/{}", follow(&v, &path)?.trim_start_matches('/')).into())
}

pub fn read_dir(p: &Path) -> io::Result<Vec<(OsString, Meta)>> {
    let (v, path) = at(p)?;
    Ok(v.list(&follow(&v, &path)?)?.into_iter().map(|(n, i)| (n.into(), meta(i))).collect())
}

pub fn entries(p: &Path) -> io::Result<Vec<Entry>> {
    let mut list = read_dir(p)?;
    for (n, m) in list.iter_mut().filter(|e| e.1.link) {
        if let Ok(to) = stat(&crate::remote::join(p, n)) {
            *m = Meta { link: true, ..to };
        }
    }
    Ok(crate::remote::to_entries(list))
}

pub fn create_dir(p: &Path) -> io::Result<()> {
    let (v, path) = at(p)?;
    Ok(v.create_dir(&path)?)
}

pub fn remove(p: &Path) -> io::Result<()> {
    let (v, path) = at(p)?;
    Ok(v.remove(&path)?)
}

pub fn read_link(p: &Path) -> io::Result<PathBuf> {
    let (v, path) = at(p)?;
    Ok(v.read_link(&path)?.into())
}

pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    let (v, path) = at(link)?;
    let target = target.to_str().ok_or_else(|| io::Error::other("This link is not possible in a container"))?;
    Ok(v.symlink(target, &path)?)
}

pub fn set_mode(p: &Path, mode: u32) -> io::Result<()> {
    let (v, path) = at(p)?;
    Ok(v.set(&path, None, Some(mode), None)?)
}

pub fn set_time(p: &Path, t: SystemTime) -> io::Result<()> {
    let (v, path) = at(p)?;
    Ok(v.set(&path, Some(t), None, None)?)
}

pub fn rename(src: &Path, dst: &Path, replace: bool) -> io::Result<bool> {
    if !is(src) || !is(dst) {
        return Ok(false);
    }
    let ((v, from), (w, to)) = (at(src)?, at(dst)?);
    if !Arc::ptr_eq(&v, &w) {
        return Ok(false);
    }
    v.rename(&from, &to, replace)?;
    Ok(true)
}

/// Writes the whole file. The old one stays until the new one is complete, and it is on the disk at the end.
pub fn replace(p: &Path, data: &[u8]) -> io::Result<()> {
    // The file that a link leads to is written, not the link.
    let p = canonical(p).unwrap_or_else(|_| p.into());
    let mode = lstat(&p).ok().and_then(|m| m.mode);
    let tmp = crate::vfs::temp_beside(&p);
    let mut f = create_new(&tmp)?;
    io::Write::write_all(&mut f, data)?;
    f.finish(Some(SystemTime::now()), mode, 0)?;
    let r = rename(&tmp, &p, true);
    if r.is_err() {
        let _ = remove(&tmp);
    }
    r?;
    flush(&p)
}

pub fn open(p: &Path) -> io::Result<Reader> {
    let (v, path) = at(p)?;
    Ok(v.open_file(&follow(&v, &path)?)?)
}

pub fn create_new(p: &Path) -> io::Result<Writer> {
    let (v, path) = at(p)?;
    Ok(v.create_file(&path)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hc_vault::{Kdf, NewSlot, Password, Unlock};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A closed container can be opened again at once, also while the others are being written.
    #[test]
    fn closing_lets_go_of_the_file() {
        let d = tempfile::tempdir().unwrap();
        let pass = Password::new("titok", None);
        let make = |n: &str| {
            let kdf = Kdf { kib: 64, passes: 1, lanes: 1 };
            Vault::create(&d.path().join(n), &[(NewSlot::Password(&pass, kdf), "")]).unwrap()
        };
        let other = keep(make("closing-other.hcv"));
        let mut name = keep(make("closing.hcv"));
        let stop = AtomicBool::new(false);
        let failed = std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) {
                    write_all();
                }
            });
            let mut failed = None;
            for i in 0..100 {
                close(&name).unwrap();
                match Vault::open(&d.path().join("closing.hcv"), &Unlock::Password(&pass), 1 << 20, true) {
                    Ok((v, _)) => name = keep(v),
                    Err(e) => {
                        failed = Some(format!("{i}: {e}"));
                        break;
                    }
                }
            }
            stop.store(true, Ordering::SeqCst);
            failed
        });
        close(&name).unwrap();
        close(&other).unwrap();
        assert_eq!(failed, None);
    }
}
