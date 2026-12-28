//! File viewer (F3) and quick view. Reads only the visible part, so file size does not matter.
use crate::cell::*;
use crate::key::{Key, K};
use crate::platform;
use crate::text::Enc;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Longer lines are broken, as in NC.
const MAX_LINE: usize = 4096;
const BLOCK: usize = 256 * 1024;

pub struct Viewer {
    pub path: PathBuf,
    file: File,
    len: u64,
    cache: (u64, Vec<u8>),
    top: u64,
    col: usize,
    pub wrap: bool,
    pub hex: bool,
    pub enc: Enc,
    pub needle: String,
    found: Option<(u64, u64)>,
    w: usize,
    h: usize,
    /// Holds an unpacked file; removed after `file` is closed.
    pub temp: Option<platform::TempDir>,
}

struct Line {
    chars: Vec<(char, u64)>,
    next: u64,
}

impl Viewer {
    pub fn open(path: &Path) -> io::Result<Viewer> {
        let m = std::fs::metadata(path)?;
        if !m.is_file() {
            return Err(io::Error::other("Not a regular file"));
        }
        let file = File::open(path)?;
        let mut v = Viewer {
            path: path.into(),
            file,
            len: m.len(),
            cache: (0, vec![]),
            top: 0,
            col: 0,
            wrap: false,
            hex: false,
            enc: Enc::Utf8,
            needle: String::new(),
            found: None,
            w: 80,
            h: 23,
            temp: None,
        };
        let len = v.len;
        let head = v.bytes(0, 65536);
        v.enc = Enc::detect(head, head.len() as u64 == len);
        Ok(v)
    }

    /// Up to `n` bytes at `off`. A read error shows as the end of the file.
    fn bytes(&mut self, off: u64, n: usize) -> &[u8] {
        let n = n.min(self.len.saturating_sub(off) as usize);
        let end = self.cache.0 + self.cache.1.len() as u64;
        if off < self.cache.0 || off + n as u64 > end {
            let start = off.saturating_sub(BLOCK as u64 / 4);
            let mut buf = Vec::new();
            let want = (BLOCK + n) as u64;
            let r = self.file.seek(SeekFrom::Start(start)).and_then(|_| (&self.file).take(want).read_to_end(&mut buf));
            if r.is_err() {
                buf.clear();
            }
            self.cache = (start, buf);
        }
        let b = &self.cache.1;
        let i = ((off - self.cache.0) as usize).min(b.len());
        &b[i..(i + n).min(b.len())]
    }

    /// Lays out one screen line starting at `off`.
    fn line(&mut self, off: u64) -> Line {
        let limit = if self.wrap { self.w.max(1) as i32 } else { i32::MAX };
        let enc = self.enc;
        let b = self.bytes(off, MAX_LINE + 4);
        let (mut i, mut x) = (0, 0);
        let mut chars = vec![];
        while i < b.len() && i < MAX_LINE {
            let (c, n) = enc.decode(&b[i..]);
            let at = off + i as u64;
            if c == '\n' {
                i += n;
                break;
            }
            if c == '\r' && b.len() > i + n && enc.decode(&b[i + n..]).0 == '\n' {
                i += n;
                continue;
            }
            if c == '\u{feff}' && at == 0 {
                i += n;
                continue;
            }
            let (c, cw) = if c == '\t' { (' ', 8 - x % 8) } else { printable(c) };
            if x + cw > limit && x > 0 {
                break;
            }
            for _ in 0..if b[i] == b'\t' { cw } else { (cw > 0) as i32 } {
                chars.push((c, at));
            }
            x += cw;
            i += n;
        }
        Line { chars, next: off + i as u64 }
    }

    fn prev(&mut self, off: u64) -> u64 {
        if self.hex {
            return off.saturating_sub(16);
        }
        if off == 0 {
            return 0;
        }
        let enc = self.enc;
        let u = enc.unit() as u64;
        let from = (off.saturating_sub(65536)) / u * u;
        let b = self.bytes(from, (off - from) as usize);
        // Skip the line end just before `off`, then look for the one before that.
        let mut start = from;
        let mut i = b.len().saturating_sub(2 * u as usize);
        loop {
            if b.len() >= i + u as usize && i as u64 + from + u < off && enc.decode(&b[i..]).0 == '\n' {
                start = from + i as u64 + u;
                break;
            }
            if i < u as usize {
                break;
            }
            i -= u as usize;
        }
        if start == from && from > 0 && enc == Enc::Utf8 {
            start += b.iter().take(3).take_while(|c| **c & 0xc0 == 0x80).count() as u64;
        }
        loop {
            let n = self.line(start).next;
            if n >= off || n <= start {
                return start;
            }
            start = n;
        }
    }

