//! An open container.
use crate::crypt::{derive, padme, random, stored, Cipher, Key, Locked, CHUNK, TAG};
use crate::error::{Error, Result};
use crate::file::{read_at, read_chunk, write_at, Reader, User, Writer, FILE};
use crate::head::{Commit, NewSlot, Place, SlotKind, Slots, Unlock, HEAD, SLOTS, START};
use crate::keys::PublicKey;
use crate::node::{check, good_name, read_infos, write_infos, Body, Extent, Item, Node, SlotInfo};
use crate::seen::Mark;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

const DIR: u8 = 1;
const INFO: u8 = 3;
/// Directories inside each other.
const DEEP: usize = 512;

pub struct Vault {
    pub path: PathBuf,
    pub(crate) file: RwLock<Arc<File>>,
    /// Open files. The container is not rebuilt while there are any.
    pub(crate) users: AtomicUsize,
    readonly: bool,
    st: Mutex<State>,
}

struct State {
    master: Arc<Locked>,
    slots: Slots,
    infos: Vec<SlotInfo>,
    infos_dirty: bool,
    commit: Commit,
    root: Node,
    /// Both heads as they are in the file; `None` after an error in writing them.
    heads: Option<Vec<u8>>,
    /// Number of objects made since opening.
    count: u64,
    /// First and last change since the last commit.
    changed: Option<(Instant, Instant)>,
    /// `end` at the last commit.
    settled: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub dir: bool,
    pub link: bool,
    pub len: u64,
    pub time: Option<SystemTime>,
    pub mode: Option<u32>,
    pub attrs: u32,
}

/// What was found when opening.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Opened {
    /// The last change was interrupted, or one of the heads was damaged. Nothing committed is lost.
    pub repaired: bool,
    /// The end of the file is missing. It is opened for reading only.
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub number: usize,
    pub kind: SlotKind,
    pub label: String,
}

fn not_found() -> Error {
    Error::Io(io::ErrorKind::NotFound.into())
}

fn exists() -> Error {
    Error::Io(io::ErrorKind::AlreadyExists.into())
}

/// Composed letters, no empty parts.
fn parts(p: &str) -> Result<Vec<String>> {
    let v: Vec<String> = p.split('/').filter(|s| !s.is_empty()).map(|s| s.nfc().collect()).collect();
    if v.len() > DEEP || !v.iter().all(|n| good_name(n)) {
        return Err(Error::Io(io::Error::new(io::ErrorKind::InvalidInput, "This name is not possible in a container")));
    }
    Ok(v)
}

fn split(mut p: Vec<String>) -> Result<(Vec<String>, String)> {
    let name = p.pop().ok_or_else(|| Error::Io(io::ErrorKind::InvalidInput.into()))?;
    Ok((p, name))
}

fn lock(f: &File) -> Result<()> {
    match f.try_lock() {
        Err(TryLockError::WouldBlock) => Err(Error::Busy),
        // Some network drives have no locks; `Changed` is noticed there, too.
        _ => Ok(()),
    }
}

/// A new name is safe on the disk only when its directory is, too.
fn sync_dir(_p: &Path) {
    #[cfg(unix)]
    if let Some(d) = _p.parent() {
        let d = if d.as_os_str().is_empty() { Path::new(".") } else { d };
        let _ = File::open(d).and_then(|d| d.sync_all());
    }
}

/// Appends an encrypted object to `buf`.
fn seal(buf: &mut Vec<u8>, key: &Key, kind: u8, data: &[u8]) {
    let c = Cipher::new(key, kind);
    let padded = padme(data.len() as u64) as usize;
    let mut chunk = Zeroizing::new(Vec::with_capacity(CHUNK + TAG));
    for i in 0..padded.div_ceil(CHUNK) {
        let (a, b) = (i * CHUNK, ((i + 1) * CHUNK).min(padded));
        chunk.clear();
        chunk.extend_from_slice(&data[a.min(data.len())..b.min(data.len())]);
        chunk.resize(b - a, 0);
        c.seal(i as u64, b == padded, &mut chunk, 0);
        buf.extend_from_slice(&chunk);
    }
}

