//! Copy, move and delete on a worker thread. The worker asks through a channel when it has to.
use crate::platform;
use crate::secret::Secret;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[path = "archive.rs"]
mod archive;
#[path = "pack.rs"]
mod pack;
#[path = "modify.rs"]
mod modify;
#[path = "extra.rs"]
mod extra;
pub use extra::{joined_name, parse_size, Attrs, Hash};
pub use archive::{base_name, list, Fail, Format, Inside, Listing};
pub use modify::{archive_target, Change, Dest};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Copy,
    Move,
    Delete,
    /// All sources go into one archive: every item has the same target.
    Pack,
    /// Each source is an archive, each target a directory.
    Unpack,
    /// Copies some files out of an archive; see `Job::extract`.
    Extract,
    /// Changes the inside of an archive; see `Job::change`.
    Change,
    Trash,
    Attrs,
    Split,
    Join,
    Sums,
    Verify,
}

#[derive(Clone, Default)]
pub struct Progress {
    pub from: String,
    pub to: String,
    pub file_done: u64,
    pub file_total: u64,
    pub done: u64,
    pub total: u64,
    pub files: u64,
    pub files_total: u64,
}

#[derive(Clone, Debug)]
pub enum Ask {
    /// The target file exists.
    Exists { src: PathBuf, dst: PathBuf, size: u64, time: Option<SystemTime>, old: (u64, Option<SystemTime>) },
    /// A directory that is not empty is about to be deleted.
    DelDir(PathBuf),
    ReadOnly(PathBuf),
    Error { path: PathBuf, what: String },
    /// The answer `Yes` means that `secret` now has a password for it.
    Password { path: PathBuf, wrong: bool },
    /// An error that trying again cannot help.
    Broken { path: PathBuf, what: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Yes,
    All,
    Skip,
    SkipAll,
    Cancel,
}

pub struct Job {
    pub kind: Kind,
    pub progress: Arc<Mutex<Progress>>,
    pub cancel: Arc<AtomicBool>,
    pub asks: Receiver<Ask>,
    pub answers: Sender<Answer>,
    /// Text to show at the end.
    pub report: Arc<Mutex<Vec<String>>>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Job {
    /// Starts the work. `items` are pairs of source and target; the target is ignored when deleting.
    pub fn start(kind: Kind, items: Vec<(PathBuf, PathBuf)>, newer_only: bool) -> Job {
        Job::spawn(kind, newer_only, move |w| w.run(items).map(|()| true))
    }

    /// Copies out of an archive. `picks` are pairs of a name in the archive and its target;
    /// all targets must lie in the same directory. A `move` deletes them from the archive.
    pub fn extract(archive: PathBuf, picks: Vec<(String, PathBuf)>, newer_only: bool, delete: bool) -> Job {
        Job::spawn(Kind::Extract, newer_only, move |w| {
            let keys = picks.iter().map(|p| p.0.clone()).collect();
            let all = w.unpack_some(&archive, picks)?;
            if all && delete { w.drop_entries(&archive, keys) } else { Ok(all) }
        })
    }

    /// Changes an archive. The old file stays until the new one is complete.
    pub fn change(c: Change, newer_only: bool) -> Job {
        Job::spawn(Kind::Change, newer_only, move |w| w.change(c))
    }

    pub fn trash(paths: Vec<PathBuf>) -> Job {
        Job::spawn(Kind::Trash, false, move |w| w.to_trash(&paths))
    }

    pub fn attrs(paths: Vec<PathBuf>, a: Attrs) -> Job {
        Job::spawn(Kind::Attrs, false, move |w| {
            let mut all = true;
            for p in &paths {
                all &= w.set_attrs(p, a)?;
            }
            Ok(all)
        })
    }

    pub fn split(src: PathBuf, dir: PathBuf, part: u64) -> Job {
        Job::spawn(Kind::Split, false, move |w| w.split(&src, &dir, part))
    }

    pub fn join(first: PathBuf, dst: PathBuf) -> Job {
        Job::spawn(Kind::Join, false, move |w| w.join(&first, &dst))
    }

    pub fn sums(sources: Vec<PathBuf>, dst: PathBuf) -> Job {
        Job::spawn(Kind::Sums, false, move |w| w.sums(&sources, &dst))
    }

    pub fn verify(list: PathBuf) -> Job {
        Job::spawn(Kind::Verify, false, move |w| w.verify(&list))
    }

    /// Packs files into a new archive, encrypted if there is a password.
    pub fn pack(sources: Vec<PathBuf>, dst: PathBuf, key: Option<Secret>) -> Job {
        Job::spawn(Kind::Pack, false, move |w| {
            w.key = key.map(pack::Key::new);
            w.pack(&sources, &dst)
        })
    }

    fn spawn(kind: Kind, newer_only: bool, work: impl FnOnce(&mut Worker) -> Res + Send + 'static) -> Job {
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (ask_tx, asks) = channel();
        let (answers, ans_rx) = channel();
        let report = Arc::new(Mutex::new(vec![]));
        let mut w = Worker {
            kind,
            report: report.clone(),
            newer_only,
            key: None,
            progress: progress.clone(),
            cancel: cancel.clone(),
            ask: ask_tx,
            ans: ans_rx,
            exists: None,
            deldir: None,
            readonly: None,
            error: None,
        };
        let done = Arc::new(AtomicBool::new(false));
        let d = done.clone();
        let thread = std::thread::spawn(move || {
            if let Ok(true) = work(&mut w) {
                d.store(true, Ordering::Relaxed);
            }
        });
        Job { kind, progress, cancel, asks, answers, report, done, thread: Some(thread) }
    }
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
    /// Everything was done and nothing was skipped. Valid when the job is finished.
    pub fn succeeded(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let _ = self.answers.send(Answer::Cancel);
    }
}

struct Stop;
type Info = (u64, Option<SystemTime>);
/// `Ok(true)`: everything done; `Ok(false)`: something was skipped, so a move must keep the source.
type Res = Result<bool, Stop>;

struct Worker {
    kind: Kind,
    report: Arc<Mutex<Vec<String>>>,
    newer_only: bool,
    /// Files added to an archive are encrypted with it.
    key: Option<pack::Key>,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    ask: Sender<Ask>,
    ans: Receiver<Answer>,
    // Standing answers after "All" (true) or "Skip all" (false).
    exists: Option<bool>,
    deldir: Option<bool>,
    readonly: Option<bool>,
    error: Option<bool>,
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// Resolves links of the deepest existing ancestor.
fn real(p: &Path) -> PathBuf {
    for a in p.ancestors() {
        if let Ok(c) = a.canonicalize() {
            return match p.strip_prefix(a) {
                Ok(rest) if !rest.as_os_str().is_empty() => c.join(rest),
                _ => c,
            };
        }
    }
    p.to_path_buf()
}

/// Path of a directory entry itself, not of what it links to.
fn real_entry(p: &Path) -> PathBuf {
    match (p.parent(), p.file_name()) {
        (Some(d), Some(n)) => real(d).join(n),
        _ => real(p),
    }
}

impl Worker {
    fn check(&self) -> Result<(), Stop> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Stop)
        } else {
            Ok(())
        }
    }

