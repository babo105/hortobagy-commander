//! Hex editor. It writes over bytes and never changes the length, so files of any size can be edited.
use crate::cell::*;
use crate::key::{Key, Mouse, K};
use crate::panel::{stamp, Stamp};
use crate::text::Enc;
use crate::vfs::{self, Source};
use crate::window::{Question, Window, Wish};
use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const BLOCK: usize = 256 * 1024;

pub struct HexEdit {
    path: PathBuf,
    file: Source,
    len: u64,
    stamp: Option<Stamp>,
    cache: (u64, Vec<u8>),
    /// Changed bytes, until they are saved.
    new: BTreeMap<u64, u8>,
    /// Place and earlier change of each step.
    undo: Vec<(u64, Option<u8>)>,
    cur: u64,
    /// The second digit of the byte comes next.
    low: bool,
    /// The cursor is among the characters.
    text: bool,
    enc: Enc,
    top: u64,
    rows: u64,
    needle: String,
    asked: Asked,
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Goto,
    Search,
    Leave,
    Overwrite,
}

/// `1A 2B` or `1a2b`: bytes; anything else, or something in quotes, is text.
fn bytes_of(s: &str, enc: Enc) -> Option<Vec<u8>> {
    let t = s.trim();
    if let Some(q) = t.strip_prefix('"') {
        return enc.encode(q.strip_suffix('"').unwrap_or(q));
    }
    let d: Vec<u8> = t.bytes().filter(|c| *c != b' ').collect();
    if d.len() >= 2 && d.len().is_multiple_of(2) && d.iter().all(u8::is_ascii_hexdigit) {
        let v = |c: u8| (c as char).to_digit(16).unwrap() as u8;
        return Some(d.chunks(2).map(|c| v(c[0]) << 4 | v(c[1])).collect());
    }
    enc.encode(s)
}

/// `0x1F`, `1Fh` and numbers with letters are hexadecimal; `50%` is a part of the file.
fn place(s: &str, len: u64) -> Option<u64> {
    let t = s.trim().replace([' ', ','], "").to_lowercase();
    if let Some(p) = t.strip_suffix('%') {
        return Some((len as u128 * p.parse::<u8>().ok()?.min(100) as u128 / 100) as u64);
    }
    if let Some(h) = t.strip_prefix("0x").or(t.strip_prefix('$')).or(t.strip_suffix('h')) {
        return u64::from_str_radix(h, 16).ok();
    }
    t.parse().ok().or_else(|| u64::from_str_radix(&t, 16).ok())
}

impl HexEdit {
    pub fn open(p: &Path) -> io::Result<HexEdit> {
        let (file, len) = vfs::source(p)?;
        if len == 0 {
            return Err(io::Error::other("The file is empty"));
        }
        Ok(HexEdit {
            path: p.into(),
            file,
            len,
            stamp: stamp(p),
            cache: (0, vec![]),
            new: BTreeMap::new(),
            undo: vec![],
            cur: 0,
            low: false,
            text: false,
            enc: Enc::Cp1250,
            top: 0,
            rows: 1,
            needle: String::new(),
            asked: Asked::Goto,
        })
    }

    /// Bytes with the changes in them.
    fn bytes(&mut self, off: u64, n: usize) -> Vec<u8> {
        let n = n.min(self.len.saturating_sub(off) as usize);
        let end = off + n as u64;
        if off < self.cache.0 || end > self.cache.0 + self.cache.1.len() as u64 {
            let start = off.saturating_sub(BLOCK as u64 / 4);
            let mut b = vec![];
            let want = (BLOCK + n) as u64;
            // What cannot be read is missing from the screen.
            let _ = self.file.seek(SeekFrom::Start(start)).and_then(|_| (&mut self.file).take(want).read_to_end(&mut b));
            self.cache = (start, b);
        }
        let from = ((off - self.cache.0) as usize).min(self.cache.1.len());
        let mut v = self.cache.1[from..(from + n).min(self.cache.1.len())].to_vec();
        for (o, b) in self.new.range(off..end) {
            if let Some(x) = v.get_mut((o - off) as usize) {
                *x = *b;
            }
        }
        v
    }