fn load_copy(f: &File, p: &Place, copy: usize, kind: u8) -> Result<Zeroizing<Vec<u8>>> {
    let c = Cipher::new(&p.key, kind);
    let padded = padme(p.len);
    let parts = [(p.at[copy], stored(p.len))];
    let mut out = Zeroizing::new(vec![]);
    let mut buf = Zeroizing::new(vec![]);
    for i in 0..padded.div_ceil(CHUNK as u64) {
        let last = read_chunk(f, &parts, padded, i, &mut buf)?;
        let data = c.open(i, last, &mut buf)?;
        if i == 0 {
            // After the first chunk has proved that the length is not a joke.
            out.reserve_exact(padded as usize);
        }
        out.extend_from_slice(data);
    }
    out.truncate(p.len as usize);
    Ok(out)
}

fn load(f: &File, p: &Place, kind: u8, end: u64) -> Result<Zeroizing<Vec<u8>>> {
    check(p, end)?;
    load_copy(f, p, 0, kind).or_else(|_| load_copy(f, p, 1, kind))
}

fn load_node(f: &File, p: &Place, end: u64) -> Result<Node> {
    Node::read(&load(f, p, DIR, end)?, end)
}

/// Reads every directory below `n`. `budget`: a valid tree does not have more bytes than the file.
fn load_all(f: &File, n: &mut Node, end: u64, budget: &mut u64, deep: usize) -> Result<()> {
    if deep > DEEP {
        return Err(Error::Damaged("the directories do not end"));
    }
    for i in n.items.values_mut() {
        *budget = budget.checked_sub(i.bytes()).ok_or(Error::Damaged("the directories do not end"))?;
        if let Body::Dir { place, node } = &mut i.body {
            if node.is_none() {
                let p = place.as_ref().expect("it is in memory or in the file");
                *node = Some(Box::new(load_node(f, p, end)?));
            }
            load_all(f, node.as_mut().unwrap(), end, budget, deep + 1)?;
        }
    }
    Ok(())
}

fn info(i: &Item) -> Info {
    let len = match &i.body {
        Body::File { len, .. } => *len,
        Body::Link(t) => t.len() as u64,
        _ => 0,
    };
    let (dir, link) = (matches!(i.body, Body::Dir { .. }), matches!(i.body, Body::Link(_)));
    Info { dir, link, len, time: i.time, mode: i.mode, attrs: i.attrs }
}

impl State {
    fn new(master: Key, slots: Slots) -> State {
        State {
            master: Arc::new(Locked::new(&master)),
            slots,
            infos: vec![],
            infos_dirty: true,
            commit: Commit { end: START, ..Commit::default() },
            root: Node { dirty: true, ..Node::default() },
            heads: None,
            count: 0,
            changed: None,
            settled: START,
        }
    }

    /// A key that never repeats, even if the random numbers of the system are bad.
    fn object_key(&mut self) -> Result<Key> {
        self.count += 1;
        let gen = derive::<32>(self.slots.id(), &self.master[..], &[b"hcv1 object"]);
        let r = Zeroizing::new(random::<32>()?);
        let at = [(self.commit.generation + 1).to_le_bytes(), self.count.to_le_bytes()].concat();
        Ok(derive(&gen[..], &r[..], &[&at]))
    }

    fn touch(&mut self) {
        let now = Instant::now();
        self.changed = Some((self.changed.map_or(now, |c| c.0), now));
    }

    fn add_slot(&mut self, new: &NewSlot, label: &str) -> Result<usize> {
        let master = self.master.clone();
        let i = self.slots.add(new, &master)?;
        let public = if let NewSlot::PublicKey(k) = new { k.bytes.clone() } else { vec![] };
        let mut n = label.len().min(1000);
        while !label.is_char_boundary(n) {
            n -= 1;
        }
        self.infos.retain(|s| s.slot != i as u8);
        self.infos.push(SlotInfo { slot: i as u8, label: label[..n].into(), public });
        self.infos_dirty = true;
        Ok(i)
    }

    /// The directory `path`. With `change`, it and everything above it will be written again.
    fn dir(&mut self, f: &File, path: &[String], change: bool) -> Result<&mut Node> {
        let end = self.commit.end;
        let mut n = &mut self.root;
        n.dirty |= change;
        for name in path {
            let i = n.items.get_mut(name).ok_or_else(not_found)?;
            let Body::Dir { place, node } = &mut i.body else {
                return Err(Error::Io(io::ErrorKind::NotADirectory.into()));
            };
            if node.is_none() {
                let p = place.as_ref().expect("it is in memory or in the file");
                *node = Some(Box::new(load_node(f, p, end)?));
            }
            n = node.as_mut().unwrap();
            n.dirty |= change;
        }
        Ok(n)
    }