    fn question(&mut self, a: Ask) -> Result<Answer, Stop> {
        self.check()?;
        self.ask.send(a).map_err(|_| Stop)?;
        match self.ans.recv() {
            Ok(Answer::Cancel) | Err(_) => {
                self.cancel.store(true, Ordering::Relaxed);
                Err(Stop)
            }
            Ok(a) => Ok(a),
        }
    }

    /// Runs `f` until it succeeds or the user skips it.
    fn retry<T>(&mut self, path: &Path, mut f: impl FnMut(&mut Self) -> io::Result<T>) -> Result<Option<T>, Stop> {
        loop {
            self.check()?;
            match f(self) {
                Ok(v) => return Ok(Some(v)),
                Err(e) => {
                    if self.error == Some(false) {
                        return Ok(None);
                    }
                    match self.question(Ask::Error { path: path.into(), what: e.to_string() })? {
                        Answer::Skip => return Ok(None),
                        Answer::SkipAll => {
                            self.error = Some(false);
                            return Ok(None);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn refuse(&mut self, path: &Path, what: &str) -> Res {
        self.retry::<()>(path, |_| Err(io::Error::other(what.to_string())))?;
        Ok(false)
    }

    fn count(&self, p: &Path) -> Result<(), Stop> {
        self.check()?;
        let Ok(m) = std::fs::symlink_metadata(p) else { return Ok(()) };
        if m.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    self.count(&e.path())?;
                }
            }
        } else {
            let mut g = self.progress.lock().unwrap();
            g.files_total += 1;
            g.total += m.len();
        }
        Ok(())
    }

    fn run(&mut self, items: Vec<(PathBuf, PathBuf)>) -> Result<(), Stop> {
        match self.kind {
            Kind::Pack => {
                let sources: Vec<PathBuf> = items.iter().map(|i| i.0.clone()).collect();
                if let Some((_, dst)) = items.first() {
                    self.pack(&sources, dst)?;
                }
                return Ok(());
            }
            Kind::Unpack => {
                for (s, d) in &items {
                    self.unpack(s, d, None)?;
                }
                return Ok(());
            }
            _ => {}
        }
        // Renames on one volume need no byte counts, but the scan is cheap compared to a copy.
        for (s, _) in &items {
            self.count(s)?;
        }
        for (s, d) in &items {
            match self.kind {
                Kind::Delete => self.delete(s, true)?,
                _ => self.transfer_top(s, d)?,
            };
        }
        Ok(())
    }

    fn transfer_top(&mut self, src: &Path, dst: &Path) -> Res {
        let is_dir = std::fs::symlink_metadata(src).is_ok_and(|m| m.is_dir());
        let (rs, rd) = (real_entry(src), real_entry(dst));
        let same = exists(dst) && !is_link(src) && same_file::is_same_file(src, dst).unwrap_or(false);
        if rs == rd || same {
            // Only the letter case changes on a case insensitive file system.
            let case_only = self.kind == Kind::Move
                && src.file_name() != dst.file_name()
                && src.file_name().map(|n| n.to_string_lossy().to_lowercase())
                    == dst.file_name().map(|n| n.to_string_lossy().to_lowercase());
            if case_only {
                return Ok(self.retry(src, |_| std::fs::rename(src, dst))?.is_some());
            }
            return self.refuse(src, "A file cannot be copied onto itself");
        }
        if is_dir && rd.starts_with(&rs) {
            return self.refuse(src, "A directory cannot be copied into itself");
        }
        if let Some(parent) = dst.parent() {
            if !parent.exists() && self.retry(parent, |_| std::fs::create_dir_all(parent))?.is_none() {
                return Ok(false);
            }
        }
        self.transfer(src, dst)
    }

    fn transfer(&mut self, src: &Path, dst: &Path) -> Res {
        self.check()?;
        let Some(m) = self.retry(src, |_| std::fs::symlink_metadata(src))? else { return Ok(false) };
        {
            let mut g = self.progress.lock().unwrap();
            g.from = src.to_string_lossy().into_owned();
            g.to = dst.to_string_lossy().into_owned();
            g.file_done = 0;
            g.file_total = if m.is_dir() { 0 } else { m.len() };
        }
        if m.is_dir() {
            return self.transfer_dir(src, dst, &m);
        }
        let mut approved = false;
        if exists(dst) {
            match self.may_replace(src, dst, m.len(), m.modified().ok())? {
                true => approved = true,
                false => {
                    self.passed(m.len());
                    return Ok(false);
                }
            }
        }
        if self.kind == Kind::Move {
            // `None`: another volume, so copy and delete.
            let r = self.retry(src, |_| match std::fs::rename(src, dst) {
                Ok(()) => Ok(true),
                Err(e) if platform::cross_device(&e) => Ok(false),
                Err(e) => Err(e),
            })?;
            match r {
                Some(true) => {
                    self.passed(m.len());
                    return Ok(true);
                }
                Some(false) => {}
                None => return Ok(false),
            }
        }
        let ok = if m.file_type().is_symlink() {
            self.copy_link(src, dst)?
        } else {
            self.copy_file(src, dst, approved)?
        };
        self.passed(m.len());
        if ok && self.kind == Kind::Move {
            return Ok(self.remove_file(src)?.is_some());
        }
        Ok(ok)
    }

    /// Accounts for a finished or skipped file.
    fn passed(&self, len: u64) {
        let mut g = self.progress.lock().unwrap();
        g.done += len;
        g.files += 1;
        g.file_done = g.file_total;
    }

    fn may_replace(&mut self, src: &Path, dst: &Path, size: u64, time: Option<SystemTime>) -> Result<bool, Stop> {
        let Ok(dm) = std::fs::symlink_metadata(dst) else { return Ok(true) };
        if dm.is_dir() {
            return self.refuse(dst, "A directory with this name already exists");
        }
        let ok = self.replace(src, dst, (size, time), (dm.len(), dm.modified().ok()))?;
        if ok && dm.permissions().readonly() {
            return self.may_touch_readonly(dst);
        }
        Ok(ok)
    }

    /// Asks whether one file may take the place of another. Both are described by size and time.
    fn replace(&mut self, src: &Path, dst: &Path, new: Info, old: Info) -> Result<bool, Stop> {
        let (size, time) = new;
        if self.newer_only {
            if let (Some(a), Some(b)) = (time, old.1) {
                if a <= b {
                    return Ok(false);
                }
            }
        }
        let ok = match self.exists {
            Some(x) => x,
            None => match self.question(Ask::Exists { src: src.into(), dst: dst.into(), size, time, old })? {
                Answer::All => {
                    self.exists = Some(true);
                    true
                }
                Answer::SkipAll => {
                    self.exists = Some(false);
                    false
                }
                a => a == Answer::Yes,
            },
        };
        Ok(ok)
    }

    fn may_touch_readonly(&mut self, p: &Path) -> Result<bool, Stop> {
        let ok = match self.readonly {
            Some(x) => x,
            None => match self.question(Ask::ReadOnly(p.into()))? {
                Answer::All => {
                    self.readonly = Some(true);
                    true
                }
                Answer::SkipAll => {
                    self.readonly = Some(false);
                    false
                }
                a => a == Answer::Yes,
            },
        };
        if ok {
            return Ok(self.retry(p, |_| platform::make_writable(p))?.is_some());
        }
        Ok(false)
    }

    /// Copies to a temporary name first: a stopped copy never leaves half a file or destroys the old one.
    fn copy_file(&mut self, src: &Path, dst: &Path, approved: bool) -> Res {
        let sync = self.kind == Kind::Move;
        let r = self.retry(src, |w| {
            let tmp = platform::temp_beside(dst);
            let (prog, cancel) = (w.progress.clone(), w.cancel.clone());
            let res = platform::copy_file(src, &tmp, sync, &mut |n| {
                prog.lock().unwrap().file_done = n;
                !cancel.load(Ordering::Relaxed)
            });
            let res = match res {
                Ok(true) if !approved && exists(dst) => {
                    Err(io::Error::new(io::ErrorKind::AlreadyExists, "The target file was created meanwhile"))
                }
                Ok(true) => std::fs::rename(&tmp, dst).map(|()| true),
                other => other,
            };
            if !matches!(res, Ok(true)) {
                let _ = platform::make_writable(&tmp);
                let _ = std::fs::remove_file(&tmp);
            }
            res
        })?;
        match r {
            Some(false) => Err(Stop),
            Some(true) => Ok(true),
            None => Ok(false),
        }
    }

    fn copy_link(&mut self, src: &Path, dst: &Path) -> Res {
        let r = self.retry(src, |_| {
            let target = std::fs::read_link(src)?;
            let dir = std::fs::metadata(src).is_ok_and(|m| m.is_dir());
            let tmp = platform::temp_beside(dst);
            platform::symlink(&target, &tmp, dir)?;
            std::fs::rename(&tmp, dst).inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp).or_else(|_| std::fs::remove_dir(&tmp));
            })
        })?;
        Ok(r.is_some())
    }

