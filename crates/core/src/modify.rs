//! Changing the inside of an archive. A part of the job worker.
//!
//! No format allows safe changes in place, so a new archive is written beside the old one and takes
//! its name at the end. Entries that stay are copied as they are, without compressing them again.
use super::archive::{is_locked, key_of, list, stream, tar_text, zip_name, Fail, Format, Listing, Metered, Seven, UNKNOWN};
use super::pack::{seven_methods, Done, GzOut, Key, Node, BLOCK};
use super::{exists, mask_name, resolve, Ask, Answer, Res, Stop, Worker};
use crate::platform::{self, TempDir};
use crate::pool::{cores, Pool};
use crate::secret;
use sevenz_rust2::{encoder_options::Lzma2Options, ArchiveEntry, BlockDecoder, Error, PreparedBlock, SourceReader};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NO_PASSWORD: &str = "it needs a password";

/// A place in an archive.
pub struct Dest {
    pub archive: PathBuf,
    /// A directory or a new name, with `/` between the parts; empty at the top.
    pub inner: String,
    /// The user marked it as a directory.
    pub slash: bool,
}

pub enum Change {
    Mkdir(PathBuf, String),
    Remove(PathBuf, Vec<String>),
    Add { from: Vec<PathBuf>, to: Dest, delete: bool, replace: bool },
    /// Copies or moves entries of an archive inside it or to another one.
    Shift { archive: PathBuf, keys: Vec<String>, to: Dest, delete: bool },
}

/// Does a typed target lie inside an archive? The name of an existing file alone means the file.
pub fn archive_target(dir: &Path, to: &str) -> Option<Dest> {
    let to = to.trim();
    let slash = to.ends_with('/') || (cfg!(windows) && to.ends_with('\\'));
    let path = resolve(dir, to);
    if crate::remote::is(&path) {
        return None;
    }
    let archive = path.ancestors().find(|a| exists(a))?;
    if !archive.is_file() || (archive == path && !slash) {
        return None;
    }
    let inner: Vec<_> = path.strip_prefix(archive).ok()?.iter().map(|c| c.to_string_lossy()).collect();
    Some(Dest { archive: archive.into(), inner: inner.join("/"), slash })
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.into() } else { format!("{dir}/{name}") }
}

fn last(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// The key itself, then the directories above it.
fn ancestors(key: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(key), |k| k.rfind('/').map(|i| &k[..i]))
}

/// Names that are the same file after unpacking on this system.
fn fold(key: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) { key.to_lowercase() } else { key.into() }
}

/// What an archive holds, by folded name.
struct Names {
    list: Listing,
    files: HashMap<String, usize>,
    dirs: HashSet<String>,
}

impl Names {
    fn new(list: Listing) -> Names {
        let (mut files, mut dirs) = (HashMap::new(), HashSet::new());
        for (i, e) in list.items.iter().enumerate() {
            let k = fold(&e.name);
            dirs.extend(ancestors(&k).skip(1).map(String::from));
            if e.dir {
                dirs.insert(k);
            } else {
                files.insert(k, i);
            }
        }
        Names { list, files, dirs }
    }

    /// Target of one source called `name`.
    fn target(&self, to: &Dest, name: &str, many: bool) -> String {
        let mask = last(&to.inner);
        if mask.contains(['*', '?']) && !to.slash {
            let dir = to.inner.rfind('/').map_or("", |i| &to.inner[..i]);
            return join(dir, &mask_name(mask, name));
        }
        if many || to.slash || to.inner.is_empty() || self.dirs.contains(&fold(&to.inner)) {
            join(&to.inner, name)
        } else {
            to.inner.clone()
        }
    }
}

/// What has to happen to the entries of an archive.
#[derive(Default)]
struct Edits {
    /// Everything with or below these names goes away.
    drop: HashSet<String>,
    rename: HashMap<String, String>,
    add: Vec<Node>,
}

enum Fate {
    Keep,
    Drop,
    Rename(String),
}

impl Edits {
    fn fate(&self, name: &str) -> Fate {
        // Names that point outside are not shown, so nobody has asked to change them.
        let Some(key) = key_of(name) else { return Fate::Keep };
        for a in ancestors(&key) {
            if self.drop.contains(a) {
                return Fate::Drop;
            }
            if let Some(to) = self.rename.get(a) {
                return Fate::Rename(format!("{to}{}", &key[a.len()..]));
            }
        }
        Fate::Keep
    }
}

/// One step of copying a tar.
enum TarStep {
    /// Bytes of the old file, with all headers.
    Copy(u64, u64),
    Write { header: Box<tar::Header>, name: String, link: Option<String>, data: u64, size: u64 },
}