    fn set(&mut self, off: u64, b: u8) {
        self.undo.push((off, self.new.get(&off).copied()));
        self.new.insert(off, b);
    }

    fn step(&mut self, d: i64) {
        self.low = false;
        self.cur = self.cur.saturating_add_signed(d).min(self.len - 1);
    }

    fn save(&mut self, force: bool) -> Wish {
        if self.new.is_empty() {
            return Wish::Nothing;
        }
        if !force && stamp(&self.path) != self.stamp {
            self.asked = Asked::Overwrite;
            return ask("Save", &["Another program has changed this file.", "Do you still wish to write the changed bytes?"], None, &["Write", "Cancel"]);
        }
        let write = || -> io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).open(&self.path)?;
            if f.metadata()?.len() != self.len {
                return Err(io::Error::other("The length of the file has changed"));
            }
            let mut run: (u64, Vec<u8>) = (0, vec![]);
            for (o, b) in &self.new {
                if *o != run.0 + run.1.len() as u64 {
                    f.seek(SeekFrom::Start(run.0))?;
                    f.write_all(&run.1)?;
                    run = (*o, vec![]);
                }
                run.1.push(*b);
            }
            f.seek(SeekFrom::Start(run.0))?;
            f.write_all(&run.1)?;
            f.sync_all()
        };
        if let Err(e) = write() {
            return Wish::Message("Error".into(), e.to_string());
        }
        self.new.clear();
        self.undo.clear();
        self.cache.1.clear();
        self.stamp = stamp(&self.path);
        Wish::Nothing
    }

    fn search(&mut self) -> Wish {
        let Some(n) = bytes_of(&self.needle, self.enc).filter(|n| !n.is_empty()) else {
            return Wish::Message("Search".into(), "This text has no bytes in the chosen code page.".into());
        };
        let mut at = self.cur + 1;
        while at < self.len {
            let b = self.bytes(at, BLOCK);
            if let Some(i) = memchr::memmem::find(&b, &n) {
                self.cur = at + i as u64;
                self.low = false;
                return Wish::Nothing;
            }
            if b.len() < BLOCK {
                break;
            }
            at += (b.len() - (n.len() - 1).min(b.len() - 1)) as u64;
        }
        Wish::Message("Search".into(), "It was not found after the cursor.".into())
    }

    fn typed(&mut self, c: char) {
        if self.text {
            if let Some(b) = self.enc.encode(&c.to_string()).filter(|b| b.len() == 1) {
                self.set(self.cur, b[0]);
                self.step(1);
            }
        } else if let Some(d) = c.to_digit(16) {
            let Some(old) = self.bytes(self.cur, 1).first().copied() else { return };
            let d = d as u8;
            self.set(self.cur, if self.low { old & 0xF0 | d } else { d << 4 | old & 0x0F });
            if self.low { self.step(1) } else { self.low = true }
        }
    }
}

pub fn ask(title: &str, text: &[&str], input: Option<&str>, buttons: &'static [&'static str]) -> Wish {
    Wish::Ask(Question {
        title: title.into(),
        text: text.iter().map(|s| s.to_string()).collect(),
        input: input.map(String::from),
        buttons,
    })
}

