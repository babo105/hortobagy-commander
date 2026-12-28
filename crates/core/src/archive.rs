//! Compressing, decompressing and looking into archives. A part of the job worker.
use super::{exists, is_link, Ask, Res, Stop, Worker};
use crate::platform;
use crate::text::Enc;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    /// One compressed file without a tar inside. Only read.
    Gz,
}

impl Format {
    /// Format of a new archive, by its name.
    pub fn of_name(name: &str) -> Option<Format> {
        let n = name.to_lowercase();
        [(".zip", Format::Zip), (".7z", Format::SevenZ), (".tar.gz", Format::TarGz), (".tgz", Format::TarGz), (".tar", Format::Tar)]
            .into_iter()
            .find(|(e, _)| n.ends_with(e))
            .map(|x| x.1)
    }

    /// Does Enter look into a file with this name?
    pub fn opens(name: &str) -> bool {
        Format::of_name(name).is_some() || name.to_lowercase().ends_with(".gz")
    }

    /// Format of an existing file, by its content.
    fn detect(p: &Path) -> io::Result<Option<Format>> {
        let is_tar = |b: &[u8]| b.get(257..262) == Some(b"ustar");
        let mut b = Vec::new();
        File::open(p)?.take(512).read_to_end(&mut b)?;
        Ok(if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
            Some(Format::Zip)
        } else if b.starts_with(b"7z\xbc\xaf\x27\x1c") {
            Some(Format::SevenZ)
        } else if b.starts_with(&[0x1f, 0x8b]) {
            let mut b = Vec::new();
            flate2::read::MultiGzDecoder::new(File::open(p)?).take(512).read_to_end(&mut b)?;
            Some(if is_tar(&b) { Format::TarGz } else { Format::Gz })
        } else if is_tar(&b) {
            Some(Format::Tar)
        } else {
            // Self-extracting and other prefixed ZIP files have their directory at the end.
            zip::ZipArchive::new(File::open(p)?).is_ok().then_some(Format::Zip)
        })
    }
}

/// Name of an archive without its extension.
pub fn base_name(name: &str) -> &str {
    let low = name.to_ascii_lowercase();
    for e in [".tar.gz", ".tgz", ".tar", ".zip", ".7z", ".gz"] {
        if low.ends_with(e) && low.len() > e.len() {
            return &name[..name.len() - e.len()];
        }
    }
    name
}

/// Turns a name from an archive into a relative path that stays below the target directory.
/// `None`: the name wants to climb out with `..` or is empty.
fn safe_name(name: &str, windows: bool) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split(|c| c == '/' || (windows && c == '\\')) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        if part.contains('\0') {
            return None;
        }
        if !windows {
            out.push(part);
            continue;
        }
        let mut s: String =
            part.chars().map(|c| if c < ' ' || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
        if s.ends_with([' ', '.']) {
            s.pop();
            s.push('_');
        }
        let stem = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
        let device = matches!(&stem[..], "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4
                && stem.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c)));
        if device {
            s.insert(0, '_');
        }
        out.push(s);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

const UNKNOWN: &str = "This is not an archive that NC2 can open (zip, 7z, tar, tar.gz, gz)";

/// Old archives have no mark of the code page; on Hungarian systems it is 852.
fn zip_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|b| Enc::Cp852.decode(&[*b]).0).collect(),
    }
}

fn zip_time(d: Option<zip::DateTime>) -> Option<SystemTime> {
    use chrono::TimeZone;
    let d = d?;
    let (h, m, s) = (d.hour() as u32, d.minute() as u32, d.second() as u32);
    let l = chrono::Local.with_ymd_and_hms(d.year() as i32, d.month() as u32, d.day() as u32, h, m, s);
    l.earliest().map(SystemTime::from)
}

fn tar_text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|c| Enc::Cp1250.decode(&[*c]).0).collect(),
    }
}

fn tar_time(h: &tar::Header) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(h.mtime().unwrap_or(0)))
}

/// Unix rights and file type, if the archive has them.
fn seven_mode(e: &sevenz_rust2::ArchiveEntry) -> Option<u32> {
    (e.has_windows_attributes && e.windows_attributes & 0x8000 != 0).then_some(e.windows_attributes >> 16)
}

fn seven_time(e: &sevenz_rust2::ArchiveEntry) -> Option<SystemTime> {
    e.has_last_modified_date.then(|| e.last_modified_date.into())
}

fn is_link_mode(m: Option<u32>) -> bool {
    m.is_some_and(|m| m & 0o170000 == 0o120000)
}

/// One name in an archive, as a panel shows it.
pub struct Inside {
    /// Safe relative name with `/` between the parts.
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub time: Option<SystemTime>,
}

#[derive(Default)]
pub struct Listing {
    pub items: Vec<Inside>,
    /// Names that point outside of the target directory; they are not listed.
    pub refused: usize,
    /// The archive could be read only up to this error.
    pub damage: Option<String>,
}

impl Listing {
    fn add(&mut self, name: &str, dir: bool, link: bool, size: u64, time: Option<SystemTime>) {
        match safe_name(name, cfg!(windows)) {
            Some(p) => {
                let parts: Vec<_> = p.iter().map(|c| c.to_string_lossy()).collect();
                self.items.push(Inside { name: parts.join("/"), dir, link, size: if dir { 0 } else { size }, time });
            }
            None if dir && !name.contains("..") => {}
            None => self.refused += 1,
        }
    }
}