type Batch = (Vec<ArchiveEntry>, Vec<Vec<u8>>);

impl Worker {
    pub(super) fn change(&mut self, c: Change) -> Res {
        match c {
            Change::Mkdir(archive, key) => self.mkdir_inside(&archive, key),
            Change::Remove(archive, keys) => {
                let Some(names) = self.names(&archive)? else { return Ok(false) };
                let mut go = vec![];
                for k in keys {
                    let below = format!("{k}/");
                    if names.list.items.iter().any(|e| e.name.starts_with(&below)) && !self.may_delete(&archive.join(&k))? {
                        continue;
                    }
                    go.push(k);
                }
                self.drop_entries(&archive, go)
            }
            Change::Add { from, to, delete, replace } => self.add(from, &to, delete, replace),
            Change::Shift { archive, keys, to, delete } => {
                if delete && same_file::is_same_file(&archive, &to.archive).unwrap_or(false) {
                    return self.rename_inside(&archive, keys, &to);
                }
                let Some(tmp) = self.retry(&archive, |_| TempDir::new())? else { return Ok(false) };
                let picks: Vec<_> = keys.iter().map(|k| (k.clone(), tmp.path().join(last(k)))).collect();
                let from = picks.iter().map(|p| p.1.clone()).collect();
                let all = self.unpack_some(&archive, picks)? && self.add(from, &to, false, false)?;
                if all && delete { self.drop_entries(&archive, keys) } else { Ok(all) }
            }
        }
    }

    fn may_delete(&mut self, p: &Path) -> Result<bool, Stop> {
        if let Some(x) = self.deldir {
            return Ok(x);
        }
        let a = self.question(Ask::DelDir(p.into()))?;
        if a == Answer::All {
            self.deldir = Some(true);
        }
        Ok(matches!(a, Answer::All | Answer::Yes))
    }

    pub(super) fn drop_entries(&mut self, archive: &Path, keys: Vec<String>) -> Res {
        if keys.is_empty() {
            return Ok(true);
        }
        self.rewrite(archive, Edits { drop: keys.into_iter().collect(), ..Edits::default() })
    }

    fn names(&mut self, archive: &Path) -> Result<Option<Names>, Stop> {
        let e = loop {
            match list(archive, &self.cancel) {
                Ok(l) if l.damage.is_none() => return Ok(Some(Names::new(l))),
                Ok(l) => break l.damage.unwrap_or_default(),
                Err(Fail::Password { wrong }) => {
                    if self.password(archive, wrong)?.is_none() {
                        return Ok(None);
                    }
                }
                Err(e) => break e.to_string(),
            }
        };
        self.broken(archive, format!("The archive cannot be changed: {e}"))?;
        Ok(None)
    }

    /// A name typed by the user must come out of the archive as the same name.
    fn valid(&mut self, archive: &Path, key: &str) -> Res {
        if key_of(key).as_deref() == Some(key) {
            return Ok(true);
        }
        self.broken(&archive.join(key), "This name cannot be used")?;
        Ok(false)
    }