    fn down(&mut self) {
        let next = if self.hex { self.top + 16 } else { self.line(self.top).next };
        if next < self.len {
            self.top = next;
        }
    }

    fn end(&mut self) {
        let mut t = if self.hex { self.len.div_ceil(16) * 16 } else { self.len };
        for _ in 0..self.h {
            t = self.prev(t);
        }
        self.top = t;
    }

    pub fn key(&mut self, key: Key) -> bool {
        match key.k {
            K::Up => self.top = self.prev(self.top),
            K::Down => {
                // Stop when the last line is on the screen.
                let mut t = self.top;
                for _ in 0..self.h {
                    t = if self.hex { t + 16 } else { self.line(t).next };
                }
                if t < self.len {
                    self.down();
                }
            }
            K::PgUp => (0..self.h).for_each(|_| self.top = self.prev(self.top)),
            K::PgDn | K::Char(' ') => (0..self.h).for_each(|_| {
                self.key(Key::plain(K::Down));
            }),
            K::Home => {
                self.top = 0;
                self.col = 0;
            }
            K::End => self.end(),
            K::Left => self.col = self.col.saturating_sub(if key.ctrl { 40 } else { 8 }),
            K::Right if !self.wrap && !self.hex => self.col += if key.ctrl { 40 } else { 8 },
            K::F(2) => {
                self.wrap = !self.wrap;
                self.col = 0;
            }
            K::F(4) => {
                self.hex = !self.hex;
                self.top = if self.hex { self.top / 16 * 16 } else { self.realign() };
            }
            K::F(8) => {
                self.enc = self.enc.next();
                self.top = self.realign();
                self.found = None;
            }
            _ => return false,
        }
        true
    }

    /// Start of the line that holds `top`.
    fn realign(&mut self) -> u64 {
        if self.top == 0 {
            return 0;
        }
        let u = self.enc.unit() as u64;
        let t = (self.top / u * u + u).min(self.len);
        self.prev(t)
    }

    /// Finds the next match without regard to case, from the last one on. False if there is none.
    pub fn search(&mut self) -> bool {
        let needle: Vec<char> = self.needle.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() {
            return false;
        }
        let mut at = self.found.map_or(self.top, |f| f.0 + self.enc.unit() as u64);
        let enc = self.enc;
        loop {
            let len = self.len;
            let b = self.bytes(at, BLOCK);
            let mut chars: Vec<(char, u64)> = vec![];
            let mut i = 0;
            // Leave an incomplete character for the next block.
            while i < b.len() && (i + 4 <= b.len() || at + b.len() as u64 == len) {
                let (c, n) = enc.decode(&b[i..]);
                for l in c.to_lowercase() {
                    chars.push((l, at + i as u64));
                }
                i += n;
            }
            let end = at + i as u64;
            if let Some(p) = chars.windows(needle.len()).position(|w| w.iter().zip(&needle).all(|(a, b)| a.0 == *b)) {
                let stop = chars.get(p + needle.len()).map_or(end, |c| c.1);
                self.found = Some((chars[p].1, stop));
                self.top = if self.hex {
                    chars[p].1 / 16 * 16
                } else {
                    self.top = chars[p].1;
                    let t = self.realign();
                    let l = self.line(t);
                    let x = l.chars.iter().position(|c| c.1 >= chars[p].1).unwrap_or(0);
                    self.col = if x + needle.len() > self.w { x.saturating_sub(self.w / 2) } else { 0 };
                    t
                };
                return true;
            }
            if end >= self.len || i == 0 {
                return false;
            }
            let back = needle.len().min(chars.len() - 1);
            at = chars[chars.len() - back].1.max(at + 1);
        }
    }