    fn item(&mut self, f: &File, path: &[String], change: bool) -> Result<&mut Item> {
        let (name, dir) = path.split_last().ok_or_else(|| Error::Io(io::ErrorKind::InvalidInput.into()))?;
        // Looked for first, so that a wrong name does not cause writing.
        if change && !self.dir(f, dir, false)?.items.contains_key(name) {
            return Err(not_found());
        }
        self.dir(f, dir, change)?.items.get_mut(name).ok_or_else(not_found)
    }

    /// Puts something in a directory and counts the space.
    fn insert(&mut self, f: &File, dir: &[String], name: String, item: Item) -> Result<()> {
        let new = item.bytes();
        let old = self.dir(f, dir, true)?.items.insert(name, item).map_or(0, |i| i.bytes());
        self.commit.live = (self.commit.live + new).saturating_sub(old);
        self.stamp(f, dir)
    }

    fn take(&mut self, f: &File, dir: &[String], name: &str) -> Result<Item> {
        let i = self.dir(f, dir, true)?.items.remove(name).ok_or_else(not_found)?;
        self.commit.live = self.commit.live.saturating_sub(i.bytes());
        self.stamp(f, dir)?;
        Ok(i)
    }

    /// The time of a directory is when its list last changed.
    fn stamp(&mut self, f: &File, dir: &[String]) -> Result<()> {
        if !dir.is_empty() {
            self.item(f, dir, false)?.time = Some(SystemTime::now());
        }
        self.touch();
        Ok(())
    }
}

/// Bytes that the changed directories will take.
fn planned(n: &Node) -> u64 {
    let below = n.items.values().filter_map(|i| match &i.body {
        Body::Dir { node: Some(n), .. } if n.dirty => Some(planned(n)),
        _ => None,
    });
    stored(n.size() as u64) + below.sum::<u64>()
}

/// Puts an object in both of its places: the second copies follow all of the first ones.
fn place(st: &mut State, buf: &mut Vec<u8>, total: u64, kind: u8, data: &[u8], old: u64) -> Result<Place> {
    let key = st.object_key()?;
    let at = st.commit.end + buf.len() as u64;
    seal(buf, &key, kind, data);
    st.commit.live = (st.commit.live + 2 * stored(data.len() as u64)).saturating_sub(old);
    Ok(Place { at: [at, at + total], len: data.len() as u64, key })
}

fn write_tree(st: &mut State, n: &mut Node, buf: &mut Vec<u8>, total: u64, old: u64) -> Result<Place> {
    for i in n.items.values_mut() {
        let old = i.bytes();
        if let Body::Dir { place, node: Some(n) } = &mut i.body {
            if n.dirty {
                *place = Some(write_tree(st, n, buf, total, old)?);
            }
        }
    }
    let p = place(st, buf, total, DIR, &n.write(), old)?;
    n.dirty = false;
    Ok(p)
}

/// After an error: what should have been written from `end` on is still to be written.
fn unwritten(n: &mut Node, end: u64) {
    for i in n.items.values_mut() {
        if let Body::Dir { place, node: Some(node) } = &mut i.body {
            unwritten(node, end);
            node.dirty |= place.as_ref().is_none_or(|p| p.at[0] >= end);
            n.dirty |= node.dirty;
        }
    }
}

fn commit(f: &File, st: &mut State) -> Result<()> {
    if let Some(h) = &st.heads {
        let mut now = vec![0; 2 * HEAD];
        read_at(f, &mut now, 0)?;
        if now != *h {
            return Err(Error::Changed);
        }
    }
    let end = st.commit.end;
    let mut root = std::mem::take(&mut st.root);
    let r = objects(f, st, &mut root);
    if r.is_err() {
        unwritten(&mut root, end);
        root.dirty = true;
        st.infos_dirty = true;
        st.commit.end = end;
    }
    st.root = root;
    r?;
    // From here an error leaves the state in the file unknown, but one of the heads is always whole.
    st.heads = None;
    st.commit.generation += 1;
    write_heads(f, st)?;
    st.changed = None;
    st.settled = st.commit.end;
    Ok(())
}