    fn mkdir_inside(&mut self, archive: &Path, key: String) -> Res {
        let Some(names) = self.names(archive)? else { return Ok(false) };
        if !self.valid(archive, &key)? {
            return Ok(false);
        }
        let k = fold(&key);
        if names.dirs.contains(&k) || ancestors(&k).any(|a| names.files.contains_key(a)) {
            self.broken(&archive.join(&key), "A file or directory with this name already exists")?;
            return Ok(false);
        }
        let made = self.retry(archive, |_| {
            let d = TempDir::new()?;
            #[cfg(unix)]
            std::fs::set_permissions(d.path(), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
            let meta = std::fs::metadata(d.path())?;
            Ok(Node { path: archive.join(&key), name: key.clone(), meta })
        })?;
        let Some(node) = made else { return Ok(false) };
        self.rewrite(archive, Edits { add: vec![node], ..Edits::default() })
    }

    fn rename_inside(&mut self, archive: &Path, keys: Vec<String>, to: &Dest) -> Res {
        let Some(names) = self.names(archive)? else { return Ok(false) };
        let mut edits = Edits::default();
        let mut taken = HashSet::new();
        let mut all = true;
        for key in &keys {
            let new = names.target(to, last(key), keys.len() > 1);
            let (shown, dst) = (archive.join(key), archive.join(&new));
            if !self.valid(archive, &new)? {
                return Ok(false);
            }
            let (old, k) = (fold(key), fold(&new));
            let why = if new == *key {
                Some("A file cannot be moved onto itself")
            } else if k.starts_with(&format!("{old}/")) {
                Some("A directory cannot be moved into itself")
            } else if !taken.insert(k.clone()) {
                Some("Several files would get the same name")
            } else if k != old && names.dirs.contains(&k) {
                Some("A directory with this name already exists")
            } else if ancestors(&k).skip(1).any(|a| names.files.contains_key(a)) {
                Some("A file is in the way of the target directory")
            } else {
                None
            };
            if let Some(why) = why {
                self.broken(&shown, why)?;
                all = false;
                continue;
            }
            if let Some(&i) = names.files.get(&k).filter(|_| k != old) {
                let there = &names.list.items[i];
                let new = names.files.get(&old).map(|i| &names.list.items[*i]);
                let info = new.map_or((0, None), |e| (e.size, e.time));
                if !self.replace(&shown, &dst, info, (there.size, there.time))? {
                    all = false;
                    continue;
                }
                edits.drop.insert(there.name.clone());
            }
            edits.rename.insert(key.clone(), new);
        }
        if edits.rename.is_empty() {
            return Ok(false);
        }
        Ok(self.rewrite(archive, edits)? && all)
    }

    fn add(&mut self, from: Vec<PathBuf>, to: &Dest, delete: bool, replace: bool) -> Res {
        let archive = &to.archive;
        let Some(names) = self.names(archive)? else { return Ok(false) };
        let (mut nodes, mut all) = (vec![], true);
        let mut taken = HashSet::new();
        for s in &from {
            let name = s.file_name().unwrap_or_default().to_string_lossy();
            let key = names.target(to, &name, from.len() > 1);
            if same_file::is_same_file(s, archive).unwrap_or(false) {
                self.broken(s, "An archive cannot be copied into itself")?;
                all = false;
            } else if !self.valid(archive, &key)? {
                all = false;
            } else if !taken.insert(fold(&key)) {
                self.broken(s, "Several files would get the same name")?;
                all = false;
            } else {
                all &= self.collect(s, key, &[archive], &mut nodes)?;
            }
        }
        let mut edits = Edits::default();
        let mut sources: Vec<(PathBuf, std::fs::Metadata)> = vec![];
        // A directory that is left out takes its contents with it.
        let mut out: Option<String> = None;
        for n in nodes {
            if out.as_ref().is_some_and(|o| n.name.starts_with(o.as_str())) {
                continue;
            }
            let k = fold(&n.name);
            let blocked = ancestors(&k).skip(1).any(|a| names.files.contains_key(a));
            let there = names.files.get(&k).map(|i| &names.list.items[*i]);
            if blocked || (n.meta.is_dir() && there.is_some()) {
                self.broken(&archive.join(&n.name), "A file with this name already exists in the archive")?;
                all = false;
                out = Some(format!("{}/", n.name));
                continue;
            }
            if names.dirs.contains(&k) {
                if n.meta.is_dir() {
                    sources.push((n.path, n.meta));
                } else {
                    self.broken(&archive.join(&n.name), "A directory with this name already exists in the archive")?;
                    all = false;
                }
                continue;
            }
            if let Some(e) = there {
                let new = (n.meta.len(), n.meta.modified().ok());
                if !replace && !self.replace(&n.path, &archive.join(&e.name), new, (e.size, e.time))? {
                    all = false;
                    continue;
                }
                edits.drop.insert(e.name.clone());
            }
            sources.push((n.path.clone(), n.meta.clone()));
            edits.add.push(n);
        }
        if !edits.add.is_empty() {
            all &= self.rewrite(archive, edits)?;
        }
        if !all || !delete {
            return Ok(all);
        }
        // Only what is in the archive now may go: not a file that has changed since, nor a new one.
        for (path, old) in sources.iter().rev() {
            let now = std::fs::symlink_metadata(path);
            let same = now.is_ok_and(|m| m.is_dir() || (m.len() == old.len() && m.modified().ok() == old.modified().ok()));
            if !same {
                self.broken(path, "The file has changed meanwhile; it is not deleted")?;
                all = false;
            } else if old.is_dir() {
                all &= self.retry(path, |_| std::fs::remove_dir(path))?.is_some();
            } else if old.permissions().readonly() && !old.is_symlink() && !self.may_touch_readonly(path)? {
                all = false;
            } else {
                all &= self.remove_file(path)?.is_some();
            }
        }
        Ok(all)
    }

    /// Writes the changed archive to a new file, then replaces the old one.
    fn rewrite(&mut self, archive: &Path, edits: Edits) -> Res {
        // Replacing a link would leave its target as it was.
        let Some(real) = self.retry(archive, |_| archive.canonicalize())? else { return Ok(false) };
        let Some(old) = self.retry(&real, |_| std::fs::metadata(&real))? else { return Ok(false) };
        if old.permissions().readonly() && !self.may_touch_readonly(&real)? {
            return Ok(false);
        }
        {
            let mut g = self.progress.lock().unwrap();
            g.total += old.len();
            g.from = archive.to_string_lossy().into_owned();
            g.to = g.from.clone();
        }
        let tmp = platform::temp_beside(&real);
        let r = self.write_changed(&real, &tmp, &edits);
        let whole = match r {
            Ok(Ok(whole)) => whole,
            failed => {
                let _ = std::fs::remove_file(&tmp);
                if let Err(e) = failed? {
                    self.broken(archive, format!("The archive was not changed: {e}"))?;
                }
                return Ok(false);
            }
        };
        let _ = std::fs::set_permissions(&tmp, old.permissions());
        if cfg!(windows) {
            if let Ok(z) = std::fs::read(stream(&real)) {
                let _ = std::fs::write(stream(&tmp), z);
            }
        }
        let done = self.retry(archive, |_| {
            let now = std::fs::metadata(&real)?;
            if now.len() != old.len() || now.modified().ok() != old.modified().ok() {
                return Err(io::Error::other("Another program has changed the archive meanwhile"));
            }
            std::fs::rename(&tmp, &real)
        });
        if !matches!(done, Ok(Some(()))) {
            let _ = platform::make_writable(&tmp);
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(done?.is_some() && whole)
    }

    fn write_changed(&mut self, src: &Path, tmp: &Path, edits: &Edits) -> Result<io::Result<bool>, Stop> {
        let r = match Format::detect(src) {
            _ if Format::plugin(src).is_some() => Err(io::Error::other("Archives of a plugin can only be read")),
            Ok(Some(Format::Zip)) => self.change_zip(src, tmp, edits)?,
            Ok(Some(Format::SevenZ)) => self.change_7z(src, tmp, edits)?,
            Ok(Some(Format::Gz)) => Err(io::Error::other("A .gz file holds only one file")),
            Ok(Some(f)) => self.change_tar(src, tmp, edits, f == Format::TarGz)?,
            Ok(None) => Err(io::Error::other(UNKNOWN)),
            Err(e) => Err(e),
        };
        self.check()?;
        Ok(r)
    }

    fn metered(&self, p: &Path) -> io::Result<Metered<File>> {
        Ok(Metered { inner: File::open(p)?, count: self.counter_all(), cancel: self.cancel.clone() })
    }

    /// New files in an archive with encrypted ones are encrypted with the same password.
    fn unlock_zip(&mut self, src: &Path) -> Result<zip::result::ZipResult<bool>, Stop> {
        let mut z = match File::open(src).map_err(Into::into).and_then(|f| zip::ZipArchive::new(BufReader::new(f))) {
            Ok(z) => z,
            Err(e) => return Ok(Err(e)),
        };
        let Some(i) = (0..z.len()).find(|i| z.by_index_raw(*i).is_ok_and(|e| e.encrypted())) else { return Ok(Ok(true)) };
        let mut key = secret::get(src);
        loop {
            let good = key.as_ref().is_some_and(|k| z.by_index_decrypt(i, k.as_bytes()).is_ok());
            if good {
                self.key = key.map(Key::new);
                return Ok(Ok(true));
            }
            key = self.password(src, key.is_some())?;
            if key.is_none() {
                return Ok(Ok(false));
            }
        }
    }

    fn change_zip(&mut self, src: &Path, tmp: &Path, edits: &Edits) -> Result<io::Result<bool>, Stop> {
        let mut whole = true;
        // The new files are compressed to an archive of their own first.
        let Some(dir) = self.retry(src, |_| TempDir::new_beside(tmp))? else { return Ok(Ok(false)) };
        let part = dir.path().join("new.zip");
        if !edits.add.is_empty() {
            match self.unlock_zip(src)? {
                Ok(true) => {}
                Ok(false) => return Ok(Err(io::Error::other(NO_PASSWORD))),
                Err(e) => return Ok(Err(io::Error::other(e))),
            }
            let f = match File::options().read(true).write(true).create_new(true).open(&part) {
                Ok(f) => f,
                Err(e) => return Ok(Err(e)),
            };
            match self.write_zip(&edits.add, f)? {
                Ok(w) => whole = w,
                e => return Ok(e),
            }
        }
        let copy = || -> zip::result::ZipResult<()> {
            let mut z = zip::ZipArchive::new(BufReader::new(self.metered(src)?))?;
            if z.offset() > 0 {
                return Err(io::Error::other("This is a self-extracting archive").into());
            }
            let mut out = zip::ZipWriter::new(BufWriter::with_capacity(1 << 20, File::create_new(tmp)?));
            out.set_raw_comment(z.comment().into())?;
            for i in 0..z.len() {
                let e = z.by_index_raw(i)?;
                let name = zip_name(e.name_raw());
                match edits.fate(&name) {
                    Fate::Keep => out.raw_copy_file(e)?,
                    Fate::Drop => {}
                    Fate::Rename(n) if e.is_dir() => out.raw_copy_file_rename(e, format!("{n}/"))?,
                    Fate::Rename(n) => out.raw_copy_file_rename(e, n)?,
                }
            }
            if !edits.add.is_empty() {
                let mut z = zip::ZipArchive::new(BufReader::new(File::open(&part)?))?;
                for i in 0..z.len() {
                    out.raw_copy_file(z.by_index_raw(i)?)?;
                }
            }
            Ok(Box::new(out.finish()?).done()?)
        };
        Ok(copy().map(|()| whole).map_err(io::Error::other))
    }

    fn change_tar(&mut self, src: &Path, tmp: &Path, edits: &Edits, gz: bool) -> Result<io::Result<bool>, Stop> {
        let open = |w: &Worker, count: bool| -> io::Result<Box<dyn Read>> {
            let mut m = w.metered(src)?;
            if !count {
                m.count = Arc::new(|_| ());
            }
            let r = BufReader::with_capacity(1 << 20, m);
            Ok(if gz { Box::new(flate2::bufread::MultiGzDecoder::new(r)) } else { Box::new(r) })
        };
        // The first pass finds the borders of the entries, the second one copies.
        let start = |w: &Worker| -> io::Result<_> {
            let steps = tar_steps(open(w, false)?, edits)?;
            let f = BufWriter::with_capacity(1 << 20, File::create_new(tmp)?);
            let out: Box<dyn Done> = if gz { Box::new(GzOut::new(f)?) } else { Box::new(f) };
            let mut t = tar::Builder::new(out);
            copy_tar(open(w, true)?, steps, &mut t)?;
            Ok(t)
        };
        let mut t = match start(self) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match self.add_to_tar(&edits.add, &mut t)? {
            Ok(whole) => Ok(t.into_inner().and_then(|o| o.done()).map(|()| whole)),
            e => Ok(e),
        }
    }

    fn change_7z(&mut self, src: &Path, tmp: &Path, edits: &Edits) -> Result<io::Result<bool>, Stop> {
        let mut seven = match self.open_seven(src)? {
            Ok(s) => s,
            Err(Fail::Password { .. }) => return Ok(Err(io::Error::other(NO_PASSWORD))),
            Err(e) => return Ok(Err(io::Error::other(e.to_string()))),
        };
        if let Some(b) = seven.archive.blocks.iter().position(is_locked) {
            if !self.unlock_7z(src, &mut seven, b)? {
                return Ok(Err(io::Error::other(NO_PASSWORD)));
            }
        }
        let locked = seven.hidden || seven.archive.blocks.iter().any(is_locked);
        self.key = secret::get(src).filter(|_| locked).map(Key::new);
        let key = self.key.clone();
        let Seven { archive: a, pass, hidden } = seven;
        let copy = || -> Result<sevenz_rust2::ArchiveWriter<File>, Error> {
            let mut src = BufReader::with_capacity(1 << 20, self.metered(src)?);
            let mut out = sevenz_rust2::ArchiveWriter::new(File::create_new(tmp)?)?;
            out.set_encrypt_header(hidden);
            let methods = Arc::new(seven_methods(&key, Lzma2Options::from_level(6)));
            let renamed = |e: &ArchiveEntry| match edits.fate(e.name()) {
                Fate::Rename(n) => ArchiveEntry { name: n, ..e.clone() },
                _ => e.clone(),
            };
            let kept = |e: &ArchiveEntry| !matches!(edits.fate(e.name()), Fate::Drop);
            let pool: Pool<Batch, Result<PreparedBlock, Error>> = Pool::new(cores().min(16), move |(entries, data): Batch| {
                let readers = data.into_iter().map(|d| SourceReader::new(io::Cursor::new(d))).collect();
                sevenz_rust2::prepare_block(methods.clone(), entries, readers)
            });
            let mut packer = Packer { pool, batch: Batch::default(), size: 0 };
            for i in 0..a.blocks.len() {
                let mine = a.files.iter().zip(&a.stream_map.file_block_index);
                let mine: Vec<bool> = mine.filter(|(e, b)| e.has_stream && **b == Some(i)).map(|(e, _)| kept(e)).collect();
                if mine.iter().all(|k| *k) {
                    out.push_raw_block(&a, i, &mut src, |e| renamed(e).name)?;
                    continue;
                }
                if !mine.contains(&true) {
                    continue;
                }
                // Files packed together with a deleted one have to be compressed again.
                BlockDecoder::new(cores() as u32, i, &a, &pass, &mut src).for_each_entries(&mut |e, rd| {
                    if !e.has_stream || !kept(e) {
                        return Ok(true);
                    }
                    if e.size > BLOCK {
                        let mt = Lzma2Options::from_level_mt(6, cores().min(16) as u32, BLOCK);
                        out.set_content_methods(seven_methods(&key, mt));
                        out.push_archive_entry(renamed(e), Some(rd))?;
                        return Ok(true);
                    }
                    if packer.size + e.size > BLOCK {
                        packer.send(&mut out)?;
                    }
                    let mut data = Vec::with_capacity(e.size as usize);
                    rd.read_to_end(&mut data)?;
                    packer.size += e.size;
                    packer.batch.0.push(renamed(e));
                    packer.batch.1.push(data);
                    Ok(true)
                })?;
            }
            packer.send(&mut out)?;
            while packer.take(&mut out)? {}
            for e in a.files.iter().filter(|e| !e.has_stream && kept(e)) {
                out.push_archive_entry(renamed(e), None::<io::Empty>)?;
            }
            out.set_content_methods(seven_methods(&key, Lzma2Options::from_level(6)));
            Ok(out)
        };
        let mut out = match copy() {
            Ok(o) => o,
            Err(e) => return Ok(Err(io::Error::other(e))),
        };
        match self.add_to_7z(&edits.add, &mut out)? {
            Ok(whole) => Ok(out.finish().and_then(|f| f.sync_all()).map(|()| whole)),
            e => Ok(e),
        }
    }
}

struct Packer {
    pool: Pool<Batch, Result<PreparedBlock, Error>>,
    batch: Batch,
    size: u64,
}

impl Packer {
    fn send(&mut self, out: &mut sevenz_rust2::ArchiveWriter<File>) -> Result<(), Error> {
        self.size = 0;
        if self.batch.0.is_empty() {
            return Ok(());
        }
        while !self.pool.hungry() {
            self.take(out)?;
        }
        self.pool.push(std::mem::take(&mut self.batch));
        Ok(())
    }
    fn take(&mut self, out: &mut sevenz_rust2::ArchiveWriter<File>) -> Result<bool, Error> {
        let Some(b) = self.pool.pop() else { return Ok(false) };
        out.push_prepared_block(b?)?;
        Ok(true)
    }
}

fn tar_steps(rd: Box<dyn Read>, edits: &Edits) -> io::Result<Vec<TarStep>> {
    let mut steps = vec![];
    let mut a = tar::Archive::new(rd);
    let mut end = 0;
    for e in a.entries()? {
        let e = e?;
        let kind = e.header().entry_type();
        if kind == tar::EntryType::GNUSparse {
            return Err(io::Error::other("It holds sparse files, which cannot be copied"));
        }
        let start = end;
        let (data, size) = (e.raw_file_position(), e.size());
        end = data + size.div_ceil(512) * 512;
        // A header for all entries has no name of its own.
        let mut fate = if kind == tar::EntryType::XGlobalHeader { Fate::Keep } else { edits.fate(&tar_text(&e.path_bytes())) };
        let mut link = e.link_name_bytes().map(|l| tar_text(&l));
        if let (tar::EntryType::Link, Some(l)) = (kind, &link) {
            match (edits.fate(l), &fate) {
                (_, Fate::Drop) | (Fate::Keep, _) => {}
                (Fate::Drop, _) => {
                    let me = tar_text(&e.path_bytes());
                    return Err(io::Error::other(format!("{l} is needed by {me}, which is another name of it")));
                }
                (Fate::Rename(n), f) => {
                    if let Fate::Keep = f {
                        fate = Fate::Rename(tar_text(&e.path_bytes()));
                    }
                    link = Some(n);
                }
            }
        }
        match fate {
            Fate::Keep => match steps.last_mut() {
                // Neighbours are copied together.
                Some(TarStep::Copy(_, to)) if *to == start => *to = end,
                _ => steps.push(TarStep::Copy(start, end)),
            },
            Fate::Drop => {}
            Fate::Rename(n) => {
                let name = if kind == tar::EntryType::Directory { format!("{n}/") } else { n };
                steps.push(TarStep::Write { header: Box::new(e.header().clone()), name, link, data, size });
            }
        }
    }
    Ok(steps)
}

/// Reads `n` bytes to `out`; fewer are an error.
fn pass(rd: &mut dyn Read, n: u64, out: &mut dyn io::Write) -> io::Result<()> {
    if io::copy(&mut rd.take(n), out)? == n { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}

fn copy_tar(mut rd: Box<dyn Read>, steps: Vec<TarStep>, t: &mut tar::Builder<Box<dyn Done>>) -> io::Result<()> {
    let mut pos = 0;
    for s in steps {
        match s {
            TarStep::Copy(from, to) => {
                pass(&mut rd, from - pos, &mut io::sink())?;
                pass(&mut rd, to - from, t.get_mut())?;
                pos = to;
            }
            TarStep::Write { mut header, name, link, data, size } => {
                pass(&mut rd, data - pos, &mut io::sink())?;
                header.set_size(size);
                match link {
                    Some(l) if size == 0 => t.append_link(&mut header, name, l)?,
                    _ => t.append_data(&mut header, name, (&mut rd).take(size))?,
                }
                pos = data + size;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{finish, leftovers, run};
    use super::super::{Job, Kind};
    use super::*;
    use std::fs;

    fn change(c: Change, answers: &[Answer]) -> usize {
        finish(Job::change(c, false), answers).len()
    }
    fn to(archive: &Path, inner: &str) -> Dest {
        Dest { archive: archive.into(), inner: inner.into(), slash: false }
    }
    fn names(a: &Path) -> Vec<String> {
        let l = list(a, &Default::default()).unwrap();
        let mut v: Vec<_> = l.items.into_iter().map(|e| e.name).collect();
        v.sort();
        v
    }
    /// An archive `d/x.<ext>` of `a/`: big and small files, one of them with a long name.
    fn archive(d: &Path, ext: &str) -> (PathBuf, String) {
        let a = d.join("a");
        let long = "nagyon hosszú név ".repeat(8) + ".txt";
        fs::create_dir_all(a.join("al")).unwrap();
        for (n, k) in [("egy", 10), ("kettő", 100_000), ("al/három", 3_000_000), (long.as_str(), 5), ("üres", 0)] {
            fs::write(a.join(n), n.repeat(k)).unwrap();
        }
        let z = d.join(format!("x.{ext}"));
        assert!(run(Kind::Pack, vec![(a, z.clone())], &[]).is_empty());
        (z, long)
    }

    #[test]
    fn every_change_in_every_format() {
        for ext in ["zip", "7z", "tar", "tar.gz"] {
            let d = tempfile::tempdir().unwrap();
            let (z, long) = archive(d.path(), ext);
            assert_eq!(change(Change::Remove(z.clone(), vec!["a/egy".into()]), &[]), 0, "{ext}");
            let shift = |k: &str, t: &str, delete| Change::Shift { archive: z.clone(), keys: vec![k.into()], to: to(&z, t), delete };
            assert_eq!(change(shift("a/al", "a/új/mély", true), &[]), 0, "{ext}");
            assert_eq!(change(shift(&format!("a/{long}"), "a/rövid", true), &[]), 0, "{ext}");
            assert_eq!(change(shift("a/kettő", "a/másolat", false), &[]), 0, "{ext}");
            // Overwrites after a question; a directory cannot go into itself.
            assert_eq!(change(shift("a/rövid", "a/másolat", true), &[Answer::Yes]), 1, "{ext}");
            assert_eq!(change(shift("a", "a/új", true), &[Answer::Skip]), 1, "{ext}");
            let want = ["a", "a/kettő", "a/másolat", "a/új/mély", "a/új/mély/három", "a/üres"];
            assert_eq!(names(&z), want, "{ext}");
            let o = d.path().join("o");
            assert!(run(Kind::Unpack, vec![(z.clone(), o.clone())], &[]).is_empty(), "{ext}");
            assert_eq!(fs::read_to_string(o.join("a/másolat")).unwrap(), long.repeat(5), "{ext}");
            assert_eq!(fs::read_to_string(o.join("a/kettő")).unwrap(), "kettő".repeat(100_000), "{ext}");
            assert_eq!(fs::read_to_string(o.join("a/új/mély/három")).unwrap(), "al/három".repeat(3_000_000), "{ext}");
            let old = fs::metadata(d.path().join("a/üres")).unwrap().modified().unwrap();
            let new = fs::metadata(o.join("a/üres")).unwrap().modified().unwrap();
            let gap = old.max(new).duration_since(old.min(new)).unwrap();
            assert!(gap.as_secs() <= 2, "{ext}");
            assert_eq!(leftovers(d.path()), 0);
        }
    }

    #[test]
    fn failed_changes_leave_the_archive_alone() {
        for ext in ["zip", "7z", "tar", "tar.gz"] {
            let d = tempfile::tempdir().unwrap();
            let (z, _) = archive(d.path(), ext);
            let before = fs::read(&z).unwrap();
            // Stopped at once.
            let j = Job::change(Change::Remove(z.clone(), vec!["a/egy".into()]), false);
            j.stop();
            finish(j, &[]);
            // Damaged in the middle: a tar.gz cannot be read through, the others copy or refuse.
            assert_eq!(fs::read(&z).unwrap(), before, "{ext}");
            fs::write(&z, &before[..before.len() / 2]).unwrap();
            assert!(change(Change::Remove(z.clone(), vec!["a/egy".into()]), &[Answer::Skip; 4]) > 0, "{ext}");
            assert_eq!(fs::read(&z).unwrap(), &before[..before.len() / 2], "{ext}");
            assert_eq!(leftovers(d.path()), 0);
        }
    }

    #[test]
    fn moving_in_deletes_only_what_arrived() {
        let d = tempfile::tempdir().unwrap();
        let (z, _) = archive(d.path(), "zip");
        let b = d.path().join("b");
        fs::create_dir_all(b.join("al")).unwrap();
        fs::write(b.join("egy"), "új").unwrap();
        fs::write(b.join("al/négy"), "4").unwrap();
        fs::rename(&b, d.path().join("in")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::rename(d.path().join("in"), b.join("a")).unwrap();
        // "a/egy" exists and is skipped, so nothing is deleted.
        let add = || Change::Add { from: vec![b.join("a")], to: to(&z, ""), delete: true, replace: false };
        assert_eq!(change(add(), &[Answer::Skip]), 1);
        assert!(names(&z).contains(&"a/al/négy".to_string()) && b.join("a/al/négy").exists());
        assert_eq!(change(add(), &[Answer::All]), 1);
        assert!(!b.join("a").exists());
        assert_eq!(names(&z).iter().filter(|n| *n == "a/egy").count(), 1);
        // The archive itself, and a target below a file.
        let c = Change::Add { from: vec![z.clone()], to: to(&z, ""), delete: true, replace: false };
        assert_eq!(change(c, &[Answer::Skip]), 1);
        assert!(z.exists());
        let c = Change::Add { from: vec![d.path().join("a/egy")], to: to(&z, "a/egy/x"), delete: false, replace: false };
        assert_eq!(change(c, &[Answer::Skip]), 1);
    }

    #[test]
    fn hard_links_in_tars() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("h.tar");
        let mut b = tar::Builder::new(File::create(&t).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_size(3);
        h.set_mode(0o640);
        b.append_data(&mut h, "egy", &b"abc"[..]).unwrap();
        h.set_size(0);
        h.set_entry_type(tar::EntryType::Link);
        b.append_link(&mut h, "két", "egy").unwrap();
        b.into_inner().unwrap();
        assert_eq!(change(Change::Remove(t.clone(), vec!["egy".into()]), &[Answer::Skip]), 1);
        let c = Change::Shift { archive: t.clone(), keys: vec!["egy".into()], to: to(&t, "uno"), delete: true };
        assert_eq!(change(c, &[]), 0);
        run(Kind::Unpack, vec![(t.clone(), d.path().join("o"))], &[]);
        assert_eq!(fs::read(d.path().join("o/két")).unwrap(), b"abc");
        assert_eq!(names(&t), ["két", "uno"]);
    }

    #[test]
    fn targets_in_archives() {
        let d = tempfile::tempdir().unwrap();
        let z = d.path().join("x.zip");
        fs::write(&z, "").unwrap();
        let t = |s: &str| archive_target(d.path(), s).map(|t| (t.inner, t.slash));
        assert_eq!(t("x.zip"), None);
        assert_eq!(t("x.zip/"), Some(("".into(), true)));
        assert_eq!(t("x.zip/a/b"), Some(("a/b".into(), false)));
        assert_eq!(t("y/z"), None);
        assert_eq!(archive_target(&z.join("a"), "../c").unwrap().inner, "c");
        assert!(archive_target(&z.join("a"), "../../c").is_none());
    }
}