/// Reads the names in an archive.
pub fn list(p: &Path, cancel: &Arc<AtomicBool>) -> Result<Listing, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let mut l = Listing::default();
    let format = Format::detect(p).map_err(|e| text(&e))?.ok_or(UNKNOWN)?;
    match format {
        Format::Zip => {
            let f = File::open(p).map_err(|e| text(&e))?;
            let z = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| text(&e))?;
            for i in 0..z.len() {
                let e = z.by_index_data(i).map_err(|e| text(&e))?;
                let name = zip_name(e.name_raw());
                let dir = e.is_dir() || name.ends_with(['/', '\\']);
                l.add(&name, dir, e.is_symlink(), e.size(), zip_time(e.last_modified()));
            }
        }
        Format::SevenZ => {
            let a = sevenz_rust2::Archive::open(p).map_err(|e| text(&e))?;
            for e in a.files.iter().filter(|e| !e.is_anti_item) {
                l.add(e.name(), e.is_directory(), is_link_mode(seven_mode(e)), e.size, seven_time(e));
            }
        }
        Format::Gz => {
            let name = base_name(&p.file_name().unwrap_or_default().to_string_lossy()).to_string();
            // The file ends with the unpacked size, modulo 4 GB.
            let mut size = [0; 4];
            let mut f = File::open(p).map_err(|e| text(&e))?;
            f.seek(SeekFrom::End(-4)).and_then(|_| f.read_exact(&mut size)).map_err(|e| text(&e))?;
            let time = f.metadata().and_then(|m| m.modified()).ok();
            l.add(&name, false, false, u32::from_le_bytes(size) as u64, time);
        }
        Format::Tar => {
            let f = File::open(p).map_err(|e| text(&e))?;
            let mut a = tar::Archive::new(BufReader::new(f));
            // Jumps over the contents.
            let r = a.entries_with_seek().and_then(|e| list_tar(e, &mut l, cancel));
            l.damage = r.err().map(|e| text(&e));
        }
        Format::TarGz => {
            let f = File::open(p).map_err(|e| text(&e))?;
            let src = Metered { inner: f, count: Arc::new(|_| ()), cancel: cancel.clone() };
            let mut a = tar::Archive::new(flate2::bufread::MultiGzDecoder::new(BufReader::new(src)));
            let r = a.entries().and_then(|e| list_tar(e, &mut l, cancel));
            l.damage = r.err().map(|e| text(&e));
        }
    }
    match l.damage.take() {
        Some(e) if l.items.is_empty() => Err(e),
        d => Ok(Listing { damage: d, ..l }),
    }
}

fn list_tar<R: Read>(entries: tar::Entries<R>, l: &mut Listing, cancel: &AtomicBool) -> io::Result<()> {
    for e in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Stopped"));
        }
        let e = e?;
        let kind = e.header().entry_type();
        let link = matches!(kind, tar::EntryType::Symlink | tar::EntryType::Link);
        let file = matches!(kind, tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::GNUSparse);
        let dir = kind == tar::EntryType::Directory;
        if link || file || dir {
            l.add(&tar_text(&e.path_bytes()), dir, link, e.size(), tar_time(e.header()));
        }
    }
    Ok(())
}

/// Counts what was read, and ends with an error when the job is stopped.
struct Metered<R> {
    inner: R,
    count: Arc<dyn Fn(u64) + Send + Sync>,
    cancel: Arc<AtomicBool>,
}

impl<R: Read> Read for Metered<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Stopped"));
        }
        let n = self.inner.read(b)?;
        (self.count)(n as u64);
        Ok(n)
    }
}

/// Gives exactly the announced number of bytes, because the size is already in the archive's header.
struct Exact<R> {
    inner: R,
    left: u64,
    short: bool,
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = (b.len() as u64).min(self.left) as usize;
        if n == 0 {
            return Ok(0);
        }
        let mut got = if self.short { 0 } else { self.inner.read(&mut b[..n])? };
        if got == 0 {
            self.short = true;
            b[..n].fill(0);
            got = n;
        }
        self.left -= got as u64;
        Ok(got)
    }
}

