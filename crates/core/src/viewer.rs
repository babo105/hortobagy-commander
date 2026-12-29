//! File viewer (F3) and quick view. Reads only the visible part, so file size does not matter.
use crate::cell::*;
use crate::key::{Key, K};
use crate::platform;
use crate::syntax::{self, Kind, Scan};
use crate::text::Enc;
use crate::vfs::{self, Source};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Longer lines are broken, as in NC.
const MAX_LINE: usize = 4096;
const BLOCK: usize = 256 * 1024;

pub struct Viewer {
    pub path: PathBuf,
    file: Source,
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
    /// Colours of a source file.
    source: Option<Marks>,
    plain: bool,
    /// Holds an unpacked file; removed after `file` is closed.
    pub temp: Option<platform::TempDir>,
}

/// The state of the colours at some lines of the file, in order; the reading goes on from there.
struct Marks(Vec<(u64, Scan)>);

/// Distance of the kept places.
const STEP: u64 = 16 * 1024;
/// Further away the colours start anew, so that the end of a huge file appears at once.
const FAR: u64 = 4 << 20;

struct Line {
    chars: Vec<(char, u64)>,
    next: u64,
}

impl Viewer {
    pub fn open(path: &Path) -> io::Result<Viewer> {
        let (file, len) = vfs::source(path)?;
        Ok(Viewer::new(path, file, len))
    }

    /// Shows a text under the name of the file that it was made of.
    pub fn text(path: &Path, text: Vec<u8>) -> Viewer {
        let len = text.len() as u64;
        let mut v = Viewer::new(path, Box::new(io::Cursor::new(text)), len);
        v.source = None;
        v
    }

    fn new(path: &Path, file: Source, len: u64) -> Viewer {
        let mut v = Viewer {
            path: path.into(),
            file,
            len,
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
            source: None,
            plain: false,
            temp: None,
        };
        let len = v.len;
        let head = v.bytes(0, 65536);
        let enc = Enc::detect(head, head.len() as u64 == len);
        let first = String::from_utf8_lossy(&head[..head.len().min(200)]).into_owned();
        v.enc = enc;
        v.source = syntax::find(&path.file_name().unwrap_or_default().to_string_lossy(), &first).map(|s| Marks(vec![(0, s)]));
        v
    }