fn objects(f: &File, st: &mut State, root: &mut Node) -> Result<()> {
    let infos = Zeroizing::new(write_infos(&st.infos));
    let mut total = if root.dirty { planned(root) } else { 0 };
    if st.infos_dirty {
        total += stored(infos.len() as u64);
    }
    let mut buf = Vec::with_capacity(total as usize);
    let size = |p: &Place| if p.at[0] == 0 { 0 } else { 2 * stored(p.len) };
    if st.infos_dirty {
        let old = size(&st.commit.info);
        st.commit.info = place(st, &mut buf, total, INFO, &infos, old)?;
        st.infos_dirty = false;
    }
    if root.dirty {
        let old = size(&st.commit.root);
        st.commit.root = write_tree(st, root, &mut buf, total, old)?;
    }
    debug_assert_eq!(buf.len() as u64, total);
    write_at(f, &buf, st.commit.end)?;
    write_at(f, &buf, st.commit.end + total)?;
    st.commit.end += 2 * total;
    f.sync_all()?;
    Ok(())
}

/// One after the other, so that a power cut always leaves a whole one.
fn write_heads(f: &File, st: &mut State) -> Result<()> {
    let mut both = vec![];
    for i in 0..2 {
        let h = st.slots.seal(&st.commit, &st.master)?;
        write_at(f, &h, (i * HEAD) as u64)?;
        f.sync_all()?;
        both.extend(h);
    }
    st.heads = Some(both);
    Ok(())
}

impl Vault {
    /// Makes a new container; there must be no file with this name.
    pub fn create(path: &Path, slots: &[(NewSlot, &str)]) -> Result<Arc<Vault>> {
        if slots.is_empty() {
            return Err(Error::Slots("A container needs a password or a key"));
        }
        let mut st = State::new(Key::new(random()?), Slots::new()?);
        for (s, label) in slots {
            st.add_slot(s, label)?;
        }
        let f = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        let r = lock(&f).and_then(|()| commit(&f, &mut st));
        if let Err(e) = r {
            drop(f);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        sync_dir(path);
        Ok(Vault::with(path, f, false, st))
    }

    fn with(path: &Path, f: File, readonly: bool, st: State) -> Arc<Vault> {
        let file = RwLock::new(Arc::new(f));
        // Whoever compares it with another path must not be misled by links or short names.
        let path = path.canonicalize().unwrap_or_else(|_| path.into());
        Arc::new(Vault { path, file, users: AtomicUsize::new(0), readonly, st: Mutex::new(st) })
    }

    /// The kinds of the slots, readable without a key. Tells also if a newer program is needed.
    pub fn kinds(path: &Path) -> Result<Vec<SlotKind>> {
        let f = File::open(path)?;
        let mut h = vec![0; HEAD];
        read_at(&f, &mut h, 0)?;
        let s = Slots::parse(&h).or_else(|e| {
            read_at(&f, &mut h, HEAD as u64)?;
            Slots::parse(&h).map_err(|_| e)
        })?;
        Ok(s.used().map(|(_, k)| k).collect())
    }

    /// `free`: memory in KiB that the password may cost without `Error::Costly`.
    pub fn open(path: &Path, with: &Unlock, free: u32, write: bool) -> Result<(Arc<Vault>, Opened)> {
        let rw = OpenOptions::new().read(true).write(true).open(path);
        let (f, mut readonly) = match rw {
            Ok(f) if write => (f, false),
            Err(e) if write && !matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem) => {
                return Err(e.into())
            }
            _ => (File::open(path)?, true),
        };
        if !readonly {
            lock(&f)?;
        } else if let Err(TryLockError::WouldBlock) = f.try_lock_shared() {
            return Err(Error::Busy);
        }
        let mut heads = vec![0; 2 * HEAD];
        read_at(&f, &mut heads, 0).map_err(|_| Error::Foreign)?;
        let (a, b) = heads.split_at(HEAD);
        let (sa, sb) = (Slots::parse(a), Slots::parse(b));
        let master = match (&sa, &sb) {
            (Err(e), Err(_)) => {
                return Err(match e {
                    Error::Newer(v, s) => Error::Newer(*v, *s),
                    Error::Damaged(s) => Error::Damaged(s),
                    _ => Error::Foreign,
                })
            }
            (Ok(a), Err(_)) => a.unlock(with, free, None)?,
            (Err(_), Ok(b)) => b.unlock(with, free, None)?,
            (Ok(a), Ok(b)) => a.unlock(with, free, None).or_else(|e| match b.unlock(with, free, Some(a)) {
                Err(Error::WrongKey) => Err(e),
                r => r,
            })?,
        };
        let try_head = |s: Result<Slots>, h: &[u8]| s.and_then(|s| Ok((Slots::commit(h, &master)?, s)));
        let (ca, cb) = (try_head(sa, a), try_head(sb, b));
        let same = matches!((&ca, &cb), (Ok(a), Ok(b)) if a.0.generation == b.0.generation && a.1 == b.1);
        let (c, slots) = match (ca, cb) {
            (Ok(a), Ok(b)) => if b.0.generation > a.0.generation { b } else { a },
            (Ok(a), _) => a,
            (_, Ok(b)) => b,
            (Err(e), _) => return Err(e),
        };
        let len = f.metadata()?.len();
        let cut = len < c.end;
        readonly |= cut;
        let infos = read_infos(&load(&f, &c.info, INFO, c.end)?)?;
        let root = load_node(&f, &c.root, c.end)?;
        let mut st = State { infos, infos_dirty: false, root, settled: c.end, commit: c, ..State::new(master, slots) };
        if !readonly {
            if len > st.commit.end {
                f.set_len(st.commit.end)?;
            }
            if same {
                st.heads = Some(heads);
            } else {
                write_heads(&f, &mut st)?;
            }
        }
        Ok((Vault::with(path, f, readonly, st), Opened { repaired: !same, cut }))
    }

