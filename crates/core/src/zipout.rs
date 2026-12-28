//! Writes ZIP files from data that is already compressed, which lets many threads do that work.
use std::io::{self, Seek, SeekFrom, Write};
use std::time::SystemTime;

const MAX32: u64 = 0xffff_ffff;

struct Entry {
    name: Vec<u8>,
    attr: u32,
    time: u32,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    at: u64,
}

pub struct ZipOut<W: Write + Seek> {
    out: W,
    pos: u64,
    list: Vec<Entry>,
    /// Checksum of the entry that is being written in pieces, and whether it has 64-bit sizes.
    open: Option<(crc32fast::Hasher, bool)>,
}

/// Date and time as DOS stored them: local time in steps of two seconds, from 1980 to 2107.
fn dos_time(t: Option<SystemTime>) -> u32 {
    use chrono::{Datelike, Timelike};
    const FIRST: u32 = 1 << 21 | 1 << 16;
    let Some(t) = t else { return FIRST };
    let t = chrono::DateTime::<chrono::Local>::from(t);
    if t.year() < 1980 {
        return FIRST;
    }
    if t.year() > 2107 {
        return 0xff9f_bf7d;
    }
    let date = (t.year() as u32 - 1980) << 9 | t.month() << 5 | t.day();
    date << 16 | t.hour() << 11 | t.minute() << 5 | (t.second() / 2)
}

fn u16s(v: &mut Vec<u8>, n: &[u16]) {
    n.iter().for_each(|n| v.extend(n.to_le_bytes()));
}
fn u32s(v: &mut Vec<u8>, n: &[u32]) {
    n.iter().for_each(|n| v.extend(n.to_le_bytes()));
}
fn u64s(v: &mut Vec<u8>, n: &[u64]) {
    n.iter().for_each(|n| v.extend(n.to_le_bytes()));
}

const UTF8: u16 = 0x800;

impl Entry {
    fn header(&self, wide: bool) -> Vec<u8> {
        let mut v = vec![];
        let small = |n: u64| if wide { MAX32 as u32 } else { n as u32 };
        u32s(&mut v, &[0x0403_4b50]);
        u16s(&mut v, &[if wide { 45 } else { 20 }, UTF8, self.method]);
        u32s(&mut v, &[self.time, self.crc, small(self.packed), small(self.size)]);
        u16s(&mut v, &[self.name.len() as u16, if wide { 20 } else { 0 }]);
        v.extend(&self.name);
        if wide {
            u16s(&mut v, &[1, 16]);
            u64s(&mut v, &[self.size, self.packed]);
        }
        v
    }

    fn directory(&self) -> Vec<u8> {
        // Only the values that do not fit go to the extra field, in this order.
        let wide: Vec<u64> = [self.size, self.packed, self.at].into_iter().filter(|n| *n >= MAX32).collect();
        let version = if wide.is_empty() { 20 } else { 45 };
        let small = |n: u64| n.min(MAX32) as u32;
        let mut v = vec![];
        u32s(&mut v, &[0x0201_4b50]);
        // Made on Unix: the attributes hold Unix rights.
        u16s(&mut v, &[3 << 8 | version, version, UTF8, self.method]);
        u32s(&mut v, &[self.time, self.crc, small(self.packed), small(self.size)]);
        let extra = if wide.is_empty() { 0 } else { 4 + 8 * wide.len() as u16 };
        u16s(&mut v, &[self.name.len() as u16, extra, 0, 0, 0]);
        u32s(&mut v, &[self.attr, small(self.at)]);
        v.extend(&self.name);
        if !wide.is_empty() {
            u16s(&mut v, &[1, 8 * wide.len() as u16]);
            u64s(&mut v, &wide);
        }
        v
    }
}