    /// Up to `n` bytes at `off`. A read error shows as the end of the file.
    fn bytes(&mut self, off: u64, n: usize) -> &[u8] {
        let n = n.min(self.len.saturating_sub(off) as usize);
        let end = self.cache.0 + self.cache.1.len() as u64;
        if off < self.cache.0 || off + n as u64 > end {
            let start = off.saturating_sub(BLOCK as u64 / 4);
            let mut buf = Vec::new();
            let want = (BLOCK + n) as u64;
            let r = self.file.seek(SeekFrom::Start(start)).and_then(|_| (&mut self.file).take(want).read_to_end(&mut buf));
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

    /// A line of the file without the breaks of the screen: its characters, its end and if it is complete.
    fn whole(&mut self, off: u64) -> (Vec<(char, u64)>, u64, bool) {
        let enc = self.enc;
        let b = self.bytes(off, MAX_LINE + 4);
        let (mut i, mut chars) = (0, Vec::with_capacity(80));
        while i < b.len() && i < MAX_LINE {
            let (c, n) = enc.decode(&b[i..]);
            if c == '\n' {
                return (chars, off + (i + n) as u64, true);
            }
            if c != '\r' && c != '\u{feff}' {
                chars.push((c, off + i as u64));
            }
            i += n;
        }
        let next = off + i as u64;
        (chars, next, next >= self.len)
    }

    /// The places where the colour changes, from the line of `from` until `to`.
    fn colors(&mut self, from: u64, to: u64) -> Vec<(u64, Kind)> {
        let mut out = vec![];
        let Some(mut marks) = self.source.take() else { return out };
        let i = marks.0.partition_point(|m| m.0 <= from) - 1;
        let (mut at, mut scan) = marks.0[i];
        if from - at > FAR {
            let fresh = marks.0[0].1;
            // The place found is the start of a line, so it can be kept.
            let mut t = from - FAR / 8;
            while t < from {
                let (_, next, end) = self.whole(t);
                t = next;
                if end || next == t {
                    break;
                }
            }
            (at, scan) = (t.min(from), fresh);
            marks.0.insert(i + 1, (at, scan));
        }
        while at < to && at < self.len {
            let (chars, next, end) = self.whole(at);
            if next <= at {
                break;
            }
            if next <= from {
                out.clear();
            }
            scan.line(&chars, end, &mut out);
            at = next;
            let k = marks.0.partition_point(|m| m.0 <= at);
            if at - marks.0[k - 1].0 >= STEP && marks.0.get(k).is_none_or(|m| m.0 - at >= STEP) {
                marks.0.insert(k, (at, scan));
            }
        }
        self.source = Some(marks);
        out
    }

    /// Label of F5.
    pub fn color_key(&self) -> &'static str {
        match &self.source {
            Some(_) if !self.hex => if self.plain { "Color" } else { "Plain" },
            _ => "",
        }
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
            K::F(5) if self.source.is_some() => self.plain = !self.plain,
            K::F(8) => {
                // Other characters, other colours.
                self.source.iter_mut().for_each(|m| m.0.truncate(1));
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
        let mut colors = vec![];
        if !self.hex && !self.plain && self.source.is_some() {
            let mut end = off;
            for _ in 0..self.h {
                end = self.line(end).next;
            }
            colors = self.colors(off, end);
        }
        let mut mark = 0;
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
                while colors.get(mark).is_some_and(|m| m.0 <= *o) {
                    mark += 1;
                }
                let own = if mark > 0 { attr & 0xf0 | colors[mark - 1].1.color(&b.colors) } else { attr };
                let at = if hit(*o, self.found) { 0x30 } else { own };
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
        let lang = self.source.as_ref().filter(|_| !self.hex && !self.plain).map(|m| format!("{}  ", m.0[0].1.name()));
        format!("{}{}  Col {}  {} bytes  {pct:>3}%", lang.unwrap_or_default(), self.enc.name(), self.col, commas(self.len))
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

    /// The colours do not depend on the way that led to a place.
    #[test]
    fn source_colors() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.pas");
        let mut s = String::from("begin { a\n");
        (0..400_000).for_each(|i| s += &format!("line {i} 'x\n"));
        s += "} end; begin\n";
        std::fs::write(&p, &s).unwrap();
        let color = |v: &mut Viewer, b: &mut Buf, x: i32, y: i32| {
            v.draw(b, Rect::new(0, 0, b.w, b.h), 0x1B);
            b.get(x, y).fg
        };
        let mut b = Buf::new(20, 4);
        let mut v = Viewer::open(&p).unwrap();
        assert_eq!([(0, 0), (6, 0), (0, 1)].map(|(x, y)| color(&mut v, &mut b, x, y)), [15, 7, 7].map(Color::Idx));
        assert!(v.status().starts_with("Pascal"));
        for _ in 0..300 {
            v.key(Key::plain(K::PgDn));
            assert_eq!(color(&mut v, &mut b, 0, 0), Color::Idx(7));
        }
        // Less than 4 MB further: the comment is still known, also with broken lines.
        v.top = 3 << 20;
        v.top = v.realign();
        assert_eq!(color(&mut v, &mut b, 0, 0), Color::Idx(7));
        v.key(Key::plain(K::F(2)));
        let mut small = Buf::new(4, 4);
        color(&mut v, &mut small, 0, 0);
        v.down();
        assert_eq!(color(&mut v, &mut small, 0, 0), Color::Idx(7));
        // The end appears at once, although the start of the comment is far.
        let mut w = Viewer::open(&p).unwrap();
        color(&mut w, &mut b, 0, 0);
        w.key(Key::plain(K::End));
        assert_eq!(color(&mut w, &mut b, 2, 3), Color::Idx(15));
        w.key(Key::plain(K::F(5)));
        assert_eq!((color(&mut w, &mut b, 2, 3), w.color_key()), (Color::Idx(11), "Color"));
    }
}
