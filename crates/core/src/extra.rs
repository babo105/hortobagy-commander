//! Trash, attributes, splitting, joining and checksums. A part of the job worker.
use super::archive::Metered;
use super::{exists, Renamed, Res, Stop, Worker};
use crate::{platform, remote, safe, vfs};
use crate::pool::{cores, Pool};
use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Changes of attributes: only what the user has touched.
#[derive(Clone, Copy, Default)]
pub struct Attrs {
    pub set: u32,
    pub clear: u32,
    pub time: Option<SystemTime>,
    /// Everything in the directories too.
    pub deep: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hash {
    Sha256,
    Sha512,
    Blake3,
    Sha1,
    Md5,
    Crc32,
}

impl Hash {
    /// The kind of a checksum file, by its name.
    pub fn of_name(name: &str) -> Option<Hash> {
        let ext = name.rsplit_once('.')?.1.to_lowercase();
        Some(match &ext[..] {
            "sha256" => Hash::Sha256,
            "sha512" => Hash::Sha512,
            "b3" => Hash::Blake3,
            "sha1" => Hash::Sha1,
            "md5" => Hash::Md5,
            "sfv" => Hash::Crc32,
            _ => return None,
        })
    }

    fn of(self, r: &mut dyn Read) -> io::Result<String> {
        fn feed(r: &mut dyn Read, mut f: impl FnMut(&[u8])) -> io::Result<()> {
            let mut b = vec![0; 1 << 20];
            loop {
                match r.read(&mut b) {
                    Ok(0) => return Ok(()),
                    Ok(n) => f(&b[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        fn hex(b: &[u8]) -> String {
            b.iter().map(|b| format!("{b:02x}")).collect()
        }
        fn digest<D: sha2::Digest>(r: &mut dyn Read) -> io::Result<String> {
            let mut d = D::new();
            feed(r, |b| d.update(b))?;
            Ok(hex(&d.finalize()))
        }
        match self {
            Hash::Sha256 => digest::<sha2::Sha256>(r),
            Hash::Sha512 => digest::<sha2::Sha512>(r),
            Hash::Sha1 => digest::<sha1::Sha1>(r),
            Hash::Md5 => digest::<md5::Md5>(r),
            Hash::Blake3 => {
                let mut h = blake3::Hasher::new();
                feed(r, |b| {
                    h.update(b);
                })?;
                Ok(h.finalize().to_hex().to_string())
            }
            Hash::Crc32 => {
                let mut h = crc32fast::Hasher::new();
                feed(r, |b| h.update(b))?;
                Ok(format!("{:08X}", h.finalize()))
            }
        }
    }

    fn line(self, name: &str, sum: &str) -> String {
        if self == Hash::Crc32 {
            return format!("{name} {sum}\n");
        }
        // GNU marks a name with such characters by a backslash at the start of the line.
        if name.contains(['\\', '\n', '\r']) {
            let name = name.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r");
            return format!("\\{sum}  {name}\n");
        }
        format!("{sum}  {name}\n")
    }

    /// Checksum and name in a line of a checksum file. `None`: a comment or something else.
    fn parse(self, line: &str) -> Option<(String, String)> {
        let line = line.trim_end_matches('\r');
        if self == Hash::Crc32 {
            let (name, sum) = line.trim_end().rsplit_once(' ')?;
            let good = !line.starts_with(';') && sum.len() == 8 && sum.bytes().all(|b| b.is_ascii_hexdigit());
            return good.then(|| (sum.to_lowercase(), name.trim_end().to_string()));
        }
        let escaped = line.starts_with('\\');
        let (sum, name) = line.strip_prefix('\\').unwrap_or(line).split_once(' ')?;
        let len = match self {
            Hash::Sha512 => 128,
            Hash::Sha1 => 40,
            Hash::Md5 => 32,
            _ => 64,
        };
        if sum.len() != len || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut name = name.strip_prefix([' ', '*']).unwrap_or(name).to_string();
        if escaped {
            let (mut out, mut c) = (String::new(), name.chars());
            while let Some(x) = c.next() {
                out.push(match x {
                    '\\' => match c.next()? {
                        'n' => '\n',
                        'r' => '\r',
                        x => x,
                    },
                    x => x,
                });
            }
            name = out;
        }
        (!name.is_empty()).then(|| (sum.to_lowercase(), name))
    }
}

/// `1.44M`, `100m`, `4g` or plain bytes. A floppy disk holds 1,457,664 bytes, as every DOS user knows.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_uppercase();
    if s == "1.44M" {
        return Some(1_457_664);
    }
    let s = s.strip_suffix('B').unwrap_or(&s);
    let shift = match s.chars().last()? {
        'K' => 10,
        'M' => 20,
        'G' => 30,
        _ => 0,
    };
    let n = if shift > 0 { &s[..s.len() - 1] } else { s }.trim();
    if let Ok(n) = n.parse::<u64>() {
        return n.checked_shl(shift).filter(|x| x >> shift == n && *x > 0);
    }
    let n: f64 = n.parse().ok()?;
    let n = n * (1u64 << shift) as f64;
    (1.0..1e18).contains(&n).then_some(n as u64)
}

/// `film.avi.001`: the name without the number. Only the first part starts a join.
pub fn joined_name(name: &str) -> Option<&str> {
    name.strip_suffix(".001").filter(|n| !n.is_empty())
}

impl Worker {
    /// A temporary file that takes its real name at the end, when `write` says that it is good.
    fn write_new(&mut self, dst: &Path, write: impl FnOnce(&mut Self, &mut File) -> io::Result<bool>) -> Res {
        let tmp = platform::temp_beside(dst);
        let r = File::create_new(&tmp).and_then(|mut f| Ok((write(self, &mut f)?, f)));
        let r = r.and_then(|(ok, f)| {
            drop(f);
            if ok { std::fs::rename(&tmp, dst).map(|()| true) } else { Ok(false) }
        });
        if !matches!(r, Ok(true)) {
            let _ = std::fs::remove_file(&tmp);
        }
        match r {
            Ok(ok) => Ok(ok),
            Err(e) => {
                self.broken(dst, e)?;
                Ok(false)
            }
        }
    }

    fn source(&mut self, p: &Path) -> io::Result<Metered<File>> {
        Ok(Metered { inner: File::open(p)?, count: self.counter(), cancel: self.cancel.clone() })
    }

    fn show(&self, from: &Path, to: &Path, size: u64) {
        let mut g = self.progress.lock().unwrap();
        g.from = from.to_string_lossy().into_owned();
        g.to = to.to_string_lossy().into_owned();
        (g.file_done, g.file_total) = (0, size);
    }

    pub(super) fn rename_all(&mut self, dir: &Path, pairs: Vec<(OsString, OsString)>, done: &Renamed) -> Res {
        if remote::is(dir) && !self.reach(&[dir])? {
            return Ok(false);
        }
        self.progress.lock().unwrap().files_total = pairs.len() as u64;
        // Also one name in another case is an old name, where the system does not tell them apart.
        let low = |n: &OsString| n.to_string_lossy().to_lowercase();
        let old: HashSet<String> = pairs.iter().map(|p| low(&p.0)).collect();
        // Files that take the name of another one step aside first.
        let mut steps: Vec<(PathBuf, PathBuf, (OsString, OsString))> = vec![];
        let mut all = true;
        for (a, b) in pairs {
            let mut from = vfs::join(dir, &a);
            let to = vfs::join(dir, &b);
            if old.contains(&low(&b)) {
                let aside = vfs::temp_beside(&from);
                self.show(&from, &to, 0);
                match self.move_name(&from, &aside) {
                    Ok(true) => from = aside,
                    Ok(false) => {
                        all = false;
                        continue;
                    }
                    Err(Stop) => {
                        self.step_back(dir, steps);
                        return Err(Stop);
                    }
                }
            }
            steps.push((from, to, (a, b)));
        }
        // Those leave their old names before the others take them.
        steps.sort_by_key(|s| s.0 != vfs::join(dir, &s.2.0));
        while !steps.is_empty() {
            let (from, to, names) = steps.remove(0);
            self.show(&vfs::join(dir, &names.0), &to, 0);
            match self.move_name(&from, &to) {
                Ok(true) => done.lock().unwrap().push(names),
                Ok(false) => {
                    all = false;
                    self.step_back(dir, vec![(from, to, names)]);
                }
                Err(Stop) => {
                    steps.insert(0, (from, to, names));
                    self.step_back(dir, steps);
                    return Err(Stop);
                }
            }
            self.progress.lock().unwrap().files += 1;
        }
        Ok(all)
    }

    fn move_name(&mut self, from: &Path, to: &Path) -> Res {
        let r = self.retry(from, |_| {
            let taken = exists(to) || !vfs::rename(from, to, false)?;
            if taken { Err(io::Error::other(format!("{} exists already", to.display()))) } else { Ok(()) }
        });
        Ok(r?.is_some())
    }

    /// Files that stepped aside get their old names again.
    fn step_back(&self, dir: &Path, steps: Vec<(PathBuf, PathBuf, (OsString, OsString))>) {
        for (from, _, (a, _)) in steps {
            let home = vfs::join(dir, &a);
            if from != home {
                let mut other = a.clone();
                other.push(".old");
                let home = if exists(&home) { vfs::join(dir, &other) } else { home };
                let _ = vfs::rename(&from, &home, false);
            }
        }
    }

    pub(super) fn throw_away(&mut self, paths: &[PathBuf]) -> Res {
        self.progress.lock().unwrap().files_total = paths.len() as u64;
        let mut all = true;
        for p in paths {
            self.show(p, Path::new(""), 0);
            if safe::in_use(p) {
                all = self.refuse(p, super::IN_USE)?;
                continue;
            }
            all &= self.retry(p, |_| platform::trash(p))?.is_some();
            self.progress.lock().unwrap().files += 1;
        }
        Ok(all)
    }

    pub(super) fn set_attrs(&mut self, p: &Path, a: Attrs) -> Res {
        self.check()?;
        // A link has no rights of its own; its target may be anywhere.
        if vfs::lstat(p).is_ok_and(|m| m.link) {
            return Ok(true);
        }
        self.show(p, Path::new(""), 0);
        let dir = vfs::is_dir(p);
        let change = |w: &mut Worker, set: u32, clear: u32| {
            w.retry(p, |_| {
                let old = vfs::attrs(p)?;
                let new = old & !clear | set;
                if new == old { Ok(()) } else { vfs::set_attrs(p, new) }
            })
            .map(|r| r.is_some())
        };
        // A right is given before going into a directory and taken away after it.
        let mut all = change(self, a.set, 0)?;
        if dir && a.deep {
            let list = self.retry(p, |_| vfs::read_dir(p))?;
            all &= list.is_some();
            for (n, _) in list.unwrap_or_default() {
                all &= self.set_attrs(&vfs::join(p, n), a)?;
            }
        }
        if let Some(t) = a.time {
            all &= self.retry(p, |_| vfs::set_time(p, t))?.is_some();
        }
        all &= change(self, 0, a.clear)?;
        self.progress.lock().unwrap().files += 1;
        Ok(all)
    }

    /// Cuts a file into `name.001`, `name.002` ..., with the size and the CRC in `name.crc`.
    pub(super) fn split(&mut self, src: &Path, dir: &Path, part: u64) -> Res {
        let Some(m) = self.retry(src, |_| std::fs::metadata(src))? else { return Ok(false) };
        let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let count = m.len().div_ceil(part);
        if !m.is_file() || count < 2 {
            self.broken(src, "The file is not larger than one part")?;
            return Ok(false);
        }
        if count > 999 {
            self.broken(src, format!("This would make {count} parts; at most 999 are possible"))?;
            return Ok(false);
        }
        if self.retry(dir, |_| std::fs::create_dir_all(dir))?.is_none() {
            return Ok(false);
        }
        {
            let mut g = self.progress.lock().unwrap();
            (g.total, g.files_total) = (m.len(), count);
        }
        let mut rd = match self.source(src) {
            Ok(r) => r,
            Err(e) => {
                self.broken(src, e)?;
                return Ok(false);
            }
        };
        let mut crc = crc32fast::Hasher::new();
        let mut made = vec![];
        let mut go = |w: &mut Worker| -> Res {
            for i in 1..=count {
                let dst = dir.join(format!("{name}.{i:03}"));
                let size = part.min(m.len() - (i - 1) * part);
                if exists(&dst) && !w.may_replace(src, &dst, size, m.modified().ok())? {
                    return Ok(false);
                }
                w.show(src, &dst, size);
                let ok = w.write_new(&dst, |_, f| {
                    let mut out = Summed { out: f, crc: &mut crc };
                    let n = io::copy(&mut (&mut rd).take(size), &mut out)?;
                    if n < size { Err(io::Error::other("The file became shorter while it was being read")) } else { Ok(true) }
                })?;
                if !ok {
                    return Ok(false);
                }
                made.push(dst);
                w.progress.lock().unwrap().files += 1;
            }
            Ok(true)
        };
        let r = go(self);
        if !matches!(r, Ok(true)) {
            // Some of the parts are of no use alone.
            made.iter().for_each(|p| drop(std::fs::remove_file(p)));
            return r;
        }
        let text = format!("filename={name}\r\nsize={}\r\ncrc32={:08X}\r\n", m.len(), crc.finalize());
        let note = dir.join(format!("{name}.crc"));
        if exists(&note) && !self.may_replace(src, &note, text.len() as u64, None)? {
            return Ok(false);
        }
        self.write_new(&note, |_, f| f.write_all(text.as_bytes()).map(|()| true))
    }

    /// Joins `name.001`, `name.002` ... and compares the result with `name.crc`, if there is one.
    pub(super) fn join(&mut self, first: &Path, dst: &Path) -> Res {
        let stem = first.with_extension("");
        let part = |i: u32| {
            let mut p = stem.clone().into_os_string();
            p.push(format!(".{i:03}"));
            PathBuf::from(p)
        };
        let parts: Vec<(PathBuf, u64)> = (1..=999)
            .map(part)
            .map_while(|p| std::fs::metadata(&p).ok().filter(|m| m.is_file()).map(|m| (p, m.len())))
            .collect();
        let total = parts.iter().map(|p| p.1).sum();
        let mut note = stem.clone().into_os_string();
        note.push(".crc");
        let note = std::fs::read(note).ok().filter(|b| b.len() < 65536);
        let note = String::from_utf8_lossy(&note.unwrap_or_default()).into_owned();
        let value = |k: &str| {
            let mut l = note.lines().filter_map(|l| l.split_once('='));
            l.find(|l| l.0.trim().eq_ignore_ascii_case(k)).map(|l| l.1.trim().to_string())
        };
        if let Some(size) = value("size").and_then(|s| s.parse::<u64>().ok()).filter(|s| *s != total) {
            self.broken(first, format!("Parts are missing: they have {total} bytes together instead of {size}"))?;
            return Ok(false);
        }
        {
            let mut g = self.progress.lock().unwrap();
            (g.total, g.files_total) = (total, parts.len() as u64);
        }
        if let Some(d) = dst.parent() {
            if self.retry(d, |_| std::fs::create_dir_all(d))?.is_none() {
                return Ok(false);
            }
        }
        if exists(dst) && !self.may_replace(first, dst, total, None)? {
            return Ok(false);
        }
        let want = value("crc32").and_then(|s| u32::from_str_radix(&s, 16).ok());
        let ok = self.write_new(dst, |w, f| {
            let mut crc = crc32fast::Hasher::new();
            let mut out = BufWriter::with_capacity(1 << 20, Summed { out: f, crc: &mut crc });
            for (p, size) in &parts {
                w.show(p, dst, *size);
                io::copy(&mut w.source(p)?, &mut out)?;
                w.progress.lock().unwrap().files += 1;
            }
            out.flush()?;
            drop(out);
            if want.is_some_and(|c| c != crc.finalize()) {
                return Err(io::Error::other("The checksum is wrong: a part is damaged. The file was not made."));
            }
            Ok(true)
        })?;
        if ok {
            let checked = if want.is_some() { "The checksum is right." } else { "There was no .crc file to check it with." };
            self.report.lock().unwrap().extend([format!("{} parts were joined.", parts.len()), checked.into()]);
        }
        Ok(ok)
    }

    /// Hashes files on all cores; the results come in order. An error becomes `None` after asking.
    fn hash_all(&mut self, kind: Hash, files: &[PathBuf]) -> Result<Vec<Option<String>>, Stop> {
        let (count, cancel) = (self.counter_all(), self.cancel.clone());
        let hash = move |p: PathBuf| {
            let mut r = Metered { inner: File::open(p)?, count: count.clone(), cancel: cancel.clone() };
            kind.of(&mut r)
        };
        let hash = std::sync::Arc::new(hash);
        let h = hash.clone();
        let mut pool = Pool::new(cores().min(files.len().max(1)), move |p: PathBuf| h(p));
        let mut todo = files.iter();
        let mut sent = VecDeque::new();
        let mut out = vec![];
        loop {
            while pool.hungry() {
                let Some(p) = todo.next() else { break };
                sent.push_back(p);
                pool.push(p.clone());
            }
            let (Some(p), Some(r)) = (sent.pop_front(), pool.pop()) else { return Ok(out) };
            self.check()?;
            self.progress.lock().unwrap().from = p.to_string_lossy().into_owned();
            out.push(match r {
                Ok(s) => Some(s),
                Err(_) => self.retry(p, |_| hash(p.clone()))?,
            });
            self.progress.lock().unwrap().files += 1;
        }
    }

    /// Writes the checksums of files, and of everything in directories, to `dst`.
    pub(super) fn sums(&mut self, sources: &[PathBuf], dst: &Path) -> Res {
        let Some(kind) = Hash::of_name(&dst.to_string_lossy()) else {
            self.broken(dst, "Unknown kind of checksum file")?;
            return Ok(false);
        };
        let (mut nodes, mut all) = (vec![], true);
        for s in sources {
            let name = s.file_name().unwrap_or_default().to_string_lossy().into_owned();
            all &= self.collect(s, name, &[dst], &mut nodes)?;
        }
        nodes.retain(|n| n.meta.is_file());
        if exists(dst) && !self.may_replace(sources.first().map_or(dst, |p| p), dst, 0, None)? {
            return Ok(false);
        }
        self.progress.lock().unwrap().to = dst.to_string_lossy().into_owned();
        let files: Vec<PathBuf> = nodes.iter().map(|n| n.path.clone()).collect();
        let sums = self.hash_all(kind, &files)?;
        all &= sums.iter().all(Option::is_some);
        let text: String = nodes.iter().zip(sums).filter_map(|(n, s)| Some(kind.line(&n.name, &s?))).collect();
        Ok(self.write_new(dst, |_, f| f.write_all(text.as_bytes()).map(|()| true))? && all)
    }

    /// Compares files with a checksum file and reports the differences.
    pub(super) fn verify(&mut self, list: &Path) -> Res {
        let Some(kind) = Hash::of_name(&list.to_string_lossy()) else {
            self.broken(list, "This is not a checksum file (sha256, sha512, b3, sha1, md5, sfv)")?;
            return Ok(false);
        };
        let Some(text) = self.retry(list, |_| std::fs::read(list))? else { return Ok(false) };
        let text = String::from_utf8_lossy(&text).into_owned();
        let want: Vec<(String, String)> =
            text.trim_start_matches('\u{feff}').lines().filter_map(|l| kind.parse(l)).collect();
        if want.is_empty() {
            self.broken(list, "There are no checksums in this file")?;
            return Ok(false);
        }
        let dir = list.parent().unwrap_or(list);
        let path = |name: &str| dir.join(if cfg!(windows) { name.replace('/', "\\") } else { name.to_string() });
        let (mut files, mut missing) = (vec![], vec![]);
        for (sum, name) in &want {
            match std::fs::metadata(path(name)) {
                Ok(m) => {
                    let mut g = self.progress.lock().unwrap();
                    g.total += m.len();
                    g.files_total += 1;
                    files.push((path(name), sum, name));
                }
                Err(_) => missing.push(format!("MISSING  {name}")),
            }
        }
        let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
        let sums = self.hash_all(kind, &paths)?;
        let (mut good, mut bad) = (0, vec![]);
        for ((_, want, name), got) in files.iter().zip(sums) {
            match got {
                Some(g) if g.eq_ignore_ascii_case(want) => good += 1,
                Some(_) => bad.push(format!("WRONG    {name}")),
                None => bad.push(format!("ERROR    {name}")),
            }
        }
        let ok = bad.is_empty() && missing.is_empty();
        let mut r = self.report.lock().unwrap();
        r.push(match ok {
            true => format!("All {good} files are intact."),
            false => format!("{good} files are intact, {} are not, {} are missing.", bad.len(), missing.len()),
        });
        r.extend(bad);
        r.extend(missing);
        Ok(ok)
    }
}

/// Adds up the CRC of everything that goes through.
struct Summed<'a, W> {
    out: W,
    crc: &'a mut crc32fast::Hasher,
}

impl<W: Write> Write for Summed<'_, W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.out.write(b)?;
        self.crc.update(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{finish, leftovers};
    use super::super::{Answer, Ask, Job};
    use super::*;
    use std::fs;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1.44M"), Some(1_457_664));
        assert_eq!(parse_size(" 100 mb"), Some(100 << 20));
        assert_eq!(parse_size("1.5k"), Some(1536));
        assert_eq!(parse_size("700"), Some(700));
        for bad in ["", "0", "x", "-1", "M", "nan", "99999999999G"] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn splits_and_joins() {
        let d = tempfile::tempdir().unwrap();
        let (a, o) = (d.path().join("a.bin"), d.path().join("o"));
        let data: Vec<u8> = (0..250_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect();
        fs::write(&a, &data).unwrap();
        assert!(finish(Job::split(a, o.clone(), 100_000), &[]).is_empty());
        assert_eq!(fs::metadata(o.join("a.bin.003")).unwrap().len(), 50_000);
        let (first, back) = (o.join("a.bin.001"), d.path().join("back"));
        assert!(finish(Job::join(first.clone(), back.clone()), &[]).is_empty());
        assert!(fs::read(&back).unwrap() == data);
        // A changed part is noticed, and so is a missing one.
        fs::remove_file(&back).unwrap();
        fs::write(o.join("a.bin.002"), vec![0; 100_000]).unwrap();
        let q = finish(Job::join(first.clone(), back.clone()), &[Answer::Skip]);
        assert!(matches!(&q[..], [Ask::Broken { what, .. }] if what.contains("damaged")));
        fs::remove_file(o.join("a.bin.003")).unwrap();
        let q = finish(Job::join(first, back.clone()), &[Answer::Skip]);
        assert!(matches!(&q[..], [Ask::Broken { what, .. }] if what.contains("missing")));
        assert!(!back.exists());
        assert_eq!(leftovers(d.path()) + leftovers(&o), 0);
    }

    #[test]
    fn known_checksums() {
        let of = |h: Hash| h.of(&mut &b"abc"[..]).unwrap();
        assert_eq!(of(Hash::Sha256), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(of(Hash::Sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(of(Hash::Md5), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(of(Hash::Crc32), "352441C2");
        assert_eq!(of(Hash::Blake3), "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85");
        assert!(of(Hash::Sha512).starts_with("ddaf35a193617abacc417349ae204131"));
    }

    #[test]
    fn makes_and_verifies_checksums() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir_all(a.join("sub")).unwrap();
        for i in 0..20 {
            fs::write(a.join(format!("sub/f {i}")), format!("{i}")).unwrap();
        }
        for ext in ["sha256", "sha512", "b3", "sha1", "md5", "sfv"] {
            let l = d.path().join(format!("x.{ext}"));
            assert!(finish(Job::sums(vec![a.clone()], l.clone()), &[]).is_empty());
            let j = Job::verify(l.clone());
            let r = j.report.clone();
            assert!(finish(j, &[]).is_empty());
            assert_eq!(r.lock().unwrap()[..], ["All 20 files are intact."], "{ext}");
        }
        fs::write(a.join("sub/f 3"), "x").unwrap();
        fs::remove_file(a.join("sub/f 4")).unwrap();
        let j = Job::verify(d.path().join("x.b3"));
        let r = j.report.clone();
        finish(j, &[]);
        assert_eq!(r.lock().unwrap()[1..], ["WRONG    a/sub/f 3", "MISSING  a/sub/f 4"]);
        let odd = Hash::Sha256.line("a\\b\nc", &"0".repeat(64));
        assert_eq!(Hash::Sha256.parse(odd.trim_end()).unwrap().1, "a\\b\nc");
    }

    #[test]
    fn attributes_of_a_tree() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir(&a).unwrap();
        fs::write(a.join("f"), "x").unwrap();
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let bit = platform::ATTRS[if cfg!(windows) { 1 } else { 7 }].1;
        let c = Attrs { set: bit, clear: 0, time: Some(time), deep: true };
        assert!(finish(Job::attrs(vec![a.clone()], c), &[]).is_empty());
        for p in [a.clone(), a.join("f")] {
            assert_eq!(fs::metadata(&p).unwrap().modified().unwrap(), time);
            assert_ne!(platform::attrs(&p).unwrap() & bit, 0);
        }
        // Without the right to enter: it must go last.
        let all = platform::ATTRS.iter().fold(0, |m, x| m | x.1);
        assert!(finish(Job::attrs(vec![a.clone()], Attrs { clear: all, deep: true, ..c }), &[]).is_empty());
        assert_eq!(platform::attrs(&a).unwrap() & all & !bit, 0);
        assert!(finish(Job::attrs(vec![a.clone()], Attrs { set: platform::ATTRS[0].1, clear: 0, time: None, deep: false }), &[]).is_empty());
        platform::make_writable(&a).unwrap();
    }

    #[test]
    fn trash_takes_whole_directories() {
        let d = tempfile::tempdir().unwrap();
        #[cfg(all(unix, not(target_os = "macos")))]
        std::env::set_var("XDG_DATA_HOME", std::env::temp_dir().join("hc-test-data"));
        let a = d.path().join("hc-test-trash");
        fs::create_dir(&a).unwrap();
        fs::write(a.join("f"), "x").unwrap();
        assert!(finish(Job::trash(vec![a.clone()]), &[]).is_empty());
        assert!(!a.exists());
        let q = finish(Job::trash(vec![a]), &[Answer::Skip]);
        assert!(matches!(q[..], [Ask::Error { .. }]));
    }
}