    fn state(&self) -> (MutexGuard<'_, State>, Arc<File>) {
        let st = self.st.lock().unwrap();
        let f = self.file.read().unwrap().clone();
        (st, f)
    }

    fn change(&self) -> Result<(MutexGuard<'_, State>, Arc<File>)> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        Ok(self.state())
    }

    pub fn readonly(&self) -> bool {
        self.readonly
    }

    /// Bytes in use, and bytes that `compact` would free.
    pub fn space(&self) -> (u64, u64) {
        let (st, _) = self.state();
        let all = st.commit.end - START;
        (st.commit.live, all.saturating_sub(st.commit.live))
    }

    pub fn mark(&self) -> Mark {
        let (st, _) = self.state();
        let id = derive(st.slots.id(), &st.master[..], &[b"hcv1 seen"]);
        let tag = derive(st.slots.id(), &st.commit.plain(), &[b"hcv1 mark"]);
        Mark { id: *id, generation: st.commit.generation, tag: *tag }
    }

    // ------------------------------------------------------------ reading

    pub fn info(&self, path: &str) -> Result<Info> {
        let p = parts(path)?;
        if p.is_empty() {
            return Ok(Info { dir: true, link: false, len: 0, time: None, mode: None, attrs: 0 });
        }
        let (mut st, f) = self.state();
        st.item(&f, &p, false).map(|i| info(i))
    }

    pub fn list(&self, path: &str) -> Result<Vec<(String, Info)>> {
        let p = parts(path)?;
        let (mut st, f) = self.state();
        Ok(st.dir(&f, &p, false)?.items.iter().map(|(n, i)| (n.clone(), info(i))).collect())
    }

    pub fn read_link(&self, path: &str) -> Result<String> {
        let (mut st, f) = self.state();
        match &st.item(&f, &parts(path)?, false)?.body {
            Body::Link(t) => Ok(t.clone()),
            _ => Err(Error::Io(io::ErrorKind::InvalidInput.into())),
        }
    }

    pub fn open_file(self: &Arc<Self>, path: &str) -> Result<Reader> {
        let (mut st, f) = self.state();
        match &st.item(&f, &parts(path)?, false)?.body {
            Body::File { len, key, parts } => Ok(Reader::new(User::new(self), key, *len, parts.clone())),
            Body::Dir { .. } => Err(Error::Io(io::ErrorKind::IsADirectory.into())),
            Body::Link(_) => Err(Error::Io(io::ErrorKind::InvalidInput.into())),
        }
    }

    // ------------------------------------------------------------ writing

    /// Where something new goes.
    fn free_place(st: &mut State, f: &File, path: &str) -> Result<(Vec<String>, String)> {
        let (dir, name) = split(parts(path)?)?;
        if st.dir(f, &dir, false)?.items.contains_key(&name) {
            return Err(exists());
        }
        Ok((dir, name))
    }

    fn add(&self, path: &str, item: Item) -> Result<()> {
        let (mut st, f) = self.change()?;
        let (dir, name) = Self::free_place(&mut st, &f, path)?;
        st.insert(&f, &dir, name, item)
    }

