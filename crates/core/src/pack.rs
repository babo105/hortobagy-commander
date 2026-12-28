//! Making archives (Alt-F5) on all processor cores. A part of the job worker.
//!
//! Files are cut into pieces that are read and compressed by worker threads. This thread asks the
//! questions and writes the pieces in their order, so the result does not depend on timing.
use super::archive::{Format, Metered};
use super::{exists, Res, Stop, Worker};
use crate::platform;
use crate::pool::{cores, Pool};
use crate::secret::Secret;
use crate::zipout::{Lock, ZipOut};
use flate2::{Compress, Compression, FlushCompress};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, PreparedBlock, SourceReader};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::SystemTime;

/// Every piece is compressed on its own, which costs some tenths of a percent in size.
const PIECE: u64 = 1 << 20;
/// Small files go together into blocks of at most this size in a 7z archive; larger ones have their own.
pub(super) const BLOCK: u64 = 16 << 20;

/// A password for new files. The key of a 7z archive is slow to make, so it is made only once.
#[derive(Clone)]
pub(super) struct Key {
    text: Secret,
    aes: AesEncoderOptions,
}

impl Key {
    pub fn new(text: Secret) -> Key {
        Key { aes: AesEncoderOptions::new(text.as_str().into()), text }
    }
}

/// Compression, and encryption if there is a key.
pub(super) fn seven_methods(key: &Option<Key>, lzma: Lzma2Options) -> Vec<EncoderConfiguration> {
    key.iter().map(|k| k.aes.clone().into()).chain([lzma.into()]).collect()
}

pub(super) struct Node {
    pub path: PathBuf,
    /// Name in the archive, with `/` between the parts.
    pub name: String,
    pub meta: std::fs::Metadata,
}

impl Node {
    fn mode(&self) -> u32 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            self.meta.permissions().mode() & 0o777
        }
        #[cfg(not(unix))]
        if self.meta.is_dir() { 0o755 } else { 0o644 }
    }
}

/// Compresses one piece of a longer deflate stream. All pieces but the last end on a byte border.
pub(crate) fn deflate(data: &[u8], last: bool) -> io::Result<Vec<u8>> {
    let mut c = Compress::new(Compression::default(), false);
    let mut out = Vec::with_capacity(data.len() / 2 + 1024);
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let status = c.compress_vec(&data[c.total_in() as usize..], &mut out, flush).map_err(io::Error::other)?;
        // Free room that was left over means that nothing waits inside the compressor.
        let done = if last { status == flate2::Status::StreamEnd } else { out.len() < out.capacity() };
        if done && c.total_in() == data.len() as u64 {
            return Ok(out);
        }
        out.reserve(data.len() / 4 + 1024);
    }
}

/// A task for the threads that read files.
#[derive(Clone)]
struct Part {
    node: usize,
    path: Arc<Path>,
    from: u64,
    /// Zero for everything that is not a file with content.
    len: u64,
    last: bool,
    deflate: bool,
    key: Option<Secret>,
}

struct Piece {
    /// Bytes read. Less than asked for if the file became shorter.
    len: u64,
    crc: u32,
    data: Vec<u8>,
    deflated: bool,
    /// Only in the first piece. Making it is slow, which is why it is made here.
    lock: Option<Lock>,
}

impl Part {
    fn read(&self) -> io::Result<Piece> {
        let mut raw = Vec::with_capacity(self.len as usize);
        if self.len > 0 || self.last && self.from == 0 {
            let mut f = File::open(&self.path)?;
            if self.from > 0 {
                f.seek(SeekFrom::Start(self.from))?;
            }
            f.take(self.len).read_to_end(&mut raw)?;
        }
        let (len, crc) = (raw.len() as u64, crc32fast::hash(&raw));
        let lock = self.key.as_ref().filter(|_| self.from == 0).map(|k| Lock::new(k.as_bytes())).transpose()?;
        if self.deflate && len > 0 || self.from > 0 && self.deflate {
            let data = deflate(&raw, self.last)?;
            // A small file that does not get smaller is stored as it is.
            if data.len() < raw.len() || !self.last || self.from > 0 {
                return Ok(Piece { len, crc, data, deflated: true, lock });
            }
        }
        Ok(Piece { len, crc, data: raw, deflated: false, lock })
    }
}