struct Node {
    path: PathBuf,
    /// Name in the archive, with `/` between the parts.
    name: String,
    meta: std::fs::Metadata,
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

trait Sink {
    fn dir(&mut self, n: &Node) -> io::Result<()>;
    fn file(&mut self, n: &Node, r: &mut dyn Read) -> io::Result<()>;
    fn link(&mut self, n: &Node, target: &Path) -> io::Result<()>;
    fn finish(self: Box<Self>) -> io::Result<()>;
}

struct ZipSink(zip::ZipWriter<BufWriter<File>>);

impl ZipSink {
    fn options(n: &Node) -> zip::write::SimpleFileOptions {
        use chrono::{Datelike, Timelike};
        let o = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(n.mode())
            // Some room below 4 GB: data that does not compress grows a little.
            .large_file(n.meta.len() >= 0xf000_0000);
        let Ok(t) = n.meta.modified() else { return o };
        let t = chrono::DateTime::<chrono::Local>::from(t);
        let year = t.year().clamp(0, 65535) as u16;
        match zip::DateTime::from_date_and_time(
            year,
            t.month() as u8,
            t.day() as u8,
            t.hour() as u8,
            t.minute() as u8,
            t.second() as u8,
        ) {
            Ok(d) => o.last_modified_time(d),
            Err(_) => o,
        }
    }
}

impl Sink for ZipSink {
    fn dir(&mut self, n: &Node) -> io::Result<()> {
        self.0.add_directory(&n.name[..], Self::options(n)).map_err(io::Error::other)
    }
    fn file(&mut self, n: &Node, r: &mut dyn Read) -> io::Result<()> {
        self.0.start_file(&n.name, Self::options(n)).map_err(io::Error::other)?;
        io::copy(r, &mut self.0).map(drop)
    }
    fn link(&mut self, n: &Node, target: &Path) -> io::Result<()> {
        self.0.add_symlink(&n.name, target.to_string_lossy(), Self::options(n)).map_err(io::Error::other)
    }
    fn finish(self: Box<Self>) -> io::Result<()> {
        self.0.finish().map_err(io::Error::other)?.into_inner().map_err(|e| e.into_error())?.sync_all()
    }
}

struct TarSink<W: Write + Done>(tar::Builder<W>);

/// Completes a stream and reports a late write error, which dropping it would hide.
trait Done {
    fn done(self) -> io::Result<()>;
}
impl Done for BufWriter<File> {
    fn done(self) -> io::Result<()> {
        self.into_inner().map_err(|e| e.into_error())?.sync_all()
    }
}
impl Done for flate2::write::GzEncoder<BufWriter<File>> {
    fn done(self) -> io::Result<()> {
        self.finish()?.done()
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

impl<W: Write + Done> Sink for TarSink<W> {
    fn dir(&mut self, n: &Node) -> io::Result<()> {
        self.0.append_data(&mut tar_header(n, tar::EntryType::Directory, 0), format!("{}/", n.name), io::empty())
    }
    fn file(&mut self, n: &Node, r: &mut dyn Read) -> io::Result<()> {
        self.0.append_data(&mut tar_header(n, tar::EntryType::Regular, n.meta.len()), &n.name, r)
    }
    fn link(&mut self, n: &Node, target: &Path) -> io::Result<()> {
        self.0.append_link(&mut tar_header(n, tar::EntryType::Symlink, 0), &n.name, target)
    }
    fn finish(self: Box<Self>) -> io::Result<()> {
        self.0.into_inner()?.done()
    }
}

struct SevenSink(sevenz_rust2::ArchiveWriter<File>);

impl SevenSink {
    fn entry(n: &Node) -> sevenz_rust2::ArchiveEntry {
        let mut e = if n.meta.is_dir() {
            sevenz_rust2::ArchiveEntry::new_directory(&n.name)
        } else {
            sevenz_rust2::ArchiveEntry::new_file(&n.name)
        };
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
}

impl Sink for SevenSink {
    fn dir(&mut self, n: &Node) -> io::Result<()> {
        self.0.push_archive_entry(Self::entry(n), None::<io::Empty>).map(drop).map_err(io::Error::other)
    }
    fn file(&mut self, n: &Node, r: &mut dyn Read) -> io::Result<()> {
        // An empty file must have no data stream in this format.
        let r = (n.meta.len() > 0).then_some(r);
        self.0.push_archive_entry(Self::entry(n), r).map(drop).map_err(io::Error::other)
    }
    fn link(&mut self, _: &Node, _: &Path) -> io::Result<()> {
        Err(io::Error::other("Links cannot be stored in a 7z archive"))
    }
    fn finish(self: Box<Self>) -> io::Result<()> {
        self.0.finish()?.sync_all()
    }
}

enum What {
    Dir,
    File,
    Symlink(PathBuf),
    /// Another name of a file earlier in the same tar.
    Hard(String),
}

struct Item {
    name: String,
    what: What,
    size: u64,
    time: Option<SystemTime>,
    #[cfg_attr(not(unix), allow(dead_code))]
    mode: Option<u32>,
}

/// State of one decompression.
struct Target<'a> {
    archive: &'a Path,
    dir: &'a Path,
    /// Made last, so that nothing can be written through them.
    links: Vec<(PathBuf, What)>,
    dirs: Vec<(PathBuf, Item)>,
    /// Where the archive came from ("Mark of the Web"); passed on to its files.
    zone: Option<Vec<u8>>,
    /// What to unpack: name in the archive and name below `dir`. `None`: everything.
    picks: Option<HashMap<PathBuf, PathBuf>>,
    /// Number of entries that belong to `picks`.
    found: usize,
}

enum Place {
    /// Relative to the target directory.
    At(PathBuf),
    /// Not asked for.
    Other,
    Unsafe,
}

impl Target<'_> {
    fn place(&self, name: &str) -> Place {
        let rel = safe_name(name, cfg!(windows));
        let Some(picks) = &self.picks else { return rel.map_or(Place::Unsafe, Place::At) };
        let Some(rel) = rel else { return Place::Other };
        let hit = rel.ancestors().find_map(|a| {
            let to = picks.get(a)?;
            let rest = rel.strip_prefix(a).ok()?;
            Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
        });
        hit.map_or(Place::Other, Place::At)
    }
    fn wants(&self, name: &str) -> bool {
        !matches!(self.place(name), Place::Other)
    }
}

impl Worker {
    /// Asks whether to go on after an error that cannot be tried again.
    fn broken(&mut self, path: &Path, what: impl ToString) -> Result<(), Stop> {
        // An error caused by stopping needs no question.
        self.check()?;
        if self.error == Some(false) {
            return Ok(());
        }
        if self.question(Ask::Broken { path: path.into(), what: what.to_string() })? == super::Answer::SkipAll {
            self.error = Some(false);
        }
        Ok(())
    }