    pub fn draw(&mut self, b: &mut Buf, r: Rect, attr: u8) {
        self.w = r.w.max(1) as usize;
        self.h = r.h.max(1) as usize;
        b.fill(r, ' ', attr);
        let mut off = self.top;
        for y in r.y..r.y + r.h {
            if off >= self.len {
                break;
            }
            let hit = |o: u64, f: Option<(u64, u64)>| f.is_some_and(|(a, z)| o >= a && o < z);
            if self.hex {
                let enc = if self.enc.unit() == 1 && self.enc != Enc::Utf8 { self.enc } else { Enc::Cp437 };
                let row = self.bytes(off, 16).to_vec();
                b.text(r.x, y, r.w, &format!("{off:010X}:"), attr);
                for (i, v) in row.iter().enumerate() {
                    let at = if hit(off + i as u64, self.found) { 0x30 } else { attr };
                    let x = 12 + i as i32 * 3 + (i >= 8) as i32 * 2;
                    b.text(r.x + x, y, r.w - x, &format!("{v:02X}"), at);
                    if 64 + (i as i32) < r.w {
                        b.put(r.x + 64 + i as i32, y, printable(enc.decode(&[*v]).0).0, at);
                    }
                }
                off += 16;
                continue;
            }
            let l = self.line(off);
            let mut x = 0;
            for (c, o) in l.chars.iter().skip(self.col) {
                let w = printable(*c).1;
                if x + w > r.w {
                    break;
                }
                let at = if hit(*o, self.found) { 0x30 } else { attr };
                b.put(r.x + x, y, *c, at);
                if w == 2 {
                    b.put(r.x + x + 1, y, '\0', at);
                }
                x += w;
            }
            if l.next <= off {
                break;
            }
            off = l.next;
        }
    }

    pub fn status(&mut self) -> String {
        let mut end = self.top;
        for _ in 0..self.h {
            end = if self.hex { end + 16 } else { self.line(end).next };
        }
        let pct = if self.len == 0 { 100 } else { (end.min(self.len) as u128 * 100 / self.len as u128) as u64 };
        format!("{}  Col {}  {} bytes  {pct:>3}%", self.enc.name(), self.col, commas(self.len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(data: &[u8], w: i32, h: i32) -> (tempfile::TempDir, Viewer, Buf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, data).unwrap();
        let mut v = Viewer::open(&p).unwrap();
        let mut b = Buf::new(w, h);
        v.draw(&mut b, Rect::new(0, 0, w, h), 0x1B);
        (d, v, b)
    }
    fn row(v: &mut Viewer, b: &mut Buf) -> String {
        v.draw(b, Rect::new(0, 0, b.w, b.h), 0x1B);
        b.row(0).trim_end().to_string()
    }

    #[test]
    fn scrolls_both_ways() {
        let text: String = (0..5000).map(|i| format!("line {i}\r\n")).collect();
        let (_d, mut v, mut b) = view(text.as_bytes(), 20, 5);
        v.key(Key::plain(K::End));
        assert_eq!(row(&mut v, &mut b), "line 4995");
        for _ in 0..4995 {
            v.key(Key::plain(K::Up));
        }
        assert_eq!((v.top, row(&mut v, &mut b)), (0, "line 0".into()));
        v.key(Key::plain(K::PgDn));
        assert_eq!(row(&mut v, &mut b), "line 5");
    }

    #[test]
    fn wraps_and_goes_back() {
        let (_d, mut v, mut b) = view(b"abcdefghij\n\nxy\n", 4, 2);
        v.key(Key::plain(K::F(2)));
        let mut seen = vec![row(&mut v, &mut b)];
        for _ in 0..4 {
            v.down();
            seen.push(row(&mut v, &mut b));
        }
        assert_eq!(seen, ["abcd", "efgh", "ij", "", "xy"]);
        for want in ["", "ij", "efgh", "abcd"] {
            v.key(Key::plain(K::Up));
            assert_eq!(row(&mut v, &mut b), want);
        }
    }

    #[test]
    fn searches_across_blocks() {
        let mut t = "ő\n".repeat(150_000);
        t.push_str("itt van az ÁRVÍZ szó\nvége\n");
        let (_d, mut v, mut b) = view(t.as_bytes(), 30, 3);
        v.needle = "árvíz".into();
        assert!(v.search());
        assert_eq!(row(&mut v, &mut b), "itt van az ÁRVÍZ szó");
        assert_eq!(b.get(11, 0).bg, Color::Idx(3));
        assert_eq!(b.get(16, 0).bg, Color::Idx(1));
        assert!(!v.search());
    }

    #[test]
    fn utf16_and_empty() {
        let mut d = vec![0xff, 0xfe];
        d.extend("egy\r\nkettő\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        let (_d, mut v, mut b) = view(&d, 20, 1);
        assert_eq!(row(&mut v, &mut b), "egy");
        v.key(Key::plain(K::Down));
        assert_eq!(row(&mut v, &mut b), "kettő");
        v.key(Key::plain(K::Up));
        assert_eq!(row(&mut v, &mut b), "egy");
        let (_d, mut v, _) = view(b"", 20, 2);
        for k in [K::Down, K::End, K::Up, K::F(4), K::PgDn] {
            v.key(Key::plain(k));
        }
        assert!(v.status().contains("100%"));
    }
}