/// The pieces of all files in order, read ahead by several threads.
struct Feed {
    pool: Pool<Part, io::Result<Piece>>,
    todo: Box<dyn Iterator<Item = Part>>,
    sent: VecDeque<Part>,
}

impl Feed {
    fn new(nodes: &[Node], deflate: bool, key: Option<Secret>) -> Feed {
        let files: Vec<(Arc<Path>, u64, usize)> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.meta.is_file())
            .map(|(i, n)| (n.path.as_path().into(), n.meta.len(), i))
            .collect();
        let todo = files.into_iter().flat_map(move |(path, size, node)| {
            let key = key.clone();
            (0..size.div_ceil(PIECE).max(1)).map(move |i| {
                let from = i * PIECE;
                let len = (size - from).min(PIECE);
                Part { node, path: path.clone(), from, len, last: from + len == size, deflate, key: key.clone() }
            })
        });
        // Opening many small files is mostly waiting, so a few more threads than cores help there.
        let threads = cores().max(4);
        Feed { pool: Pool::new(threads, |p: Part| p.read()), todo: Box::new(todo), sent: VecDeque::new() }
    }

    fn next(&mut self) -> Option<(Part, io::Result<Piece>)> {
        while self.pool.hungry() {
            let Some(p) = self.todo.next() else { break };
            self.sent.push_back(p.clone());
            self.pool.push(p);
        }
        Some((self.sent.pop_front()?, self.pool.pop()?))
    }
}

/// The content of one file for a tar, which needs exactly the size that is in the header.
struct TarFile<'a> {
    w: &'a mut Worker,
    feed: &'a mut Feed,
    part: Part,
    piece: Piece,
    pos: usize,
    short: bool,
}

impl Read for TarFile<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.part.len as usize {
            if self.part.last {
                return Ok(0);
            }
            match self.w.piece(self.feed) {
                Ok(Some((part, Some(piece)))) => (self.part, self.piece, self.pos) = (part, piece, 0),
                _ => return Err(io::Error::other("The file could not be read to its end")),
            }
        }
        let n = b.len().min(self.part.len as usize - self.pos);
        let have = self.piece.data.get(self.pos..).unwrap_or_default();
        let k = n.min(have.len());
        b[..k].copy_from_slice(&have[..k]);
        b[k..n].fill(0);
        self.short |= k < n;
        self.pos += n;
        Ok(n)
    }
}

/// Completes a stream and reports a late write error, which dropping it would hide.
pub(super) trait Done: Write {
    fn done(self: Box<Self>) -> io::Result<()>;
}

impl Done for BufWriter<File> {
    fn done(self: Box<Self>) -> io::Result<()> {
        self.into_inner().map_err(|e| e.into_error())?.sync_all()
    }
}

/// Compresses a stream to gzip on several threads.
pub(super) struct GzOut {
    out: Box<BufWriter<File>>,
    buf: Vec<u8>,
    pool: Pool<(Vec<u8>, bool), io::Result<Vec<u8>>>,
    crc: crc32fast::Hasher,
    len: u64,
}

impl GzOut {
    pub fn new(mut out: BufWriter<File>) -> io::Result<GzOut> {
        out.write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255])?;
        let pool = Pool::new(cores(), |(data, last): (Vec<u8>, bool)| deflate(&data, last));
        Ok(GzOut { out: Box::new(out), buf: vec![], pool, crc: crc32fast::Hasher::new(), len: 0 })
    }
    fn send(&mut self, last: bool) -> io::Result<()> {
        while !self.pool.hungry() {
            self.take()?;
        }
        self.pool.push((std::mem::take(&mut self.buf), last));
        Ok(())
    }
    fn take(&mut self) -> io::Result<bool> {
        let Some(d) = self.pool.pop() else { return Ok(false) };
        self.out.write_all(&d?).map(|()| true)
    }
}