impl Window for HexEdit {
    fn key(&mut self, key: Key) -> Wish {
        let page = (self.rows * 16) as i64;
        match key.k {
            K::Esc | K::F(10) if self.new.is_empty() => return Wish::Close,
            K::Esc | K::F(10) => {
                self.asked = Asked::Leave;
                return ask("Hex editor", &["You've made changes since the last save."], None, &["Save", "Don't save", "Continue editing"]);
            }
            K::F(1) => return Wish::Help,
            K::F(2) => return self.save(false),
            K::F(5) => {
                self.asked = Asked::Goto;
                return ask("Go to", &["Offset (1234, 0x4D2 or 50%)"], Some(""), &["Go", "Cancel"]);
            }
            K::F(7) if key.shift && !self.needle.is_empty() => return self.search(),
            K::F(7) => {
                self.asked = Asked::Search;
                return ask("Search", &["Bytes (1F 8B) or text (\"in quotes\" if it looks like bytes)"], Some(&self.needle), &["Search", "Cancel"]);
            }
            K::F(8) => {
                self.enc = match self.enc {
                    Enc::Cp1250 => Enc::Cp852,
                    Enc::Cp852 => Enc::Cp437,
                    _ => Enc::Cp1250,
                }
            }
            K::Backspace | K::Char('z') if key.ctrl || key.k == K::Backspace => {
                if let Some((o, b)) = self.undo.pop() {
                    match b {
                        Some(b) => drop(self.new.insert(o, b)),
                        None => drop(self.new.remove(&o)),
                    }
                    self.cur = o;
                    self.low = false;
                }
            }
            K::Tab => {
                self.text = !self.text;
                self.low = false;
            }
            K::Left if self.low => self.low = false,
            K::Left => self.step(-1),
            K::Right => self.step(1),
            K::Up if self.cur >= 16 => self.step(-16),
            K::Down if self.cur + 16 < self.len => self.step(16),
            K::PgUp => self.step(-page),
            K::PgDn => self.step(page),
            K::Home if key.ctrl => self.step(i64::MIN),
            K::End if key.ctrl => self.step(i64::MAX),
            K::Home => self.step(-((self.cur % 16) as i64)),
            K::End => self.step(15 - (self.cur % 16) as i64),
            K::Char(c) if !key.ctrl && !key.alt => self.typed(c),
            _ => {}
        }
        Wish::Nothing
    }

    fn answer(&mut self, pick: Option<usize>, text: String) -> Wish {
        match (self.asked, pick) {
            (Asked::Goto, Some(0)) => match place(&text, self.len) {
                Some(p) => {
                    self.cur = p.min(self.len - 1);
                    self.low = false;
                }
                None => return Wish::Message("Go to".into(), "This is not an offset.".into()),
            },
            (Asked::Search, Some(0)) => {
                self.needle = text;
                return self.search();
            }
            (Asked::Leave, Some(0)) => {
                let w = self.save(false);
                return if matches!(w, Wish::Nothing) { Wish::Close } else { w };
            }
            (Asked::Leave, Some(1)) => return Wish::Close,
            (Asked::Overwrite, Some(0)) => return self.save(true),
            _ => {}
        }
        Wish::Nothing
    }

    fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> Wish {
        match m {
            Mouse::WheelUp => (0..3).for_each(|_| drop(self.key(Key::plain(K::Up)))),
            Mouse::WheelDown => (0..3).for_each(|_| drop(self.key(Key::plain(K::Down)))),
            Mouse::Left if y >= 1 && (y as u64) <= self.rows => {
                let col = if x >= 64 {
                    x - 64
                } else if x >= 38 {
                    (x - 38) / 3 + 8
                } else {
                    (x - 12) / 3
                };
                let at = self.top + (y as u64 - 1) * 16 + col.clamp(0, 15) as u64;
                if (12..80).contains(&x) && at < self.len {
                    (self.cur, self.text, self.low) = (at, x >= 64, false);
                }
            }
            _ => {}
        }
        Wish::Nothing
    }

    fn unsaved(&self) -> bool {
        !self.new.is_empty()
    }

    fn full(&self) -> bool {
        true
    }

