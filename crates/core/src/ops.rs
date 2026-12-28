//! Copy, move and delete on a worker thread. The worker asks through a channel when it has to.
use crate::brake::Brake;
use crate::secret::Secret;
use crate::{platform, remote, safe, vfs};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use vfs::Meta;

#[path = "archive.rs"]
mod archive;
#[path = "pack.rs"]
mod pack;
#[path = "modify.rs"]
mod modify;
#[path = "extra.rs"]
mod extra;
#[path = "login.rs"]
mod login;
#[path = "sync.rs"]
mod sync;
#[path = "safework.rs"]
mod safework;
pub use extra::{joined_name, parse_size, Attrs, Hash};
pub use archive::{base_name, each_file, list, local_name, Fail, Format, Inside, Listing};
pub use login::{Arrivals, Reply};
pub use safework::Task as SafeTask;
pub use sync::{Row, Rows, Rules, Way};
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
    /// Connects to servers and reads directories there.
    Visit,
    /// Opens, makes or changes an encrypted container; see `Job::safe`.
    Safe,
    /// A plugin prepares a file for the viewer.
    Render,
    /// Compares directory trees.
    Compare,
    /// Makes them the same.
    Sync,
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
    /// Something to be read before going on: `Yes` or stop.
    Confirm { title: String, text: String },
    /// Questions of a server; `true` marks answers that can be shown.
    Prompt { title: String, text: String, fields: Vec<(String, bool)>, reply: Reply },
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
    pub cancel: Arc<Brake>,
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
        Job::spawn(kind, newer_only, move |w| w.run(items))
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

    /// Reads directories on servers for the panels.
    pub fn visit(goals: Vec<(usize, PathBuf)>, again: bool, out: Arrivals) -> Job {
        Job::spawn(Kind::Visit, false, move |w| w.visit(goals, again, &out))
    }

    /// Work on a whole encrypted container. `out` gets the directory to show in `panel`.
    pub fn safe(t: SafeTask, panel: usize, out: Arrivals) -> Job {
        Job::spawn(Kind::Safe, false, move |w| w.safe(t, panel, &out))
    }

    /// Copies or moves files of the directory `dir` to or from a server.
    pub fn far(kind: Kind, dir: PathBuf, names: Vec<std::ffi::OsString>, to: PathBuf, slash: bool, newer_only: bool) -> Job {
        Job::spawn(kind, newer_only, move |w| w.far(kind, &dir, &names, &to, slash))
    }

    /// Copies out of an archive to a server; `packed` are the names in the archive.
    pub fn unpack_far(
        archive: PathBuf,
        packed: Vec<String>,
        names: Vec<std::ffi::OsString>,
        (to, slash): (PathBuf, bool),
        newer_only: bool,
        delete: bool,
    ) -> Job {
        Job::spawn(Kind::Extract, newer_only, move |w| {
            if !w.reach(&[&to])? {
                return Ok(false);
            }
            let all = w.unpack_far(&archive, packed.clone(), &names, &to, slash)?;
            w.kind = Kind::Change;
            if all && delete { w.drop_entries(&archive, packed) } else { Ok(all) }
        })
    }

    /// Copies from a server into an archive.
    pub fn add_far(from: Vec<PathBuf>, to: Dest, delete: bool, newer_only: bool) -> Job {
        Job::spawn(Kind::Change, newer_only, move |w| {
            let one = from.iter().map(|p| p.as_path()).take(1).collect::<Vec<_>>();
            if w.reach(&one)? { w.add_far(from, to, delete) } else { Ok(false) }
        })
    }

    /// Copies one file as it is, for the viewer and the editor.
    pub fn fetch(from: PathBuf, to: PathBuf) -> Job {
        Job::spawn(Kind::Copy, false, move |w| if w.reach(&[&from])? { w.run(vec![(from, to)]) } else { Ok(false) })
    }

    /// Writes an edited file back to its server, unless it has changed there.
    pub fn send_back(file: PathBuf, to: PathBuf, old: Option<Info>) -> Job {
        Job::spawn(Kind::Copy, false, move |w| w.send_back(&file, &to, old))
    }

    pub fn render(file: PathBuf, to: PathBuf) -> Job {
        Job::spawn(Kind::Render, false, move |w| w.render(&file, &to))
    }

    pub fn compare(sides: [PathBuf; 2], rules: Rules, out: Rows) -> Job {
        Job::spawn(Kind::Compare, false, move |w| w.compare(sides, &rules, &out))
    }

    /// `trash`: deleted local files go to the trash.
    pub fn sync(rows: Vec<Row>, trash: bool) -> Job {
        Job::spawn(Kind::Sync, false, move |w| w.sync(rows, trash))
    }

    pub fn make_dir(p: PathBuf) -> Job {
        Job::spawn(Kind::Visit, false, move |w| w.make_dir(&p))
    }

    pub fn trash(paths: Vec<PathBuf>) -> Job {
        Job::spawn(Kind::Trash, false, move |w| w.throw_away(&paths))
    }

    /// Renames files in their directory, also when they swap names. Existing files are never replaced.
    /// `done` gets the pairs that were really renamed.
    pub fn rename(dir: PathBuf, pairs: Vec<(OsString, OsString)>, done: Renamed) -> Job {
        Job::spawn(Kind::Move, false, move |w| w.rename_all(&dir, pairs, &done))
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
        let cancel = Arc::new(Brake::default());
        let (ask_tx, asks) = channel();
        let (answers, ans_rx) = channel();
        let report = Arc::new(Mutex::new(vec![]));
        let mut w = Worker {
            kind,
            report: report.clone(),
            newer_only,
            key: None,
            mode: None,
            left: Left::default(),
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
    pub fn hold(&self, on: bool) {
        self.cancel.hold(on);
    }
    pub fn held(&self) -> bool {
        self.cancel.held()
    }
    /// Bytes done and all of them, as far as they are known.
    pub fn bytes(&self) -> (u64, u64) {
        let g = self.progress.lock().unwrap();
        (g.done + if g.file_done < g.file_total { g.file_done } else { 0 }, g.total)
    }
    pub fn stop(&self) {
        self.cancel.stop();
        let _ = self.answers.send(Answer::Cancel);
    }
}

/// Old and new names.
pub type Renamed = Arc<Mutex<Vec<(OsString, OsString)>>>;

struct Stop;
/// Size and time.
pub type Info = (u64, Option<SystemTime>);
/// `Ok(true)`: everything done; `Ok(false)`: something was skipped, so a move must keep the source.
type Res = Result<bool, Stop>;

struct Worker {
    kind: Kind,
    report: Arc<Mutex<Vec<String>>>,
    newer_only: bool,
    /// Files added to an archive are encrypted with it.
    key: Option<pack::Key>,
    /// Rights for copied files instead of their own.
    mode: Option<u32>,
    left: Left,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<Brake>,
    ask: Sender<Ask>,
    ans: Receiver<Answer>,
    // Standing answers after "All" (true) or "Skip all" (false).
    exists: Option<bool>,
    deldir: Option<bool>,
    readonly: Option<bool>,
    error: Option<bool>,
}

/// Files already moved into a container but not deleted yet at their old place: first the container
/// must be on the disk, and doing that for each file would be slow.
#[derive(Default)]
struct Left {
    /// Any path in the container.
    to: PathBuf,
    /// Source, and whether it is a directory.
    list: Vec<(PathBuf, bool)>,
    bytes: u64,
}

const LEFT_FILES: usize = 256;
const LEFT_BYTES: u64 = 256 << 20;
const IN_USE: &str = "This container is open in a panel. Leave it first";

use vfs::exists;

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// Resolves links of the deepest existing ancestor.
fn real(p: &Path) -> PathBuf {
    for a in p.ancestors() {
        if let Ok(c) = vfs::canonical(a) {
            return match p.strip_prefix(a) {
                Ok(rest) if !rest.as_os_str().is_empty() => vfs::join(&c, rest),
                _ => c,
            };
        }
    }
    p.to_path_buf()
}

/// Path of a directory entry itself, not of what it links to.
fn real_entry(p: &Path) -> PathBuf {
    match (vfs::parent(p), p.file_name()) {
        (Some(d), Some(n)) => vfs::join(&real(&d), n),
        _ => real(p),
    }
}

impl Worker {
    fn check(&self) -> Result<(), Stop> {
        if self.cancel.stopped() {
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
                self.cancel.stop();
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
        match vfs::lstat(p) {
            Ok(m) => self.count_as(p, m),
            Err(_) => Ok(()),
        }
    }

    fn count_as(&self, p: &Path, m: Meta) -> Result<(), Stop> {
        if m.dir {
            for (n, m) in vfs::read_dir(p).unwrap_or_default() {
                self.check()?;
                self.count_as(&vfs::join(p, n), m)?;
            }
        } else {
            let mut g = self.progress.lock().unwrap();
            g.files_total += 1;
            g.total += m.len;
        }
        Ok(())
    }

    fn run(&mut self, items: Vec<(PathBuf, PathBuf)>) -> Res {
        match self.kind {
            Kind::Pack => {
                let sources: Vec<PathBuf> = items.iter().map(|i| i.0.clone()).collect();
                return match items.first() {
                    Some((_, dst)) => self.pack(&sources, dst),
                    None => Ok(true),
                };
            }
            Kind::Unpack => {
                let mut all = true;
                for (s, d) in &items {
                    all &= self.unpack(s, d, None)?;
                }
                return Ok(all);
            }
            _ => {}
        }
        // Renames on one volume need no byte counts, but the scan is cheap compared to a copy.
        for (s, _) in &items {
            self.count(s)?;
        }
        let mut all = true;
        for (s, d) in &items {
            all &= match self.kind {
                Kind::Delete => self.delete(s, true)?,
                _ => self.transfer_top(s, d)?,
            };
        }
        Ok(self.settle()? && all)
    }

    /// The source goes away now, or together with others if the target is in a container.
    fn leave(&mut self, src: &Path, dst: &Path, dir: bool, len: u64) -> Res {
        if safe::is(dst) {
            self.left.to = dst.into();
            self.left.list.push((src.into(), dir));
            self.left.bytes += len;
            let full = self.left.list.len() >= LEFT_FILES || self.left.bytes >= LEFT_BYTES;
            return if full { self.settle() } else { Ok(true) };
        }
        Ok(if dir { self.retry(src, |_| vfs::remove_dir(src))? } else { self.remove_file(src)? }.is_some())
    }

    fn settle(&mut self) -> Res {
        let Left { to, list, .. } = std::mem::take(&mut self.left);
        if list.is_empty() {
            return Ok(true);
        }
        if self.retry(&to, |_| safe::flush(&to))?.is_none() {
            return Ok(false);
        }
        let mut all = true;
        for (p, dir) in list {
            all &= if dir { self.retry(&p, |_| vfs::remove_dir(&p))? } else { self.remove_file(&p)? }.is_some();
        }
        Ok(all)
    }

    fn transfer_top(&mut self, src: &Path, dst: &Path) -> Res {
        let is_dir = vfs::lstat(src).is_ok_and(|m| m.dir);
        let (rs, rd) = (real_entry(src), real_entry(dst));
        let local = !remote::is(src) && !remote::is(dst);
        let same = local && exists(dst) && !is_link(src) && same_file::is_same_file(src, dst).unwrap_or(false);
        if rs == rd || same {
            // Only the letter case changes on a case insensitive file system.
            let case_only = self.kind == Kind::Move
                && src.file_name() != dst.file_name()
                && src.file_name().map(|n| n.to_string_lossy().to_lowercase())
                    == dst.file_name().map(|n| n.to_string_lossy().to_lowercase());
            if case_only {
                return Ok(self.retry(src, |_| vfs::rename(src, dst, true))? == Some(true));
            }
            return self.refuse(src, "A file cannot be copied onto itself");
        }
        if is_dir && rd.starts_with(&rs) {
            return self.refuse(src, "A directory cannot be copied into itself");
        }
        if let Some(parent) = &vfs::parent(dst) {
            if vfs::stat(parent).is_err() && self.retry(parent, |_| vfs::create_dir_all(parent))?.is_none() {
                return Ok(false);
            }
        }
        self.transfer(src, dst, None, false)
    }

    /// `known`: the source was seen in this moment. `free`: there is nothing at the target.
    fn transfer(&mut self, src: &Path, dst: &Path, known: Option<Meta>, free: bool) -> Res {
        self.check()?;
        let m = match known {
            Some(m) => Some(m),
            None => self.retry(src, |_| vfs::lstat(src))?,
        };
        let Some(m) = m else { return Ok(false) };
        {
            let mut g = self.progress.lock().unwrap();
            g.from = src.to_string_lossy().into_owned();
            g.to = dst.to_string_lossy().into_owned();
            g.file_done = 0;
            g.file_total = if m.dir { 0 } else { m.len };
        }
        if !m.link && (!m.dir || self.kind == Kind::Move) && safe::in_use(src) {
            return self.refuse(src, IN_USE);
        }
        if m.dir {
            return self.transfer_dir(src, dst, &m, free);
        }
        // Opening a pipe would wait forever.
        if remote::is(src) && !m.file && !m.link {
            return self.refuse(src, "This is not a file with content");
        }
        let mut approved = false;
        if !free && exists(dst) {
            match self.may_replace(src, dst, m.len, m.time)? {
                true => approved = true,
                false => {
                    self.passed(m.len);
                    return Ok(false);
                }
            }
        }
        if self.kind == Kind::Move {
            // `None`: another volume, so copy and delete.
            let r = self.retry(src, |_| vfs::rename(src, dst, approved))?;
            match r {
                Some(true) => {
                    self.passed(m.len);
                    return Ok(true);
                }
                Some(false) => {}
                None => return Ok(false),
            }
        }
        let ok = if m.link {
            self.copy_link(src, dst)?
        } else {
            self.copy_file(src, dst, approved)?
        };
        self.passed(m.len);
        if ok && self.kind == Kind::Move {
            return self.leave(src, dst, false, m.len);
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
        let Ok(dm) = vfs::lstat(dst) else { return Ok(true) };
        if dm.dir {
            return self.refuse(dst, "A directory with this name already exists");
        }
        if !dm.link && safe::in_use(dst) {
            return self.refuse(dst, IN_USE);
        }
        let ok = self.replace(src, dst, (size, time), (dm.len, dm.time))?;
        if ok && dm.readonly && !dm.link {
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
            return Ok(self.retry(p, |_| vfs::make_writable(p))?.is_some());
        }
        Ok(false)
    }

    /// Copies to a temporary name first: a stopped copy never leaves half a file or destroys the old one.
    fn copy_file(&mut self, src: &Path, dst: &Path, approved: bool) -> Res {
        let sync = self.kind == Kind::Move;
        let far = (remote::is(src) || remote::is(dst)) && !(remote::is(src) && remote::root(src) == remote::root(dst));
        let r = self.retry(src, |w| {
            let tmp = vfs::temp_beside(dst);
            let (prog, cancel) = (w.progress.clone(), w.cancel.clone());
            let res = vfs::copy_file(src, &tmp, w.mode, sync, &mut |n| {
                prog.lock().unwrap().file_done = n;
                !cancel.stopped()
            });
            // The server can be this computer, or have two names: the new file would then replace the
            // source, and moving would delete it.
            let twin = |p: &Path| Some(vfs::join(&vfs::parent(p)?, tmp.file_name()?));
            let same_name = src.file_name().map(|n| n.to_string_lossy().to_lowercase())
                == dst.file_name().map(|n| n.to_string_lossy().to_lowercase());
            let res = match res {
                Ok(true) if far && sync && same_name && twin(src).is_some_and(|p| exists(&p)) => {
                    Err(io::Error::other("The two directories are the same"))
                }
                Ok(true) if !approved && !remote::is(dst) && exists(dst) => {
                    Err(io::Error::new(io::ErrorKind::AlreadyExists, "The target file was created meanwhile"))
                }
                Ok(true) => match vfs::rename(&tmp, dst, approved) {
                    Ok(false) => Err(io::Error::other("The server does not let the file get its name")),
                    r => r,
                },
                other => other,
            };
            if !matches!(res, Ok(true)) {
                if !remote::is(&tmp) {
                    let _ = platform::make_writable(&tmp);
                }
                let _ = vfs::remove_file(&tmp);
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
            let target = vfs::read_link(src)?;
            let dir = vfs::is_dir(src);
            let tmp = vfs::temp_beside(dst);
            vfs::symlink(&target, &tmp, dir)?;
            vfs::rename(&tmp, dst, true).inspect_err(|_| {
                let _ = vfs::remove_file(&tmp);
            })
        })?;
        Ok(r.is_some())
    }

    fn transfer_dir(&mut self, src: &Path, dst: &Path, m: &Meta, free: bool) -> Res {
        let created = free || !exists(dst);
        if self.kind == Kind::Move && created {
            let r = self.retry(src, |_| vfs::rename(src, dst, false))?;
            match r {
                Some(true) => return Ok(true),
                Some(false) => {}
                None => return Ok(false),
            }
        }
        // Listed before the new directory is made, which can be inside this one by way of a link.
        let Some(list) = self.retry(src, |_| vfs::read_dir(src))? else { return Ok(false) };
        if created {
            if self.retry(dst, |_| vfs::create_dir(dst))?.is_none() {
                return Ok(false);
            }
        } else if !vfs::is_dir(dst) {
            return self.refuse(dst, "A file with this name already exists");
        }
        let far = remote::is(src) || remote::is(dst);
        let mut all = true;
        for (n, m) in list {
            let to = if remote::is(src) && !remote::is(dst) { local_name(&n) } else { n.clone() };
            // Each question to a server takes time, so what is known is not asked again.
            all &= self.transfer(&vfs::join(src, &n), &vfs::join(dst, to), far.then_some(m), far && created)?;
        }
        if created {
            // Set last: a read-only directory could not have been filled. Not worth an error.
            if remote::is(dst) {
                let _ = m.mode.map(|x| vfs::set_attrs(dst, x & 0o777));
                let _ = m.time.map(|t| vfs::set_time(dst, t));
                return self.moved(src, dst, all);
            }
            #[cfg(unix)]
            if let Ok(f) = std::fs::File::open(dst) {
                if let Some(t) = m.time {
                    let _ = f.set_modified(t);
                }
                if let Some(x) = m.mode {
                    let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(x));
                }
            }
            #[cfg(not(unix))]
            let _ = m;
        }
        self.moved(src, dst, all)
    }

    /// The source directory goes away when everything has left it.
    fn moved(&mut self, src: &Path, dst: &Path, all: bool) -> Res {
        if all && self.kind == Kind::Move {
            return self.leave(src, dst, true, 0);
        }
        Ok(all)
    }

    fn remove_file(&mut self, p: &Path) -> Result<Option<()>, Stop> {
        self.retry(p, |_| vfs::remove_file(p))
    }

    fn delete(&mut self, p: &Path, top: bool) -> Res {
        self.check()?;
        let Some(m) = self.retry(p, |_| vfs::lstat(p))? else { return Ok(false) };
        self.delete_as(p, m, top)
    }

    fn delete_as(&mut self, p: &Path, m: Meta, top: bool) -> Res {
        self.check()?;
        self.progress.lock().unwrap().from = p.to_string_lossy().into_owned();
        if !m.link && safe::in_use(p) {
            return self.refuse(p, IN_USE);
        }
        if !m.dir {
            // The read-only flag of a link belongs to its target.
            if !m.link && m.readonly && !self.may_touch_readonly(p)? {
                self.passed(m.len);
                return Ok(false);
            }
            let ok = self.remove_file(p)?.is_some();
            self.passed(m.len);
            return Ok(ok);
        }
        let Some(list) = self.retry(p, |_| vfs::read_dir(p))? else { return Ok(false) };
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
        for (n, m) in list {
            all &= self.delete_as(&vfs::join(p, n), m, false)?;
        }
        if !all {
            return Ok(false);
        }
        Ok(self.retry(p, |_| {
            if m.readonly {
                vfs::make_writable(p)?;
            }
            vfs::remove_dir(p)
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
    if let Some(p) = remote::typed(dir, to) {
        return p;
    }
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
    plan_to(dir, names, target, slash)
}

/// `slash`: the target is a directory, even if it does not exist yet.
fn plan_to(dir: &Path, names: &[std::ffi::OsString], target: PathBuf, slash: bool) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let beside = |n: String| vfs::join(&vfs::parent(&target).unwrap_or_default(), n);
    // An empty path on a server is the home directory.
    let slash = slash || remote::split(&target).is_some_and(|s| s.1.is_empty() || s.1 == b"/");
    let last = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // On Unix a file can really be called `*`; an existing name wins over the mask.
    let masked = last.contains(['*', '?']) && !exists(&target);
    let into = !masked && (vfs::is_dir(&target) || slash || names.len() > 1);
    let pairs: Vec<(PathBuf, PathBuf)> = names
        .iter()
        .map(|n| {
            let src = vfs::join(dir, n);
            // Found files are given with their paths.
            let n = &Path::new(n).file_name().unwrap_or(n).to_os_string();
            let dst = if masked {
                beside(mask_name(&last, &n.to_string_lossy()))
            } else if into && !same_name_only_case(&src, &target) {
                vfs::join(&target, if remote::is(dir) && !remote::is(&target) { local_name(n) } else { n.clone() })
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
        && !remote::is(src)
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