impl Write for GzOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = b.len().min(PIECE as usize - self.buf.len());
        self.buf.extend_from_slice(&b[..n]);
        self.crc.update(&b[..n]);
        self.len += n as u64;
        if self.buf.len() == PIECE as usize {
            self.send(false)?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Done for GzOut {
    fn done(mut self: Box<Self>) -> io::Result<()> {
        self.send(true)?;
        while self.take()? {}
        self.out.write_all(&self.crc.finalize().to_le_bytes())?;
        self.out.write_all(&(self.len as u32).to_le_bytes())?;
        self.out.done()
    }
}

fn tar_header(n: &Node, kind: tar::EntryType, size: u64) -> tar::Header {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(kind);
    h.set_size(size);
    h.set_mode(n.mode());
    let t = n.meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
    h.set_mtime(t.map_or(0, |t| t.as_secs()));
    h
}

fn seven_entry(n: &Node) -> ArchiveEntry {
    let mut e = if n.meta.is_dir() { ArchiveEntry::new_directory(&n.name) } else { ArchiveEntry::new_file(&n.name) };
    if let Some(t) = n.meta.modified().ok().and_then(|t| sevenz_rust2::NtTime::try_from(t).ok()) {
        e.last_modified_date = t;
        e.has_last_modified_date = true;
    }
    #[cfg(unix)]
    {
        // The mode goes to the high half, marked by 0x8000, as 7-Zip does.
        let kind = if n.meta.is_dir() { 0o040000 } else { 0o100000 };
        e.has_windows_attributes = true;
        e.windows_attributes = if n.meta.is_dir() { 0x10 } else { 0x20 } | 0x8000 | (kind | n.mode()) << 16;
    }
    e
}

/// Small files compressed together, and the numbers of those that could not be read.
type SevenDone = (Result<Option<PreparedBlock>, sevenz_rust2::Error>, Vec<usize>, Vec<usize>);
type Small = Vec<(usize, Arc<Path>, u64, ArchiveEntry)>;

enum Step {
    /// Files compressed together by the pool.
    Small(Small),
    /// Directories, empty and large files: written by this thread.
    Alone(usize),
}

impl Worker {
    pub(super) fn collect(&mut self, path: &Path, name: String, skip: &[&Path], out: &mut Vec<Node>) -> Res {
        self.check()?;
        if skip.contains(&path) {
            return Ok(true);
        }
        let Some(meta) = self.retry(path, |_| std::fs::symlink_metadata(path))? else { return Ok(false) };
        let dir = meta.is_dir();
        if !dir {
            let mut g = self.progress.lock().unwrap();
            g.files_total += 1;
            g.total += if meta.is_file() { meta.len() } else { 0 };
        }
        out.push(Node { path: path.into(), name: name.clone(), meta });
        let mut all = true;
        if dir {
            let list = self.retry(path, |_| {
                std::fs::read_dir(path)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()
            })?;
            let Some(mut list) = list else { return Ok(false) };
            list.sort();
            for n in list {
                all &= self.collect(&path.join(&n), format!("{name}/{}", n.to_string_lossy()), skip, out)?;
            }
        }
        Ok(all)
    }

    /// Packs all sources into one new archive.
    pub(super) fn pack(&mut self, sources: &[PathBuf], dst: &Path) -> Res {
        let Some(format) = dst.file_name().and_then(|n| Format::of_name(&n.to_string_lossy())) else {
            return self.refuse(dst, "Unknown archive type");
        };
        if self.key.is_some() && !matches!(format, Format::Zip | Format::SevenZ) {
            self.broken(dst, "Only zip and 7z archives can have a password")?;
            return Ok(false);
        }
        if let Some(parent) = dst.parent() {
            if !parent.exists() && self.retry(parent, |_| std::fs::create_dir_all(parent))?.is_none() {
                return Ok(false);
            }
        }
        if sources.iter().any(|s| s == dst) {
            return self.refuse(dst, "An archive cannot be compressed into itself");
        }
        if exists(dst) {
            let info = sources.first().map(PathBuf::as_path).unwrap_or(dst).to_path_buf();
            if !self.may_replace(&info, dst, 0, None)? {
                return Ok(false);
            }
        }
        let tmp = platform::temp_beside(dst);
        let mut nodes = vec![];
        let mut all = true;
        for s in sources {
            let name = s.file_name().unwrap_or_default().to_string_lossy().into_owned();
            all &= self.collect(s, name, &[dst, &tmp], &mut nodes)?;
        }
        self.progress.lock().unwrap().to = dst.to_string_lossy().into_owned();
        let r = self.write_archive(&nodes, &tmp, format);
        let r = match r {
            Ok(Ok(whole)) => std::fs::rename(&tmp, dst).map(|()| whole),
            Ok(Err(e)) => Err(e),
            Err(Stop) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(Stop);
            }
        };
        match r {
            Ok(whole) => Ok(all && whole),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                self.broken(dst, format!("The archive was not made: {e}"))?;
                Ok(false)
            }
        }
    }


    fn write_archive(&mut self, nodes: &[Node], tmp: &Path, format: Format) -> Result<io::Result<bool>, Stop> {
        let f = match File::options().read(true).write(true).create_new(true).open(tmp) {
            Ok(f) => f,
            Err(e) => return Ok(Err(e)),
        };
        let r = match format {
            Format::Zip => self.write_zip(nodes, f)?,
            Format::SevenZ => self.write_7z(nodes, f)?,
            Format::Tar => self.write_tar(nodes, Box::new(BufWriter::new(f)))?,
            Format::TarGz | Format::Gz => match GzOut::new(BufWriter::new(f)) {
                Ok(g) => self.write_tar(nodes, Box::new(g))?,
                Err(e) => Err(e),
            },
        };
        // An error caused by stopping needs no message.
        self.check()?;
        Ok(r)
    }

    fn now_packing(&self, n: &Node) {
        let mut g = self.progress.lock().unwrap();
        g.from = n.path.to_string_lossy().into_owned();
        g.file_done = 0;
        g.file_total = if n.meta.is_file() { n.meta.len() } else { 0 };
    }

    fn file_packed(&self) {
        self.progress.lock().unwrap().files += 1;
    }

    fn became_shorter(&mut self, n: &Node) -> Result<(), Stop> {
        self.broken(&n.path, "The file became shorter while it was being read")
    }

    /// The next piece; without content if the user skipped its error.
    fn piece(&mut self, feed: &mut Feed) -> Result<Option<(Part, Option<Piece>)>, Stop> {
        self.check()?;
        let Some((part, r)) = feed.next() else { return Ok(None) };
        let piece = match r {
            Ok(p) => Some(p),
            Err(_) => self.retry(&part.path, |_| part.read())?,
        };
        if let Some(p) = &piece {
            let mut g = self.progress.lock().unwrap();
            g.file_done += p.len;
            g.done += p.len;
        }
        Ok(Some((part, piece)))
    }

    /// The first piece of file `i`, or `None` if the file is left out.
    fn first_piece(&mut self, feed: &mut Feed, i: usize) -> Result<Option<(Part, Piece)>, Stop> {
        let Some((mut part, piece)) = self.piece(feed)? else { return Ok(None) };
        debug_assert_eq!((part.node, part.from), (i, 0));
        if let Some(p) = piece {
            return Ok(Some((part, p)));
        }
        while !part.last {
            self.check()?;
            let Some((p, _)) = feed.next() else { break };
            part = p;
        }
        Ok(None)
    }

    pub(super) fn write_zip(&mut self, nodes: &[Node], f: File) -> Result<io::Result<bool>, Stop> {
        let mut z = ZipOut::new(BufWriter::with_capacity(1 << 20, f));
        let mut feed = Feed::new(nodes, true, self.key.as_ref().map(|k| k.text.clone()));
        let mut whole = true;
        for (i, n) in nodes.iter().enumerate() {
            self.check()?;
            self.now_packing(n);
            let time = n.meta.modified().ok();
            let kind = n.meta.file_type();
            let r = if kind.is_dir() {
                z.dir(&n.name, n.mode(), time)
            } else if kind.is_symlink() {
                match self.retry(&n.path, |_| std::fs::read_link(&n.path))? {
                    Some(t) => {
                        let lock = self.key.as_ref().map(|k| Lock::new(k.text.as_bytes())).transpose();
                        lock.and_then(|l| z.link(&n.name, &t.to_string_lossy(), time, l.as_ref()))
                    }
                    None => {
                        whole = false;
                        continue;
                    }
                }
            } else if kind.is_file() {
                let Some((mut part, mut p)) = self.first_piece(&mut feed, i)? else {
                    whole = false;
                    continue;
                };
                let mut short = p.len < part.len;
                if part.last {
                    let r = z.file(&n.name, n.mode(), time, p.deflated, p.crc, p.len, &p.data, p.lock.as_ref());
                    if short {
                        self.became_shorter(n)?;
                        whole = false;
                    }
                    r
                } else {
                    let mut r = z.start(&n.name, n.mode(), time, n.meta.len(), p.lock.as_ref());
                    while r.is_ok() {
                        r = z.add(p.crc, p.len, &p.data);
                        if part.last || r.is_err() {
                            break;
                        }
                        match self.piece(&mut feed)? {
                            Some((a, Some(b))) => (part, p) = (a, b),
                            _ => r = Err(io::Error::other("The file could not be read to its end")),
                        }
                        short |= p.len < part.len;
                    }
                    if short {
                        self.became_shorter(n)?;
                        whole = false;
                    }
                    r.and_then(|()| z.end())
                }
            } else {
                // Sockets, pipes and devices have no content to store.
                continue;
            };
            if let Err(e) = r {
                self.check()?;
                return Ok(Err(io::Error::other(format!("{}: {e}", n.path.display()))));
            }
            if !kind.is_dir() {
                self.file_packed();
            }
        }
        let end = z.finish().and_then(|f| Box::new(f).done());
        Ok(end.map(|()| whole))
    }

    fn write_tar(&mut self, nodes: &[Node], out: Box<dyn Done>) -> Result<io::Result<bool>, Stop> {
        let mut t = tar::Builder::new(out);
        match self.add_to_tar(nodes, &mut t)? {
            Ok(whole) => Ok(t.into_inner().and_then(|o| o.done()).map(|()| whole)),
            e => Ok(e),
        }
    }

    pub(super) fn add_to_tar(
        &mut self,
        nodes: &[Node],
        t: &mut tar::Builder<Box<dyn Done>>,
    ) -> Result<io::Result<bool>, Stop> {
        let mut feed = Feed::new(nodes, false, None);
        let mut whole = true;
        for (i, n) in nodes.iter().enumerate() {
            self.check()?;
            self.now_packing(n);
            let kind = n.meta.file_type();
            let r = if kind.is_dir() {
                t.append_data(&mut tar_header(n, tar::EntryType::Directory, 0), format!("{}/", n.name), io::empty())
            } else if kind.is_symlink() {
                match self.retry(&n.path, |_| std::fs::read_link(&n.path))? {
                    Some(to) => t.append_link(&mut tar_header(n, tar::EntryType::Symlink, 0), &n.name, to),
                    None => {
                        whole = false;
                        continue;
                    }
                }
            } else if kind.is_file() {
                let Some((part, piece)) = self.first_piece(&mut feed, i)? else {
                    whole = false;
                    continue;
                };
                let mut h = tar_header(n, tar::EntryType::Regular, n.meta.len());
                let mut rd = TarFile { w: self, feed: &mut feed, part, piece, pos: 0, short: false };
                let r = t.append_data(&mut h, &n.name, &mut rd);
                if rd.short {
                    self.became_shorter(n)?;
                    whole = false;
                }
                r
            } else {
                continue;
            };
            if let Err(e) = r {
                self.check()?;
                return Ok(Err(io::Error::other(format!("{}: {e}", n.path.display()))));
            }
            if !kind.is_dir() {
                self.file_packed();
            }
        }
        Ok(Ok(whole))
    }

    fn write_7z(&mut self, nodes: &[Node], f: File) -> Result<io::Result<bool>, Stop> {
        let mut out = match ArchiveWriter::new(f) {
            Ok(o) => o,
            Err(e) => return Ok(Err(io::Error::other(e))),
        };
        // The names in the archive are encrypted too.
        out.set_content_methods(seven_methods(&self.key, Lzma2Options::from_level(6)));
        match self.add_to_7z(nodes, &mut out)? {
            Ok(whole) => Ok(out.finish().and_then(|f| f.sync_all()).map(|()| whole)),
            e => Ok(e),
        }
    }

    pub(super) fn add_to_7z(
        &mut self,
        nodes: &[Node],
        out: &mut ArchiveWriter<File>,
    ) -> Result<io::Result<bool>, Stop> {
        // Each thread needs about 100 MB for its dictionary.
        let threads = cores().min(16);
        let (count, cancel) = (self.counter_all(), self.cancel.clone());
        let methods = Arc::new(seven_methods(&self.key, Lzma2Options::from_level(6)));
        let mut pool = Pool::new(threads, move |list: Small| seven_block(list, methods.clone(), &count, &cancel));
        let mut steps = seven_steps(nodes, threads).into_iter().peekable();
        let mut sent = VecDeque::new();
        let mut whole = true;
        loop {
            // A large file uses all threads itself: nothing is started beside it.
            while pool.hungry() && !matches!(sent.back(), Some(Step::Alone(i)) if big(&nodes[*i])) {
                match steps.next() {
                    Some(Step::Small(l)) => {
                        pool.push(l);
                        sent.push_back(Step::Small(vec![]));
                    }
                    Some(s) => sent.push_back(s),
                    None => break,
                }
            }
            self.check()?;
            let mut alone = vec![];
            match sent.pop_front() {
                None => break,
                Some(Step::Alone(i)) => alone.push(i),
                Some(Step::Small(_)) => {
                    let Some((block, done, failed)) = pool.pop() else { break };
                    self.check()?;
                    let r = block.and_then(|b| b.map_or(Ok(()), |b| out.push_prepared_block(b).map(drop)));
                    if let Err(e) = r {
                        return Ok(Err(io::Error::other(e)));
                    }
                    if let Some(i) = done.last() {
                        self.now_packing(&nodes[*i]);
                        self.progress.lock().unwrap().files += done.len() as u64;
                    }
                    alone = failed;
                }
            }
            for i in alone {
                match self.seven_alone(out, &nodes[i], threads)? {
                    Ok(ok) => whole &= ok,
                    Err(e) => {
                        self.check()?;
                        return Ok(Err(io::Error::other(format!("{}: {e}", nodes[i].path.display()))));
                    }
                }
            }
        }
        Ok(Ok(whole))
    }

    /// Writes a directory or one file with its own block.
    fn seven_alone(
        &mut self,
        out: &mut ArchiveWriter<File>,
        n: &Node,
        threads: usize,
    ) -> Result<io::Result<bool>, Stop> {
        self.now_packing(n);
        let kind = n.meta.file_type();
        if kind.is_symlink() {
            self.broken(&n.path, "Links cannot be stored in a 7z archive")?;
            return Ok(Ok(false));
        }
        if !kind.is_dir() && !kind.is_file() {
            return Ok(Ok(true));
        }
        let mut whole = true;
        let mut src = None;
        if kind.is_file() {
            let Some(f) = self.retry(&n.path, |_| File::open(&n.path))? else { return Ok(Ok(false)) };
            // An empty file must have no data stream in this format.
            src = (n.meta.len() > 0).then(|| {
                Metered { inner: f.take(n.meta.len()), count: self.counter(), cancel: self.cancel.clone() }
            });
        }
        if big(n) {
            out.set_content_methods(seven_methods(&self.key, Lzma2Options::from_level_mt(6, threads as u32, BLOCK)));
        }
        let r = out.push_archive_entry(seven_entry(n), src.as_mut()).map(drop);
        out.set_content_methods(seven_methods(&self.key, Lzma2Options::from_level(6)));
        if src.is_some_and(|s| s.inner.limit() > 0) && r.is_ok() {
            self.became_shorter(n)?;
            whole = false;
        }
        if kind.is_file() {
            self.file_packed();
        }
        Ok(r.map(|()| whole).map_err(io::Error::other))
    }

    /// Moves only the total progress: several files are read at the same time.
    pub(super) fn counter_all(&self) -> Arc<dyn Fn(u64) + Send + Sync> {
        let p = self.progress.clone();
        Arc::new(move |n| p.lock().unwrap().done += n)
    }
}