    fn draw(&mut self, b: &mut Buf) {
        let (w, h) = (b.w, b.h);
        self.rows = (h - 3).max(1) as u64;
        let line = self.cur / 16 * 16;
        if line < self.top {
            self.top = line;
        } else if line >= self.top + self.rows * 16 {
            self.top = line - (self.rows - 1) * 16;
        }
        b.fill(Rect::new(0, 0, w, h), ' ', 0x1B);
        let star = if self.new.is_empty() { "" } else { "*" };
        let state = format!("{}  {} bytes  {:>3}%", self.enc.name(), commas(self.len), (self.cur as u128 + 1) * 100 / self.len as u128);
        crate::app::title_line(b, "Hex edit: ", &format!("{}{star}", self.path.display()), &state);
        b.cursor = None;
        for r in 0..self.rows {
            let (off, y) = (self.top + r * 16, 1 + r as i32);
            if off >= self.len {
                break;
            }
            b.text(0, y, w, &format!("{off:010X}:"), 0x1B);
            for (i, v) in self.bytes(off, 16).into_iter().enumerate() {
                let o = off + i as u64;
                let at = if self.new.contains_key(&o) { 0x1E } else { 0x1B };
                let here = |on: bool| if o != self.cur { at } else if on { 0x30 } else { 0x70 };
                let x = 12 + i as i32 * 3 + (i >= 8) as i32 * 2;
                b.text(x, y, w - x, &format!("{v:02X}"), here(!self.text));
                b.text(64 + i as i32, y, 1, &printable(self.enc.decode(&[v]).0).0.to_string(), here(self.text));
                if o == self.cur {
                    b.cursor = Some(if self.text { (64 + i as i32, y) } else { (x + self.low as i32, y) });
                }
            }
        }
        let v = self.bytes(self.cur, 8);
        let mut n = [0; 8];
        n[..v.len()].copy_from_slice(&v);
        let s = format!(
            "{:X}h = {}   byte {}  word {}  dword {}  qword {}",
            self.cur,
            commas(self.cur),
            n[0],
            u16::from_le_bytes([n[0], n[1]]),
            u32::from_le_bytes([n[0], n[1], n[2], n[3]]),
            u64::from_le_bytes(n)
        );
        b.fill(Rect::new(0, h - 2, w, 1), ' ', 0x30);
        b.text(1, h - 2, w - 2, &s, 0x30);
        crate::app::key_bar(b, &["Help", "Save", "", "", "Goto", "", "Search", "Encode", "", "Quit"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_in_place() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let mut data: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let mut e = HexEdit::open(&p).unwrap();
        let k = |e: &mut HexEdit, k: K| e.key(Key::plain(k));
        for c in "fF0".chars() {
            k(&mut e, K::Char(c));
        }
        k(&mut e, K::Tab);
        k(&mut e, K::Char('ő'));
        k(&mut e, K::Char('日'));
        k(&mut e, K::Char('x'));
        k(&mut e, K::Backspace);
        e.asked = Asked::Goto;
        e.answer(Some(0), "0xAAE5F".into());
        k(&mut e, K::Char('!'));
        assert!(e.unsaved() && matches!(k(&mut e, K::Esc), Wish::Ask(_)));
        k(&mut e, K::F(2));
        (data[0], data[1], data[699_999]) = (0xFF, 0xF5, b'!');
        assert!(std::fs::read(&p).unwrap() == data && !e.unsaved());
        // A change from outside is noticed.
        std::fs::write(&p, &data[1..]).unwrap();
        k(&mut e, K::Char('a'));
        assert!(matches!(e.save(false), Wish::Ask(_)));
        assert!(matches!(e.save(true), Wish::Message(..)));
    }

    #[test]
    fn finds_bytes_and_places() {
        assert_eq!(bytes_of("1f 8B", Enc::Cp1250), Some(vec![0x1f, 0x8b]));
        assert_eq!(bytes_of("\"abcd\"", Enc::Cp1250), Some(b"abcd".to_vec()));
        assert_eq!(bytes_of("őz", Enc::Cp852), Some(vec![0x8b, b'z']));
        assert_eq!([place("50%", 10), place("1,000", 0), place("ffh", 0), place("1f", 0), place("x", 0)], [Some(5), Some(1000), Some(255), Some(31), None]);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let mut data = vec![0u8; 2 * BLOCK];
        data[BLOCK - 1..BLOCK + 2].copy_from_slice(b"\x01ab");
        std::fs::write(&p, &data).unwrap();
        let mut e = HexEdit::open(&p).unwrap();
        e.needle = "01 61 62".into();
        assert!(matches!(e.search(), Wish::Nothing));
        assert_eq!(e.cur, BLOCK as u64 - 1);
        assert!(matches!(e.search(), Wish::Message(..)));
    }
}