    fn counter(&self) -> Arc<dyn Fn(u64) + Send + Sync> {
        let p: Arc<Mutex<super::Progress>> = self.progress.clone();
        Arc::new(move |n| {
            let mut g = p.lock().unwrap();
            g.file_done += n;
            g.done += n;
        })
    }

    fn collect(&mut self, path: &Path, name: String, skip: &[&Path], out: &mut Vec<Node>) -> Res {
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
        let make = || -> io::Result<Box<dyn Sink>> {
            let f = File::options().read(true).write(true).create_new(true).open(tmp)?;
            Ok(match format {
                Format::Zip => Box::new(ZipSink(zip::ZipWriter::new(BufWriter::new(f)))),
                Format::SevenZ => {
                    Box::new(SevenSink(sevenz_rust2::ArchiveWriter::new(f).map_err(io::Error::other)?))
                }
                Format::Tar => Box::new(TarSink(tar::Builder::new(BufWriter::new(f)))),
                Format::TarGz | Format::Gz => Box::new(TarSink(tar::Builder::new(flate2::write::GzEncoder::new(
                    BufWriter::new(f),
                    flate2::Compression::default(),
                )))),
            })
        };
        let mut sink = match make() {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let mut whole = true;
        for n in nodes {
            self.check()?;
            let kind = n.meta.file_type();
            {
                let mut g = self.progress.lock().unwrap();
                g.from = n.path.to_string_lossy().into_owned();
                g.file_done = 0;
                g.file_total = if kind.is_file() { n.meta.len() } else { 0 };
            }
            let r = if kind.is_dir() {
                sink.dir(n)
            } else if kind.is_symlink() {
                if format == Format::SevenZ {
                    self.broken(&n.path, "Links cannot be stored in a 7z archive")?;
                    whole = false;
                    continue;
                }
                match self.retry(&n.path, |_| std::fs::read_link(&n.path))? {
                    Some(t) => sink.link(n, &t),
                    None => {
                        whole = false;
                        continue;
                    }
                }
            } else if kind.is_file() {
                let Some(f) = self.retry(&n.path, |_| File::open(&n.path))? else {
                    whole = false;
                    continue;
                };
                let inner = Metered { inner: f, count: self.counter(), cancel: self.cancel.clone() };
                let mut r = Exact { inner, left: n.meta.len(), short: false };
                let done = sink.file(n, &mut r);
                if done.is_ok() && r.short {
                    self.broken(&n.path, "The file became shorter while it was being read")?;
                    whole = false;
                }
                done
            } else {
                // Sockets, pipes and devices have no content to store.
                Ok(())
            };
            // Stopping shows up as a read error.
            self.check()?;
            if let Err(e) = r {
                return Ok(Err(io::Error::other(format!("{}: {e}", n.path.display()))));
            }
            if !kind.is_dir() {
                self.progress.lock().unwrap().files += 1;
            }
        }
        Ok(sink.finish().map(|()| whole))
    }

    /// Unpacks some names of an archive. `picks` are pairs of a name in the archive and its target;
    /// all targets lie in the same directory.
    pub(super) fn unpack_some(&mut self, archive: &Path, picks: Vec<(String, PathBuf)>) -> Res {
        let Some(dir) = picks.first().and_then(|p| p.1.parent()).map(PathBuf::from) else { return Ok(true) };
        let picks = picks
            .into_iter()
            .map(|(n, to)| (PathBuf::from(n), PathBuf::from(to.file_name().unwrap_or_default())))
            .collect();
        self.unpack(archive, &dir, Some(picks))
    }

    /// Unpacks an archive below `dir`.
    pub(super) fn unpack(&mut self, archive: &Path, dir: &Path, picks: Option<HashMap<PathBuf, PathBuf>>) -> Res {
        {
            let mut g = self.progress.lock().unwrap();
            g.from = archive.to_string_lossy().into_owned();
            g.to = dir.to_string_lossy().into_owned();
        }
        let format = match self.retry(archive, |_| Format::detect(archive))? {
            Some(Some(f)) => f,
            Some(None) => {
                self.broken(archive, UNKNOWN)?;
                return Ok(false);
            }
            None => return Ok(false),
        };
        if self.retry(dir, |_| std::fs::create_dir_all(dir))?.is_none() {
            return Ok(false);
        }
        let zone = if cfg!(windows) { std::fs::read(stream(archive)).ok() } else { None };
        let mut t = Target { archive, dir, links: vec![], dirs: vec![], zone, picks, found: 0 };
        let mut all = match format {
            Format::Zip => self.unzip(&mut t)?,
            Format::SevenZ => self.un7z(&mut t)?,
            _ => self.untar(&mut t, format)?,
        };
        if all && t.picks.is_some() && t.found == 0 {
            self.broken(archive, "The files were not found; the archive has changed")?;
            all = false;
        }
        for (path, what) in std::mem::take(&mut t.links) {
            all &= self.make_link(&t, &path, &what)?;
        }
        // Deepest first: writing into a directory changes its time.
        for (path, item) in t.dirs.iter().rev() {
            #[cfg(unix)]
            if let Ok(f) = File::open(path) {
                use std::os::unix::fs::PermissionsExt;
                if let Some(t) = item.time {
                    let _ = f.set_modified(t);
                }
                if let Some(m) = item.mode {
                    let _ = f.set_permissions(std::fs::Permissions::from_mode(m & 0o777 | 0o700));
                }
            }
            #[cfg(not(unix))]
            let _ = (path, item);
        }
        Ok(all)
    }

    fn unzip(&mut self, t: &mut Target) -> Res {
        let z = File::open(t.archive).map_err(zip::result::ZipError::from);
        let mut z = match z.and_then(|f| zip::ZipArchive::new(BufReader::new(f))) {
            Ok(z) => z,
            Err(e) => {
                self.broken(t.archive, e)?;
                return Ok(false);
            }
        };
        for i in 0..z.len() {
            if let Some(e) = z.by_index_data(i).ok().filter(|e| t.wants(&zip_name(e.name_raw()))) {
                let mut g = self.progress.lock().unwrap();
                g.total += e.size();
                g.files_total += !e.is_dir() as u64;
            }
        }
        let mut all = true;
        for i in 0..z.len() {
            self.check()?;
            // An entry that is not needed must not raise its errors either.
            if z.by_index_data(i).is_ok_and(|e| !t.wants(&zip_name(e.name_raw()))) {
                continue;
            }
            let mut e = match z.by_index(i) {
                Ok(e) => e,
                Err(e) => {
                    self.broken(t.archive, format!("Entry {}: {e}", i + 1))?;
                    all = false;
                    continue;
                }
            };
            let name = zip_name(e.name_raw());
            let time = zip_time(e.last_modified());
            let what = if e.is_symlink() {
                let mut s = String::new();
                match (&mut e).take(65536).read_to_string(&mut s) {
                    Ok(_) => What::Symlink(s.into()),
                    Err(x) => {
                        self.broken(t.archive, format!("{name}: {x}"))?;
                        all = false;
                        continue;
                    }
                }
            } else if e.is_dir() || name.ends_with(['/', '\\']) {
                What::Dir
            } else {
                What::File
            };
            let item = Item { name, what, size: e.size(), time, mode: e.unix_mode() };
            all &= self.extract(t, item, &mut e, true)?;
        }
        Ok(all)
    }

    fn un7z(&mut self, t: &mut Target) -> Res {
        use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Error, Password};
        let opened = Archive::open(t.archive).and_then(|a| Ok((a, BufReader::new(File::open(t.archive)?))));
        let (a, mut src) = match opened {
            Ok(x) => x,
            Err(e) => {
                self.broken(t.archive, e)?;
                return Ok(false);
            }
        };
        {
            let mut g = self.progress.lock().unwrap();
            for f in a.files.iter().filter(|f| t.wants(f.name())) {
                g.total += f.size;
                g.files_total += !f.is_directory() as u64;
            }
        }
        let (mut all, mut stopped) = (true, false);
        let wanted = |t: &Target, e: &ArchiveEntry| !e.is_anti_item && t.wants(e.name());
        let mut needed = vec![false; a.blocks.len()];
        for (f, block) in a.files.iter().zip(&a.stream_map.file_block_index) {
            if let Some(b) = block.filter(|_| wanted(t, f)) {
                needed[b] = true;
            }
        }
        // Returns false when the job was stopped.
        let mut each = |e: &ArchiveEntry, rd: &mut dyn Read| -> Result<bool, Error> {
            if !wanted(t, e) {
                return Ok(true);
            }
            let unix = seven_mode(e);
            let what = if is_link_mode(unix) {
                let mut s = String::new();
                rd.take(65536).read_to_string(&mut s)?;
                What::Symlink(s.into())
            } else if e.is_directory() {
                What::Dir
            } else {
                What::File
            };
            let item = Item {
                name: e.name().to_string(),
                what,
                size: e.size,
                time: seven_time(e),
                mode: unix,
            };
            match self.extract(t, item, rd, true) {
                Ok(ok) => {
                    all &= ok;
                    Ok(true)
                }
                Err(Stop) => {
                    stopped = true;
                    Ok(false)
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        let pass = Password::empty();
        let mut go = || -> Result<(), Error> {
            // Files packed together must be decoded together; the other blocks are jumped over.
            for (i, _) in needed.iter().enumerate().filter(|b| *b.1) {
                if !BlockDecoder::new(threads, i, &a, &pass, &mut src).for_each_entries(&mut each)? {
                    return Ok(());
                }
            }
            for (f, block) in a.files.iter().zip(&a.stream_map.file_block_index) {
                if block.is_none() && !each(f, &mut io::empty())? {
                    return Ok(());
                }
            }
            Ok(())
        };
        let res = go();
        if stopped {
            return Err(Stop);
        }
        if let Err(e) = res {
            self.broken(t.archive, e)?;
            all = false;
        }
        Ok(all)
    }

    fn untar(&mut self, t: &mut Target, format: Format) -> Res {
        let mut f = match File::open(t.archive) {
            Ok(f) => f,
            Err(e) => {
                self.broken(t.archive, e)?;
                return Ok(false);
            }
        };
        // The unpacked size is not known in advance: progress follows the archive file.
        let len = f.seek(SeekFrom::End(0)).and_then(|n| f.seek(SeekFrom::Start(0)).map(|_| n)).unwrap_or(0);
        self.progress.lock().unwrap().total += len;
        let p = self.progress.clone();
        let count = Arc::new(move |n| p.lock().unwrap().done += n);
        let src = BufReader::new(Metered { inner: f, count, cancel: self.cancel.clone() });
        let mut rd: Box<dyn Read> = match format {
            Format::Tar => Box::new(src),
            _ => Box::new(flate2::bufread::MultiGzDecoder::new(src)),
        };
        if format == Format::Gz {
            let name = base_name(&t.archive.file_name().unwrap_or_default().to_string_lossy()).to_string();
            let time = std::fs::metadata(t.archive).and_then(|m| m.modified()).ok();
            let item = Item { name, what: What::File, size: 0, time, mode: None };
            return self.extract(t, item, &mut rd, false);
        }
        let mut a = tar::Archive::new(rd);
        let mut all = true;
        let entries = match a.entries() {
            Ok(e) => e,
            Err(e) => {
                self.broken(t.archive, e)?;
                return Ok(false);
            }
        };
        for e in entries {
            self.check()?;
            let mut e = match e {
                Ok(e) => e,
                Err(e) => {
                    // Without a good header the next entry cannot be found.
                    self.broken(t.archive, e)?;
                    return Ok(false);
                }
            };
            let name = tar_text(&e.path_bytes());
            let link = e.link_name_bytes().map(|l| tar_text(&l)).unwrap_or_default();
            let kind = e.header().entry_type();
            let what = match kind {
                tar::EntryType::Directory => What::Dir,
                tar::EntryType::Symlink => What::Symlink(link.into()),
                tar::EntryType::Link => What::Hard(link),
                tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::GNUSparse => What::File,
                // Devices, pipes and global headers.
                _ => continue,
            };
            let time = tar_time(e.header());
            let item = Item { name, what, size: e.size(), time, mode: e.header().mode().ok() };
            all &= self.extract(t, item, &mut e, false)?;
        }
        // The checksum of a gzip file comes after the end of the tar.
        if let Err(e) = io::copy(&mut a.into_inner(), &mut io::sink()) {
            self.broken(t.archive, format!("The archive is damaged; the unpacked files may be wrong ({e})"))?;
            all = false;
        }
        Ok(all)
    }

    /// Writes one entry. `counts`: the bytes read here move the total progress.
    fn extract(&mut self, t: &mut Target, item: Item, rd: &mut dyn Read, counts: bool) -> Res {
        self.check()?;
        let shown = t.archive.join(&item.name);
        let rel = match t.place(&item.name) {
            Place::At(rel) => rel,
            Place::Other => return Ok(true),
            Place::Unsafe if matches!(item.what, What::Dir) && !item.name.contains("..") => return Ok(true),
            Place::Unsafe => {
                self.broken(&shown, "This name points outside the target directory; the file is not unpacked")?;
                return Ok(false);
            }
        };
        t.found += 1;
        let dst = t.dir.join(&rel);
        let parent = dst.parent().unwrap_or(t.dir).to_path_buf();
        // A link among the parents could lead the file anywhere.
        let through = parent.ancestors().take_while(|p| *p != t.dir).any(is_link);
        if through || (matches!(item.what, What::Dir) && is_link(&dst)) {
            self.broken(&dst, "A link is in the way of this file; it is not unpacked")?;
            return Ok(false);
        }
        if matches!(item.what, What::Dir) {
            if self.retry(&dst, |_| std::fs::create_dir_all(&dst))?.is_none() {
                return Ok(false);
            }
            t.dirs.push((dst, item));
            return Ok(true);
        }
        if self.retry(&parent, |_| std::fs::create_dir_all(&parent))?.is_none() {
            return Ok(false);
        }
        {
            let mut g = self.progress.lock().unwrap();
            g.from = shown.to_string_lossy().into_owned();
            g.to = dst.to_string_lossy().into_owned();
            g.file_done = 0;
            g.file_total = item.size;
            g.files += 1;
        }
        if exists(&dst) && same_file::is_same_file(&dst, t.archive).unwrap_or(false) {
            self.broken(&dst, "This file is the archive that is being unpacked")?;
            return Ok(false);
        }
        if exists(&dst) && !self.may_replace(&shown, &dst, item.size, item.time)? {
            if counts {
                self.progress.lock().unwrap().done += item.size;
            }
            return Ok(false);
        }
        if !matches!(item.what, What::File) {
            t.links.push((dst, item.what));
            return Ok(true);
        }
        let tmp = platform::temp_beside(&dst);
        let count: Arc<dyn Fn(u64) + Send + Sync> = if counts {
            self.counter()
        } else {
            let p = self.progress.clone();
            Arc::new(move |n| p.lock().unwrap().file_done += n)
        };
        let mut rd = Metered { inner: rd, count, cancel: self.cancel.clone() };
        let mut write = || -> io::Result<()> {
            let mut f = File::options().write(true).create_new(true).open(&tmp)?;
            io::copy(&mut rd, &mut f)?;
            if let Some(time) = item.time {
                let _ = f.set_modified(time);
            }
            #[cfg(unix)]
            if let Some(m) = item.mode.filter(|m| m & 0o777 != 0) {
                use std::os::unix::fs::PermissionsExt;
                // Only the plain rights: no setuid from an archive.
                let _ = f.set_permissions(std::fs::Permissions::from_mode(m & 0o777));
            }
            drop(f);
            std::fs::rename(&tmp, &dst)
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            self.broken(&dst, e)?;
            return Ok(false);
        }
        if let Some(z) = &t.zone {
            let _ = std::fs::write(stream(&dst), z);
        }
        Ok(true)
    }

    fn make_link(&mut self, t: &Target, path: &Path, what: &What) -> Res {
        let parent = path.parent().unwrap_or(t.dir);
        let target = match what {
            What::Symlink(l) => {
                // `normalize` stops at the root, so climbing too high still ends outside `dir`.
                let end = platform::normalize(&parent.join(l));
                if l.has_root() || l.is_absolute() || !end.starts_with(t.dir) || climbs(parent, t.dir, l) {
                    self.broken(path, format!("This link points outside the target directory: {}", l.display()))?;
                    return Ok(false);
                }
                l.clone()
            }
            What::Hard(n) => match t.place(n) {
                Place::At(r) => t.dir.join(r),
                Place::Other => {
                    self.broken(path, format!("This is another name of {n}; copy that file too"))?;
                    return Ok(false);
                }
                Place::Unsafe => {
                    self.broken(path, "This link points outside the target directory")?;
                    return Ok(false);
                }
            },
            _ => return Ok(true),
        };
        // Links made a moment ago could be in the way too.
        let through = |p: &Path| p.ancestors().take_while(|p| *p != t.dir).any(is_link);
        if through(parent) || (matches!(what, What::Hard(_)) && through(&target)) {
            self.broken(path, "A link is in the way of this file; it is not unpacked")?;
            return Ok(false);
        }
        let tmp = platform::temp_beside(path);
        let r = self.retry(path, |_| {
            if let What::Hard(_) = what {
                std::fs::hard_link(&target, &tmp).or_else(|_| std::fs::copy(&target, &tmp).map(drop))?;
            } else {
                platform::symlink(&target, &tmp, parent.join(&target).is_dir())?;
            }
            std::fs::rename(&tmp, path).inspect_err(|_| drop(std::fs::remove_file(&tmp)))
        })?;
        Ok(r.is_some())
    }
}

/// Does a relative link leave `dir` on its way, even if it comes back later?
fn climbs(parent: &Path, dir: &Path, link: &Path) -> bool {
    let mut depth = parent.strip_prefix(dir).map_or(0, |p| p.components().count()) as i64;
    link.components().any(|c| {
        depth += match c {
            std::path::Component::ParentDir => -1,
            std::path::Component::Normal(_) => 1,
            _ => 0,
        };
        depth < 0
    })
}

fn stream(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    s.into()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{leftovers, run};
    use super::super::{Answer, Kind};
    use super::*;
    use std::fs;

    fn tree(d: &Path) -> PathBuf {
        let a = d.join("adat");
        fs::create_dir_all(a.join("üres könyvtár")).unwrap();
        fs::create_dir_all(a.join("mély/mélyebb")).unwrap();
        fs::write(a.join("árvíztűrő.txt"), "tükörfúrógép\n".repeat(5000)).unwrap();
        fs::write(a.join("nulla"), "").unwrap();
        fs::write(a.join(format!("mély/mélyebb/{}.bin", "hosszú".repeat(18))), (0..200_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect::<Vec<_>>()).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        File::options().write(true).open(a.join("nulla")).unwrap().set_modified(old).unwrap();
        a
    }
    fn list(d: &Path) -> Vec<(String, Vec<u8>)> {
        let mut v = vec![];
        let mut stack = vec![d.to_path_buf()];
        while let Some(p) = stack.pop() {
            for e in fs::read_dir(&p).unwrap().flatten() {
                let n = e.path().strip_prefix(d).unwrap().to_string_lossy().replace('\\', "/");
                if e.path().is_dir() {
                    stack.push(e.path());
                    v.push((n, vec![]));
                } else {
                    v.push((n, fs::read(e.path()).unwrap()));
                }
            }
        }
        v.sort();
        v
    }

    #[test]
    fn round_trip_in_every_format() {
        for ext in ["zip", "7z", "tar", "tar.gz", "tgz"] {
            let d = tempfile::tempdir().unwrap();
            let a = tree(d.path());
            // The archive lies inside the packed directory: it must not pack itself.
            let z = a.join(format!("ki.{ext}"));
            let want = list(&a);
            assert!(run(Kind::Pack, vec![(a.clone(), z.clone())], &[]).is_empty(), "{ext}");
            let o = d.path().join("ki");
            assert!(run(Kind::Unpack, vec![(z.clone(), o.clone())], &[]).is_empty(), "{ext}");
            assert_eq!(list(&o.join("adat")), want, "{ext}");
            let t = fs::metadata(o.join("adat/nulla")).unwrap().modified().unwrap();
            assert_eq!(t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_000_000_000, "{ext}");
            assert_eq!(leftovers(&a) + leftovers(&o.join("adat")), 0);
            // A second time every file asks.
            let q = run(Kind::Unpack, vec![(z, o)], &[Answer::SkipAll]);
            assert!(matches!(q[..], [Ask::Exists { .. }]), "{ext}");
        }
    }

    #[test]
    fn hostile_names_stay_inside() {
        assert_eq!(safe_name("/etc/x", false), Some("etc/x".into()));
        assert_eq!(safe_name("a/../../x", false), None);
        assert_eq!(safe_name("a\\..\\x", true), None);
        let w = |s: &str| safe_name(s, true).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(w("C:\\win\\nul.txt"), Some("C_/win/_nul.txt".into()));
        assert_eq!(w("a:b/c. "), Some("a_b/c._".into()));
        assert_eq!(w("com1/x|y"), Some("_com1/x_y".into()));

        let d = tempfile::tempdir().unwrap();
        let z = d.path().join("rossz.zip");
        let mut w = zip::ZipWriter::new(File::create(&z).unwrap());
        for n in ["../ki.txt", "jo.txt"] {
            w.start_file(n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"x").unwrap();
        }
        w.finish().unwrap();
        let o = d.path().join("o");
        let q = run(Kind::Unpack, vec![(z, o.clone())], &[Answer::Skip]);
        assert!(matches!(q[..], [Ask::Broken { .. }]));
        assert!(o.join("jo.txt").exists() && !d.path().join("ki.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_lead_out() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("kint");
        fs::create_dir(&out).unwrap();
        let z = d.path().join("l.tar");
        let mut b = tar::Builder::new(File::create(&z).unwrap());
        let mut link = |n: &str, t: &Path| {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_mode(0o777);
            b.append_link(&mut h, n, t).unwrap();
        };
        link("abs", &out);
        link("rel", Path::new("../kint"));
        link("vissza", Path::new("../o/a.txt"));
        link("jo", Path::new("a.txt"));
        for n in ["abs/f", "rel/f", "a.txt"] {
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(0o4644);
            b.append_data(&mut h, n, &b"x"[..]).unwrap();
        }
        b.into_inner().unwrap();
        let o = d.path().join("o");
        run(Kind::Unpack, vec![(z, o.clone())], &[Answer::Skip; 9]);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        assert_eq!(fs::read_link(o.join("jo")).unwrap(), Path::new("a.txt"));
        assert!(!is_link(&o.join("abs")) && !is_link(&o.join("rel")) && !is_link(&o.join("vissza")));
    }

    #[test]
    fn damaged_and_foreign_files() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        for ext in ["zip", "7z", "tar.gz"] {
            let z = d.path().join(format!("a.{ext}"));
            run(Kind::Pack, vec![(a.clone(), z.clone())], &[]);
            let mut b = fs::read(&z).unwrap();
            let n = b.len();
            b[n / 3..n / 3 + 40].fill(0x55);
            fs::write(&z, b).unwrap();
            let o = d.path().join(format!("o-{ext}"));
            let q = run(Kind::Unpack, vec![(z, o.clone())], &[Answer::Skip; 20]);
            assert!(q.iter().any(|a| matches!(a, Ask::Broken { .. })), "{ext}");
            assert!(list(&o).iter().all(|f| !f.0.contains(".nc2-")), "{ext}");
        }
        let q = run(Kind::Unpack, vec![(a.join("árvíztűrő.txt"), d.path().join("x"))], &[Answer::Skip]);
        assert!(matches!(q[..], [Ask::Broken { .. }]));
        assert!(!d.path().join("x").exists());
    }

    /// Files without entries for their directories, hostile names, and hard links.
    #[test]
    fn lists_and_picks() {
        let d = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let z = d.path().join("a.zip");
        let mut w = zip::ZipWriter::new(File::create(&z).unwrap());
        for n in ["../ki.txt", "a/b/c.txt", "a/bb.txt", "/abs.txt"] {
            w.start_file(n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(n.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        let l = super::list(&z, &stop).unwrap();
        let names: Vec<&str> = l.items.iter().map(|i| &i.name[..]).collect();
        assert_eq!((names, l.refused), (vec!["a/b/c.txt", "a/bb.txt", "abs.txt"], 1));
        let extract = |a: &Path, picks: &[(&str, PathBuf)]| {
            let j = super::super::Job::extract(a.into(), picks.iter().map(|p| (p.0.into(), p.1.clone())).collect(), false);
            let mut n = 0;
            while j.asks.recv().is_ok() {
                n += 1;
                j.answers.send(Answer::Skip).unwrap();
            }
            n
        };
        // "a/b" is not a prefix of "a/bb.txt".
        assert_eq!(extract(&z, &[("a/b", d.path().join("o/új"))]), 0);
        assert_eq!(list(&d.path().join("o")), vec![("új".into(), vec![]), ("új/c.txt".into(), b"a/b/c.txt".to_vec())]);
        assert_eq!(extract(&z, &[("nincs", d.path().join("o/x"))]), 1);

        let t = d.path().join("h.tar");
        let mut b = tar::Builder::new(File::create(&t).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_size(1);
        h.set_mode(0o644);
        b.append_data(&mut h, "d/egy", &b"x"[..]).unwrap();
        h.set_size(0);
        h.set_entry_type(tar::EntryType::Link);
        b.append_link(&mut h, "d/két", "d/egy").unwrap();
        b.into_inner().unwrap();
        assert_eq!(extract(&t, &[("d", d.path().join("h/e"))]), 0);
        assert_eq!(fs::read(d.path().join("h/e/két")).unwrap(), b"x");
        assert_eq!(extract(&t, &[("d/két", d.path().join("h/két"))]), 1);

        // A cut tar.gz shows what is before the cut.
        let a = tree(d.path());
        let g = d.path().join("g.tar.gz");
        run(Kind::Pack, vec![(a, g.clone())], &[]);
        let bytes = fs::read(&g).unwrap();
        fs::write(&g, &bytes[..bytes.len() / 2]).unwrap();
        let l = super::list(&g, &stop).unwrap();
        assert!(l.damage.is_some() && !l.items.is_empty());
    }

    #[test]
    fn single_gz_and_old_names() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path().join("naplo.log.gz");
        let mut e = flate2::write::GzEncoder::new(File::create(&g).unwrap(), flate2::Compression::fast());
        e.write_all(b"sor\n").unwrap();
        e.finish().unwrap();
        run(Kind::Unpack, vec![(g, d.path().into())], &[]);
        assert_eq!(fs::read(d.path().join("naplo.log")).unwrap(), b"sor\n");
        assert_eq!(base_name("Mentés.TAR.GZ"), "Mentés");
        assert_eq!(base_name(".zip"), ".zip");
    }
}