    fn transfer_dir(&mut self, src: &Path, dst: &Path, m: &std::fs::Metadata) -> Res {
        if self.kind == Kind::Move && !exists(dst) {
            let r = self.retry(src, |_| match std::fs::rename(src, dst) {
                Ok(()) => Ok(true),
                Err(e) if platform::cross_device(&e) => Ok(false),
                Err(e) => Err(e),
            })?;
            match r {
                Some(true) => return Ok(true),
                Some(false) => {}
                None => return Ok(false),
            }
        }
        let created = !exists(dst);
        if created {
            if self.retry(dst, |_| std::fs::create_dir(dst))?.is_none() {
                return Ok(false);
            }
        } else if !dst.is_dir() {
            return self.refuse(dst, "A file with this name already exists");
        }
        let Some(list) = self.retry(src, |_| {
            std::fs::read_dir(src)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()
        })?
        else {
            return Ok(false);
        };
        let mut all = true;
        for n in list {
            all &= self.transfer(&src.join(&n), &dst.join(&n))?;
        }
        if created {
            // Set last: a read-only directory could not have been filled. Not worth an error.
            #[cfg(unix)]
            if let Ok(f) = std::fs::File::open(dst) {
                if let Ok(t) = m.modified() {
                    let _ = f.set_modified(t);
                }
                let _ = f.set_permissions(m.permissions());
            }
            #[cfg(not(unix))]
            let _ = m;
        }
        if all && self.kind == Kind::Move {
            return Ok(self.retry(src, |_| std::fs::remove_dir(src))?.is_some());
        }
        Ok(all)
    }