impl<W: Write + Seek> ZipOut<W> {
    pub fn new(out: W) -> ZipOut<W> {
        ZipOut { out, pos: 0, list: vec![], open: None }
    }

    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.pos += b.len() as u64;
        self.out.write_all(b)
    }

    fn entry(&self, name: &str, attr: u32, time: Option<SystemTime>, method: u16) -> io::Result<Entry> {
        if name.len() > 0xffff {
            return Err(io::Error::other("The name is too long for a ZIP file"));
        }
        let name = name.as_bytes().to_vec();
        Ok(Entry { name, attr, time: dos_time(time), method, crc: 0, packed: 0, size: 0, at: self.pos })
    }

    fn whole(&mut self, mut e: Entry, crc: u32, size: u64, data: &[u8]) -> io::Result<()> {
        (e.crc, e.size, e.packed) = (crc, size, data.len() as u64);
        self.put(&e.header(false))?;
        self.list.push(e);
        self.put(data)
    }

    pub fn dir(&mut self, name: &str, mode: u32, time: Option<SystemTime>) -> io::Result<()> {
        let e = self.entry(&format!("{name}/"), (0o040000 | mode) << 16 | 0x10, time, 0)?;
        self.whole(e, 0, 0, &[])
    }

    pub fn link(&mut self, name: &str, target: &str, time: Option<SystemTime>) -> io::Result<()> {
        let e = self.entry(name, 0o120777 << 16, time, 0)?;
        let t = target.as_bytes();
        self.whole(e, crc32fast::hash(t), t.len() as u64, t)
    }

    /// A small file in one piece. `size` and `crc` belong to the original content.
    #[allow(clippy::too_many_arguments)]
    pub fn file(
        &mut self,
        name: &str,
        mode: u32,
        time: Option<SystemTime>,
        deflated: bool,
        crc: u32,
        size: u64,
        data: &[u8],
    ) -> io::Result<()> {
        let e = self.entry(name, (0o100000 | mode) << 16, time, if deflated { 8 } else { 0 })?;
        self.whole(e, crc, size, data)
    }

    /// Begins a deflated file that comes in pieces.
    pub fn start(&mut self, name: &str, mode: u32, time: Option<SystemTime>, size: u64) -> io::Result<()> {
        let e = self.entry(name, (0o100000 | mode) << 16, time, 8)?;
        // Some room below 4 GB: data that does not compress grows a little.
        let wide = size >= 0xf000_0000;
        self.put(&e.header(wide))?;
        self.list.push(e);
        self.open = Some((crc32fast::Hasher::new(), wide));
        Ok(())
    }

    pub fn add(&mut self, crc: u32, size: u64, data: &[u8]) -> io::Result<()> {
        if let (Some((h, _)), Some(e)) = (&mut self.open, self.list.last_mut()) {
            h.combine(&crc32fast::Hasher::new_with_initial_len(crc, size));
            e.size += size;
            e.packed += data.len() as u64;
        }
        self.put(data)
    }

    /// Writes the sizes, now known, into the header.
    pub fn end(&mut self) -> io::Result<()> {
        let (Some((h, wide)), Some(e)) = (self.open.take(), self.list.last_mut()) else { return Ok(()) };
        e.crc = h.finalize();
        self.out.seek(SeekFrom::Start(e.at))?;
        self.out.write_all(&e.header(wide))?;
        self.out.seek(SeekFrom::Start(self.pos)).map(drop)
    }

    pub fn finish(mut self) -> io::Result<W> {
        let at = self.pos;
        for e in std::mem::take(&mut self.list) {
            self.put(&e.directory())?;
            self.list.push(e);
        }
        let (count, size, end) = (self.list.len() as u64, self.pos - at, self.pos);
        let mut v = vec![];
        if count >= 0xffff || at >= MAX32 || size >= MAX32 {
            u32s(&mut v, &[0x0606_4b50]);
            u64s(&mut v, &[44]);
            u16s(&mut v, &[3 << 8 | 45, 45]);
            u32s(&mut v, &[0, 0]);
            u64s(&mut v, &[count, count, size, at]);
            u32s(&mut v, &[0x0706_4b50, 0]);
            u64s(&mut v, &[end]);
            u32s(&mut v, &[1]);
        }
        let n = count.min(0xffff) as u16;
        u32s(&mut v, &[0x0605_4b50]);
        u16s(&mut v, &[0, 0, n, n]);
        u32s(&mut v, &[size.min(MAX32) as u32, at.min(MAX32) as u32]);
        u16s(&mut v, &[0]);
        self.put(&v)?;
        Ok(self.out)
    }
}