    /// A new file, visible after `Writer::finish`.
    pub fn create_file(self: &Arc<Self>, path: &str) -> Result<Writer> {
        let (mut st, f) = self.change()?;
        Self::free_place(&mut st, &f, path)?;
        let key = st.object_key()?;
        Ok(Writer::new(User::new(self), path.into(), key))
    }

    pub(crate) fn append(&self, data: &[u8]) -> Result<u64> {
        let (mut st, f) = self.change()?;
        let at = st.commit.end;
        write_at(&f, data, at)?;
        st.commit.end += data.len() as u64;
        Ok(at)
    }

    pub(crate) fn add_file(
        &self,
        path: &str,
        (len, key, parts): (u64, Key, Vec<Extent>),
        time: Option<SystemTime>,
        mode: Option<u32>,
        attrs: u32,
    ) -> Result<()> {
        let mut i = Item::new(Body::File { len, key, parts });
        (i.time, i.mode, i.attrs) = (time.or(i.time), mode, attrs);
        self.add(path, i)
    }

    pub fn create_dir(&self, path: &str) -> Result<()> {
        let node = Some(Box::new(Node { dirty: true, ..Node::default() }));
        self.add(path, Item::new(Body::Dir { place: None, node }))
    }

    pub fn symlink(&self, target: &str, path: &str) -> Result<()> {
        if target.len() > u16::MAX as usize {
            return Err(Error::Io(io::ErrorKind::InvalidInput.into()));
        }
        self.add(path, Item::new(Body::Link(target.into())))
    }