fn big(n: &Node) -> bool {
    n.meta.is_file() && n.meta.len() > BLOCK
}

/// Large blocks make a smaller archive, but every core should get some.
fn seven_steps(nodes: &[Node], threads: usize) -> Vec<Step> {
    let total: u64 = nodes.iter().filter(|n| n.meta.is_file() && !big(n)).map(|n| n.meta.len()).sum();
    let block = (total / (2 * threads as u64)).clamp(2 << 20, BLOCK);
    let mut v = vec![];
    let (mut small, mut size) = (vec![], 0);
    for (i, n) in nodes.iter().enumerate() {
        if !n.meta.is_file() || n.meta.len() == 0 || big(n) {
            v.push(Step::Alone(i));
            continue;
        }
        if size + n.meta.len() > block && !small.is_empty() {
            v.push(Step::Small(std::mem::take(&mut small)));
            size = 0;
        }
        size += n.meta.len();
        small.push((i, Arc::from(n.path.as_path()), n.meta.len(), seven_entry(n)));
    }
    if !small.is_empty() {
        v.push(Step::Small(small));
    }
    v
}

fn seven_block(
    list: Small,
    methods: Arc<Vec<EncoderConfiguration>>,
    count: &Arc<dyn Fn(u64) + Send + Sync>,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) -> SevenDone {
    let (mut entries, mut readers, mut done, mut failed) = (vec![], vec![], vec![], vec![]);
    for (i, path, size, entry) in list {
        if cancel.load(Ordering::Relaxed) {
            return (Ok(None), done, failed);
        }
        let mut data = Vec::with_capacity(size as usize);
        // A file that failed or changed is tried again by the main thread, which can ask.
        match File::open(&path).and_then(|f| f.take(size).read_to_end(&mut data)) {
            Ok(n) if n as u64 == size => {
                let inner = io::Cursor::new(data);
                readers.push(SourceReader::new(Metered { inner, count: count.clone(), cancel: cancel.clone() }));
                entries.push(entry);
                done.push(i);
            }
            _ => failed.push(i),
        }
    }
    if entries.is_empty() {
        return (Ok(None), done, failed);
    }
    (sevenz_rust2::prepare_block(methods, entries, readers).map(Some), done, failed)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{leftovers, run};
    use super::super::{Answer, Ask, Kind};
    use super::*;
    use std::fs;

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 1u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// Files around the borders of pieces and blocks come back unchanged.
    #[test]
    fn sizes_around_the_limits() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir(&a).unwrap();
        let p = PIECE as usize;
        for (i, n) in [0, 1, p - 1, p, p + 1, 2 * p, 3 * p + 7, BLOCK as usize + 5].into_iter().enumerate() {
            let text: Vec<u8> = b"alma korte szilva ".iter().copied().cycle().take(n).collect();
            fs::write(a.join(format!("t{i}")), &text).unwrap();
            fs::write(a.join(format!("z{i}")), noise(n.min(3 * p + 7))).unwrap();
        }
        for i in 0..300 {
            fs::write(a.join(format!("k{i}")), format!("{i}").repeat(i)).unwrap();
        }
        for ext in ["zip", "7z", "tar", "tar.gz"] {
            let (z, o) = (d.path().join(format!("x.{ext}")), d.path().join(format!("o-{ext}")));
            assert!(run(Kind::Pack, vec![(a.clone(), z.clone())], &[]).is_empty(), "{ext}");
            assert!(run(Kind::Unpack, vec![(z, o.clone())], &[]).is_empty(), "{ext}");
            let mut n = 0;
            for e in fs::read_dir(&a).unwrap().flatten() {
                assert!(fs::read(e.path()).unwrap() == fs::read(o.join("a").join(e.file_name())).unwrap(), "{ext} {e:?}");
                n += 1;
            }
            assert_eq!((n, fs::read_dir(o.join("a")).unwrap().count()), (316, 316), "{ext}");
        }
        assert_eq!(leftovers(d.path()), 0);
    }

    /// A file that cannot be read is left out; the others are packed.
    #[test]
    fn unreadable_files_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir(&a).unwrap();
        fs::write(a.join("b"), "b").unwrap();
        fs::write(a.join("d"), "d").unwrap();
        let nodes = || [("b", "b"), ("c", "d"), ("d", "d")].map(|(n, real)| {
            // "c" has vanished since it was listed.
            Node { path: a.join(n), name: n.into(), meta: fs::metadata(a.join(real)).unwrap() }
        });
        for (name, format) in [("x.zip", Format::Zip), ("x.7z", Format::SevenZ), ("x.tgz", Format::TarGz)] {
            let z = d.path().join(name);
            let (nodes, to) = (nodes(), z.clone());
            let asked = super::super::tests::with_worker(&[Answer::Skip], move |w| {
                assert!(matches!(w.write_archive(&nodes, &to, format), Ok(Ok(false))), "{name}");
            });
            assert!(matches!(&asked[..], [Ask::Error { .. }]), "{name}");
            let o = d.path().join(format!("o{name}"));
            assert!(run(Kind::Unpack, vec![(z, o.clone())], &[]).is_empty());
            assert!(o.join("b").exists() && o.join("d").exists() && !o.join("c").exists(), "{name}");
        }
    }
}