    fn remove_file(&mut self, p: &Path) -> Result<Option<()>, Stop> {
        self.retry(p, |_| {
            // Directory links and junctions on Windows are removed as directories.
            std::fs::remove_file(p).or_else(|e| if cfg!(windows) && is_link(p) { std::fs::remove_dir(p) } else { Err(e) })
        })
    }

    fn delete(&mut self, p: &Path, top: bool) -> Res {
        self.check()?;
        self.progress.lock().unwrap().from = p.to_string_lossy().into_owned();
        let Some(m) = self.retry(p, |_| std::fs::symlink_metadata(p))? else { return Ok(false) };
        if !m.is_dir() {
            // The read-only flag of a link belongs to its target.
            if !m.file_type().is_symlink() && m.permissions().readonly() && !self.may_touch_readonly(p)? {
                self.passed(m.len());
                return Ok(false);
            }
            let ok = self.remove_file(p)?.is_some();
            self.passed(m.len());
            return Ok(ok);
        }
        let Some(list) = self.retry(p, |_| {
            std::fs::read_dir(p)?.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>()
        })?
        else {
            return Ok(false);
        };
        if top && !list.is_empty() {
            let ok = match self.deldir {
                Some(x) => x,
                None => match self.question(Ask::DelDir(p.into()))? {
                    Answer::All => {
                        self.deldir = Some(true);
                        true
                    }
                    a => a == Answer::Yes,
                },
            };
            if !ok {
                return Ok(false);
            }
        }
        let mut all = true;
        for c in list {
            all &= self.delete(&c, false)?;
        }
        if !all {
            return Ok(false);
        }
        Ok(self.retry(p, |_| {
            if m.permissions().readonly() {
                platform::make_writable(p)?;
            }
            std::fs::remove_dir(p)
        })?
        .is_some())
    }
}