    /// Removes a file, a link or an empty directory.
    pub fn remove(&self, path: &str) -> Result<()> {
        let (mut st, f) = self.change()?;
        let p = parts(path)?;
        let is_dir = matches!(st.item(&f, &p, false)?.body, Body::Dir { .. });
        if is_dir && !st.dir(&f, &p, false)?.items.is_empty() {
            return Err(Error::Io(io::ErrorKind::DirectoryNotEmpty.into()));
        }
        let (dir, name) = split(p)?;
        st.take(&f, &dir, &name).map(drop)
    }

    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let (mut st, f) = self.change()?;
        let (from, to) = (parts(from)?, parts(to)?);
        let is_dir = matches!(st.item(&f, &from, false)?.body, Body::Dir { .. });
        if from == to {
            return Ok(());
        }
        if to.starts_with(&from) {
            return Err(Error::Io(io::Error::new(io::ErrorKind::InvalidInput, "A directory cannot be moved into itself")));
        }
        let (dir, name) = split(from)?;
        let (to_dir, to_name) = split(to)?;
        if let Some(old) = st.dir(&f, &to_dir, false)?.items.get(&to_name) {
            if !replace || is_dir || matches!(old.body, Body::Dir { .. }) {
                return Err(exists());
            }
        }
        let i = st.take(&f, &dir, &name)?;
        st.insert(&f, &to_dir, to_name, i)
    }

    /// Sets what is given.
    pub fn set(&self, path: &str, time: Option<SystemTime>, mode: Option<u32>, attrs: Option<u32>) -> Result<()> {
        let (mut st, f) = self.change()?;
        let i = st.item(&f, &parts(path)?, true)?;
        i.time = time.or(i.time);
        i.mode = mode.map(|m| m & 0o7777).or(i.mode);
        i.attrs = attrs.unwrap_or(i.attrs);
        st.touch();
        Ok(())
    }

    /// Everything done so far survives a power cut after this, and what was deleted cannot be read.
    pub fn commit(&self) -> Result<()> {
        if self.readonly {
            return Ok(());
        }
        let (mut st, f) = self.state();
        if st.changed.is_none() && st.heads.is_some() {
            return Ok(());
        }
        commit(&f, &mut st)
    }

    /// To be called every second or so: commits after a pause, and now and then in long work.
    pub fn tick(&self) -> Result<()> {
        let due = {
            let (st, _) = self.state();
            let long = |t: &Instant, s| t.elapsed() > Duration::from_secs(s);
            st.changed.is_some_and(|(a, b)| long(&a, 60) || long(&b, 2) || st.commit.end - st.settled > 1 << 30)
        };
        if due { self.commit() } else { Ok(()) }
    }

    // ------------------------------------------------------------ keys

    pub fn slots(&self) -> Vec<Slot> {
        let (st, _) = self.state();
        let label = |i: usize| st.infos.iter().find(|s| s.slot as usize == i).map_or(String::new(), |s| s.label.clone());
        st.slots.used().map(|(number, kind)| Slot { number, kind, label: label(number) }).collect()
    }

    pub fn add_slot(&self, new: &NewSlot, label: &str) -> Result<usize> {
        let (mut st, f) = self.change()?;
        let i = st.add_slot(new, label)?;
        commit(&f, &mut st).map(|()| i)
    }

    /// Old copies of the container still open with the removed key; `rekey` is for a leaked one.
    pub fn remove_slot(&self, i: usize) -> Result<()> {
        let (mut st, f) = self.change()?;
        if i >= SLOTS || st.slots.kind(i).is_none() {
            return Err(Error::Slots("There is no such key"));
        }
        if st.slots.used().count() == 1 {
            return Err(Error::Slots("The last key cannot be removed"));
        }
        st.slots.remove(i);
        st.infos.retain(|s| s.slot as usize != i);
        st.infos_dirty = true;
        commit(&f, &mut st)
    }

    /// Is this the password or key of the container? Asked before serious things.
    pub fn check(&self, with: &Unlock) -> Result<()> {
        let slots = self.state().0.slots.clone();
        slots.unlock(with, u32::MAX, None).map(drop)
    }

    // ------------------------------------------------------------ the whole file

    /// Frees the space of deleted files. `on` gets the bytes done and all, and can stop it.
    pub fn compact(&self, on: &mut dyn FnMut(u64, u64) -> bool) -> Result<()> {
        self.rebuild(None, on)
    }

    /// Encrypts everything again under a new master key and in the newest format. Only `slots` and,
    /// if `people`, the public keys that could open it so far will open it.
    pub fn rekey(&self, slots: &[(NewSlot, &str)], people: bool, on: &mut dyn FnMut(u64, u64) -> bool) -> Result<()> {
        let mut st = State::new(Key::new(random()?), Slots::new()?);
        for (s, label) in slots {
            st.add_slot(s, label)?;
        }
        if people {
            let old = self.state().0.infos.clone();
            for i in old.iter().filter(|i| !i.public.is_empty()) {
                st.add_slot(&NewSlot::PublicKey(&PublicKey::from_bytes(&i.public, "")?), &i.label)?;
            }
        }
        if st.slots.used().next().is_none() {
            return Err(Error::Slots("A container needs a password or a key"));
        }
        self.rebuild(Some(st), on)
    }

    fn rebuild(&self, fresh: Option<State>, on: &mut dyn FnMut(u64, u64) -> bool) -> Result<()> {
        let (mut st, old) = self.change()?;
        if self.users.load(Ordering::SeqCst) > 0 {
            return Err(Error::Busy);
        }
        if st.changed.is_some() || st.heads.is_none() {
            commit(&old, &mut st)?;
        }
        let rekey = fresh.is_some();
        let mut new = match fresh {
            Some(s) => s,
            None => {
                let mut s = State::new(Key::new(**st.master), st.slots.clone());
                s.infos = st.infos.clone();
                s.commit.generation = st.commit.generation;
                s.count = st.count;
                s
            }
        };
        let mut root = st.root.clone();
        load_all(&old, &mut root, st.commit.end, &mut { st.commit.end }, 0)?;

        let r: [u8; 4] = random()?;
        // A link to the container stays a link.
        let path = self.path.canonicalize()?;
        let mut tmp = path.clone().into_os_string();
        tmp.push(format!(".{:08x}.tmp", u32::from_le_bytes(r)));
        let tmp = PathBuf::from(tmp);
        let f = OpenOptions::new().read(true).write(true).create_new(true).open(&tmp)?;
        let all = st.commit.live;
        let build = (|| {
            lock(&f)?;
            f.set_permissions(old.metadata()?.permissions())?;
            let mut done = 0;
            move_files((&old, &f), &mut root, &mut new, rekey, &mut |n| {
                done += n;
                on(done.min(all), all)
            })?;
            new.root = root;
            commit(&f, &mut new)
        })();
        if let Err(e) = build {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        // Windows does not replace a file that is open and locked, so the old one is closed first.
        drop(old);
        *self.file.write().unwrap() = Arc::new(f);
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let back = OpenOptions::new().read(true).write(true).open(&path)?;
            let _ = back.try_lock();
            *self.file.write().unwrap() = Arc::new(back);
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        sync_dir(&path);
        *st = new;
        Ok(())
    }

    /// Decrypts everything, both copies of the directories, too. Gives the paths that are damaged.
    pub fn verify(self: &Arc<Self>, on: &mut dyn FnMut(u64, u64) -> bool) -> Result<Vec<String>> {
        self.commit()?;
        let (st, f) = self.state();
        let _user = User::new(self);
        let (c, all) = (st.commit.clone(), st.commit.live);
        drop(st);
        let mut bad = vec![];
        let mut done = 0;
        let mut on = |n| {
            done += n;
            on(done.min(all), all)
        };
        let copies = |p: &Place, kind| (0..2).all(|i| load_copy(&f, p, i, kind).is_ok());
        if !copies(&c.info, INFO) || !copies(&c.root, DIR) {
            bad.push("/".into());
        }
        let root = load_node(&f, &c.root, c.end)?;
        let mut todo = vec![(String::new(), root)];
        let mut budget = c.end;
        while let Some((path, n)) = todo.pop() {
            for (name, i) in n.items {
                let p = format!("{path}/{name}");
                budget = budget.checked_sub(i.bytes()).ok_or(Error::Damaged("the directories do not end"))?;
                match i.body {
                    Body::Dir { place: Some(d), .. } => {
                        if !copies(&d, DIR) {
                            bad.push(p.clone());
                        }
                        match load_node(&f, &d, c.end) {
                            Ok(n) => todo.push((p, n)),
                            Err(_) if bad.last() != Some(&p) => bad.push(p),
                            Err(_) => {}
                        }
                        if !on(2 * stored(d.len)) {
                            return Err(Error::Stopped);
                        }
                    }
                    Body::File { len, key, parts } => {
                        let c = Cipher::new(&key, FILE);
                        let r = chunks(&f, &parts, len, &mut |i, last, buf| {
                            let n = buf.len() as u64;
                            let d = c.open(i, last, buf)?;
                            let used = len.saturating_sub(i * CHUNK as u64).min(d.len() as u64) as usize;
                            if d[used..].iter().any(|b| *b != 0) {
                                return Err(Error::Damaged("a file has something after its end"));
                            }
                            if on(n) { Ok(()) } else { Err(Error::Stopped) }
                        });
                        match r {
                            Err(Error::Stopped) => return r.map(|()| vec![]),
                            Err(_) => bad.push(p),
                            Ok(()) => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(bad)
    }
}

type OnChunk<'a> = &'a mut dyn FnMut(u64, bool, &mut Vec<u8>) -> Result<()>;

fn chunks(f: &File, parts: &[Extent], len: u64, on: OnChunk) -> Result<()> {
    let padded = padme(len);
    let mut buf = Zeroizing::new(vec![]);
    for i in 0..padded.div_ceil(CHUNK as u64) {
        let last = read_chunk(f, parts, padded, i, &mut buf)?;
        on(i, last, &mut buf)?;
    }
    Ok(())
}

/// Copies the files below `n` to the end of the new container, as they are or under new keys.
fn move_files(
    (from, to): (&File, &File),
    n: &mut Node,
    st: &mut State,
    rekey: bool,
    on: &mut dyn FnMut(u64) -> bool,
) -> Result<()> {
    n.dirty = true;
    for i in n.items.values_mut() {
        match &mut i.body {
            Body::Dir { place, node } => {
                *place = None;
                move_files((from, to), node.as_mut().expect("everything was read"), st, rekey, on)?;
            }
            Body::File { len, key, parts } => {
                let new = if rekey { st.object_key()? } else { key.clone() };
                let (old, cipher) = (Cipher::new(key, FILE), Cipher::new(&new, FILE));
                let start = st.commit.end;
                let mut out = Vec::with_capacity(4 << 20);
                chunks(from, parts, *len, &mut |i, last, buf| {
                    if rekey {
                        let n = old.open(i, last, buf)?.len();
                        buf.truncate(n);
                        cipher.seal(i, last, buf, 0);
                    }
                    out.extend_from_slice(buf);
                    if last || out.len() + CHUNK + TAG > 4 << 20 {
                        write_at(to, &out, st.commit.end)?;
                        st.commit.end += out.len() as u64;
                        let go = on(out.len() as u64);
                        out.clear();
                        if !go {
                            return Err(Error::Stopped);
                        }
                    }
                    Ok(())
                })?;
                *key = new;
                *parts = vec![(start, st.commit.end - start)];
                st.commit.live += stored(*len);
            }
            Body::Link(_) => {}
        }
    }
    Ok(())
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = self.commit();
    }
}