/// Applies a DOS rename mask: `*.bak` turns `readme.txt` into `readme.bak`.
pub fn mask_name(mask: &str, name: &str) -> String {
    fn part(mask: &str, s: &str) -> String {
        let s: Vec<char> = s.chars().collect();
        let mut out = String::new();
        for (i, c) in mask.chars().enumerate() {
            match c {
                '*' => {
                    out.extend(s.iter().skip(i));
                    break;
                }
                '?' => out.extend(s.get(i)),
                c => out.push(c),
            }
        }
        out
    }
    let split = |s: &str| match s.rfind('.') {
        Some(i) if i > 0 => (s[..i].to_string(), Some(s[i + 1..].to_string())),
        _ => (s.to_string(), None),
    };
    let (mb, me) = split(mask);
    let (nb, ne) = split(name);
    let base = part(&mb, &nb);
    match me {
        Some(me) => {
            let e = part(&me, &ne.unwrap_or_default());
            if e.is_empty() { base } else { format!("{base}.{e}") }
        }
        None if mask == "*" => name.to_string(),
        None => base,
    }
}

/// Path typed by the user, relative to `dir`; `~` is the home directory.
pub fn resolve(dir: &Path, to: &str) -> PathBuf {
    let p = match to.strip_prefix('~') {
        Some(r) if r.is_empty() || r.starts_with(['/', '\\']) => {
            platform::home().join(r.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(to),
    };
    platform::normalize(&dir.join(p))
}

/// Works out the target of every source from what the user typed.
pub fn plan(dir: &Path, names: &[std::ffi::OsString], to: &str) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let to = to.trim();
    if to.is_empty() {
        return Err("No target was given".into());
    }
    let target = resolve(dir, to);
    let slash = to.ends_with('/') || (cfg!(windows) && to.ends_with(['\\', ':']));
    let last = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // On Unix a file can really be called `*`; an existing name wins over the mask.
    let masked = last.contains(['*', '?']) && !exists(&target);
    let into = !masked && (target.is_dir() || slash || names.len() > 1);
    let pairs: Vec<(PathBuf, PathBuf)> = names
        .iter()
        .map(|n| {
            let src = dir.join(n);
            let dst = if masked {
                target.with_file_name(mask_name(&last, &n.to_string_lossy()))
            } else if into && !same_name_only_case(&src, &target) {
                target.join(n)
            } else {
                target.clone()
            };
            (src, dst)
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    if !pairs.iter().all(|(_, d)| seen.insert(d.clone())) {
        return Err("Several files would get the same name".into());
    }
    Ok(pairs)
}

/// Renaming directory `Docs` to `docs` where both names mean the same directory.
fn same_name_only_case(src: &Path, target: &Path) -> bool {
    src != target
        && src.parent() == target.parent()
        && src.to_string_lossy().to_lowercase() == target.to_string_lossy().to_lowercase()
        && same_file::is_same_file(src, target).unwrap_or(false)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::fs;

    /// Runs a job to its end, answering every question from the list in turn.
    pub fn run(kind: Kind, items: Vec<(PathBuf, PathBuf)>, answers: &[Answer]) -> Vec<Ask> {
        finish(Job::start(kind, items, false), answers)
    }

    pub(super) fn with_worker(answers: &[Answer], f: impl FnOnce(&mut Worker) + Send + 'static) -> Vec<Ask> {
        finish(Job::spawn(Kind::Pack, false, |w| { f(w); Ok(true) }), answers)
    }

    pub fn finish(mut j: Job, answers: &[Answer]) -> Vec<Ask> {
        let mut asked = vec![];
        while let Ok(a) = j.asks.recv() {
            j.answers.send(answers.get(asked.len()).copied().unwrap_or(Answer::Cancel)).unwrap();
            asked.push(a);
        }
        j.thread.take().unwrap().join().unwrap();
        asked
    }
    pub fn leftovers(d: &Path) -> usize {
        fs::read_dir(d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".hc-")).count()
    }

    #[test]
    fn copies_tree_with_times() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::create_dir_all(a.join("x/y")).unwrap();
        fs::write(a.join("x/y/f.txt"), vec![7u8; 3 << 20]).unwrap();
        fs::write(a.join("empty"), "").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options().write(true).open(a.join("empty")).unwrap().set_modified(old).unwrap();
        assert!(run(Kind::Copy, vec![(a.clone(), b.clone())], &[]).is_empty());
        assert_eq!(fs::read(b.join("x/y/f.txt")).unwrap(), vec![7u8; 3 << 20]);
        assert_eq!(fs::metadata(b.join("empty")).unwrap().modified().unwrap(), old);
        assert!(a.join("empty").exists());
    }

    #[test]
    fn overwrite_answers() {
        let t = tempfile::tempdir().unwrap();
        let (s, d) = (t.path().join("s"), t.path().join("d"));
        fs::write(&s, "new").unwrap();
        fs::write(&d, "old").unwrap();
        for (a, want) in [(Answer::Skip, "old"), (Answer::Cancel, "old"), (Answer::Yes, "new")] {
            let q = run(Kind::Copy, vec![(s.clone(), d.clone())], &[a]);
            assert!(matches!(q[..], [Ask::Exists { .. }]));
            assert_eq!(fs::read_to_string(&d).unwrap(), want);
        }
        assert_eq!(leftovers(t.path()), 0);
    }

    #[test]
    fn move_merge_keeps_skipped_source() {
        let t = tempfile::tempdir().unwrap();
        let (s, d) = (t.path().join("s"), t.path().join("d"));
        fs::create_dir(&s).unwrap();
        fs::create_dir(&d).unwrap();
        fs::write(s.join("1"), "s1").unwrap();
        fs::write(s.join("2"), "s2").unwrap();
        fs::write(d.join("1"), "d1").unwrap();
        run(Kind::Move, vec![(s.clone(), d.clone())], &[Answer::Skip]);
        assert_eq!(fs::read_to_string(s.join("1")).unwrap(), "s1");
        assert_eq!(fs::read_to_string(d.join("1")).unwrap(), "d1");
        assert!(!s.join("2").exists());
        assert_eq!(fs::read_to_string(d.join("2")).unwrap(), "s2");
    }

    #[test]
    fn refuses_itself() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        fs::create_dir(&a).unwrap();
        fs::write(a.join("f"), "x").unwrap();
        for d in [a.clone(), a.join("sub"), a.join("deep/er")] {
            let q = run(Kind::Copy, vec![(a.clone(), d)], &[Answer::Skip]);
            assert!(matches!(q[..], [Ask::Error { .. }]));
        }
        let q = run(Kind::Move, vec![(a.join("f"), a.join("f"))], &[Answer::Skip]);
        assert_eq!(q.len(), 1);
        assert_eq!(fs::read_to_string(a.join("f")).unwrap(), "x");
        assert!(!a.join("deep").exists());
    }

    #[test]
    fn delete_asks_for_full_directories() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        fs::create_dir_all(a.join("b")).unwrap();
        fs::write(a.join("b/f"), "x").unwrap();
        let q = run(Kind::Delete, vec![(a.clone(), PathBuf::new())], &[Answer::Skip]);
        assert!(matches!(q[..], [Ask::DelDir(_)]));
        assert!(a.join("b/f").exists());
        run(Kind::Delete, vec![(a.clone(), PathBuf::new())], &[Answer::Yes]);
        assert!(!a.exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let keep = t.path().join("keep");
        fs::create_dir(&keep).unwrap();
        fs::write(keep.join("f"), "x").unwrap();
        let a = t.path().join("a");
        fs::create_dir(&a).unwrap();
        std::os::unix::fs::symlink(&keep, a.join("l")).unwrap();
        let b = t.path().join("b");
        run(Kind::Copy, vec![(a.clone(), b.clone())], &[]);
        assert_eq!(fs::read_link(b.join("l")).unwrap(), keep);
        run(Kind::Delete, vec![(a.clone(), PathBuf::new())], &[Answer::Yes]);
        assert!(!a.exists() && keep.join("f").exists());
    }

    #[test]
    fn masks_and_plans() {
        assert_eq!(mask_name("*.bak", "readme.txt"), "readme.bak");
        assert_eq!(mask_name("x*.*", "readme.txt"), "xeadme.txt");
        assert_eq!(mask_name("*", "a.b.c"), "a.b.c");
        assert_eq!(mask_name("??.*", "readme.txt"), "re.txt");
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let p = plan(d, &["a.c".into(), "b.c".into()], "new").unwrap();
        assert_eq!(p[1].1, d.join("new/b.c"));
        assert_eq!(plan(d, &["a.c".into()], "z").unwrap()[0].1, d.join("z"));
        assert_eq!(plan(d, &["a.c".into()], "z/").unwrap()[0].1, d.join("z/a.c"));
        assert!(plan(d, &["a.c".into(), "a.d".into()], "x.*q").is_ok());
        assert!(plan(d, &["a.c".into(), "b.c".into()], "x.*").is_err());
    }
}
