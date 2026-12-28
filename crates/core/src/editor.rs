//! Built-in text editor (F4). Keeps line ends and encoding of the file as they were.
use crate::cell::*;
use crate::key::{Key, Mouse, K};
use crate::text::Enc;
use crate::{safe, vfs};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Eol {
    None,
    Lf,
    CrLf,
}

/// Text as lines; only the last one has no line end.
type Frag = Vec<(Vec<char>, Eol)>;
type Pos = (usize, usize);

struct Change {
    at: Pos,
    removed: Frag,
    end: Pos,
    cur: Pos,
    typed: Option<Instant>,
}

pub enum EdOut {
    Open,
    Close,
    Save,
    Search,
    Copy(String),
    Paste,
}

pub struct Editor {
    pub path: PathBuf,
    /// Shown instead of the path of a temporary file.
    pub shown: Option<PathBuf>,
    doc: Frag,
    enc: Enc,
    bom: bool,
    eol: Eol,
    cur: Pos,
    want: Option<i32>,
    top: usize,
    left: i32,
    mark: Option<Pos>,
    marking: bool,
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// Number of undo steps at the last save; `None` when that state is gone.
    clean: Option<usize>,
    disk_time: Option<SystemTime>,
    pub needle: String,
    rows: usize,
    cols: i32,
}

const LIMIT: u64 = 64 << 20;

fn parse(s: &str) -> Frag {
    let mut v: Frag = vec![];
    let mut rest = s;
    while let Some(i) = rest.find('\n') {
        let crlf = rest[..i].ends_with('\r');
        v.push((rest[..i - crlf as usize].chars().collect(), if crlf { Eol::CrLf } else { Eol::Lf }));
        rest = &rest[i + 1..];
    }
    v.push((rest.chars().collect(), Eol::None));
    v
}

fn join(f: &Frag) -> String {
    let mut s = String::new();
    for (l, e) in f {
        s.extend(l);
        s.push_str(match e {
            Eol::None => "",
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
        });
    }
    s
}

fn mtime(p: &Path) -> Option<SystemTime> {
    vfs::stat(p).ok()?.time
}

impl Editor {
    /// Opens a file; a missing one starts empty and is created by saving.
    pub fn open(path: &Path) -> io::Result<Editor> {
        let data = match vfs::stat(path) {
            Ok(m) if !m.file => return Err(io::Error::other("Not a regular file")),
            Ok(m) if m.len > LIMIT => return Err(io::Error::other("The file is too large to edit; use F3 View")),
            Ok(m) => {
                let mut b = Vec::with_capacity(m.len as usize);
                vfs::open(path)?.read_to_end(&mut b)?;
                b
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e),
        };
        let bom = data.starts_with(&[0xef, 0xbb, 0xbf]);
        let body = if bom { &data[3..] } else { &data[..] };
        let enc = Enc::detect(body, true);
        if enc.unit() == 2 {
            return Err(io::Error::other("UTF-16 files can only be viewed; use F3 View"));
        }
        let mut text = String::with_capacity(body.len());
        if enc == Enc::Utf8 {
            text.push_str(std::str::from_utf8(body).map_err(io::Error::other)?);
        } else {
            text.extend(body.iter().map(|b| enc.decode(&[*b]).0));
        }
        let doc = parse(&text);
        let eol = match doc[0].1 {
            Eol::None if cfg!(windows) => Eol::CrLf,
            Eol::None => Eol::Lf,
            e => e,
        };
        Ok(Editor {
            path: path.into(),
            shown: None,
            doc,
            enc,
            bom,
            eol,
            cur: (0, 0),
            want: None,
            top: 0,
            left: 0,
            mark: None,
            marking: false,
            undo: vec![],
            redo: vec![],
            clean: Some(0),
            disk_time: mtime(path),
            needle: String::new(),
            rows: 20,
            cols: 80,
        })
    }

    pub fn dirty(&self) -> bool {
        self.clean != Some(self.undo.len())
    }

    /// Someone else has changed the file since it was opened or saved.
    pub fn changed_on_disk(&self) -> bool {
        mtime(&self.path) != self.disk_time
    }

    /// Writes a complete copy beside the file first, then the file itself. So the file keeps its
    /// rights and links, and a crash or full disk leaves at least one good version.
    pub fn save(&mut self) -> Result<(), String> {
        let text = join(&self.doc);
        let mut data = if self.bom { vec![0xef, 0xbb, 0xbf] } else { vec![] };
        match self.enc.encode(&text) {
            Some(d) => data.extend(d),
            None => {
                // A character outside the old code page: the file becomes UTF-8.
                self.enc = Enc::Utf8;
                data.extend(text.as_bytes());
            }
        }
        if safe::is(&self.path) {
            safe::replace(&self.path, &data).map_err(|e| e.to_string())?;
            self.clean = Some(self.undo.len());
            self.disk_time = mtime(&self.path);
            return Ok(());
        }
        let write = |p: &Path, new: bool| -> io::Result<()> {
            let mut o = std::fs::OpenOptions::new();
            o.write(true);
            if new { o.create_new(true) } else { o.create(true).truncate(true) };
            let mut f = o.open(p)?;
            f.write_all(&data)?;
            f.sync_all()
        };
        if self.path.exists() {
            let safe = crate::platform::temp_beside(&self.path);
            if let Err(e) = write(&safe, true) {
                let _ = std::fs::remove_file(&safe);
                return Err(e.to_string());
            }
            // Check the right to write before the old content is cut off.
            let r = std::fs::OpenOptions::new().write(true).open(&self.path).map(drop);
            if let Err(e) = r {
                let _ = std::fs::remove_file(&safe);
                return Err(e.to_string());
            }
            write(&self.path, false).map_err(|e| format!("{e}. The text is kept in {}", safe.display()))?;
            let _ = std::fs::remove_file(&safe);
        } else {
            write(&self.path, true).map_err(|e| e.to_string())?;
        }
        self.clean = Some(self.undo.len());
        self.disk_time = mtime(&self.path);
        Ok(())
    }

    fn len(&self, l: usize) -> usize {
        self.doc[l].0.len()
    }

    fn cut(&mut self, a: Pos, b: Pos) -> Frag {
        if a.0 == b.0 {
            return vec![(self.doc[a.0].0.drain(a.1..b.1).collect(), Eol::None)];
        }
        let tail = self.doc[b.0].0.split_off(b.1);
        let end_eol = self.doc[b.0].1;
        let first: Vec<char> = self.doc[a.0].0.split_off(a.1);
        let mut out = vec![(first, self.doc[a.0].1)];
        self.doc[a.0].0.extend(tail);
        self.doc[a.0].1 = end_eol;
        out.extend(self.doc.drain(a.0 + 1..=b.0));
        out.last_mut().unwrap().1 = Eol::None;
        out
    }

    fn put(&mut self, at: Pos, mut f: Frag) -> Pos {
        let n = f.len();
        if n == 1 {
            let k = f[0].0.len();
            self.doc[at.0].0.splice(at.1..at.1, f.remove(0).0);
            return (at.0, at.1 + k);
        }
        let tail = self.doc[at.0].0.split_off(at.1);
        let tail_eol = self.doc[at.0].1;
        let end = (at.0 + n - 1, f[n - 1].0.len());
        f[n - 1].0.extend(tail);
        f[n - 1].1 = tail_eol;
        let mut it = f.into_iter();
        let (l, e) = it.next().unwrap();
        self.doc[at.0].0.extend(l);
        self.doc[at.0].1 = e;
        self.doc.splice(at.0 + 1..at.0 + 1, it);
        end
    }

    fn replace(&mut self, a: Pos, b: Pos, new: Frag, typing: bool) {
        let cur = self.cur;
        let removed = self.cut(a, b);
        let end = self.put(a, new);
        self.cur = end;
        self.mark = None;
        self.marking = false;
        self.redo.clear();
        if self.clean.is_some_and(|c| c > self.undo.len()) {
            self.clean = None;
        }
        let now = Instant::now();
        let clean_here = self.clean == Some(self.undo.len());
        if let Some(u) = self.undo.last_mut() {
            // Continuous typing is undone in one step.
            let fresh = u.typed.is_some_and(|t| now.duration_since(t).as_millis() < 1000);
            if typing && a == b && fresh && u.end == a && !clean_here {
                u.end = end;
                u.typed = Some(now);
                return;
            }
        }
        self.undo.push(Change { at: a, removed, end, cur, typed: typing.then_some(now) });
    }

    fn swap(&mut self, back: bool) {
        let Some(c) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return };
        let cur = self.cur;
        let removed = self.cut(c.at, c.end);
        let end = self.put(c.at, c.removed);
        self.cur = if back { c.cur } else { end };
        self.mark = None;
        let r = Change { at: c.at, removed, end, cur: if back { c.cur } else { cur }, typed: None };
        if back { self.redo.push(r) } else { self.undo.push(r) }
    }

    fn block(&self) -> Option<(Pos, Pos)> {
        let m = self.mark?;
        (m != self.cur).then(|| (m.min(self.cur), m.max(self.cur)))
    }

    fn selected(&mut self) -> Option<String> {
        let (a, b) = self.block()?;
        // Cutting and putting back is simpler than a second walk over the lines.
        let f = self.cut(a, b);
        let s = join(&f);
        self.put(a, f);
        Some(s)
    }

    pub fn insert(&mut self, s: &str, typing: bool) {
        let (a, b) = self.block().unwrap_or((self.cur, self.cur));
        let mut f = parse(s);
        for l in &mut f {
            if l.1 != Eol::None {
                l.1 = self.eol;
            }
        }
        self.replace(a, b, f, typing);
    }

    fn erase(&mut self, a: Pos, b: Pos) {
        if a != b {
            self.replace(a, b, vec![(vec![], Eol::None)], false);
        }
    }

    fn left_of(&self, p: Pos) -> Pos {
        match p {
            (0, 0) => p,
            (l, 0) => (l - 1, self.len(l - 1)),
            (l, c) => (l, c - 1),
        }
    }
    fn right_of(&self, p: Pos) -> Pos {
        if p.1 < self.len(p.0) {
            (p.0, p.1 + 1)
        } else if p.0 + 1 < self.doc.len() {
            (p.0 + 1, 0)
        } else {
            p
        }
    }
    fn word(&self, mut p: Pos, step: impl Fn(&Self, Pos) -> Pos, back: bool) -> Pos {
        let is = |p: Pos| {
            let q = if back { if p.1 == 0 { return false } else { (p.0, p.1 - 1) } } else { p };
            self.doc[q.0].0.get(q.1).is_some_and(|c| c.is_alphanumeric() || *c == '_')
        };
        let mut moved = false;
        for want in if back { [false, true] } else { [true, false] } {
            while is(p) == want {
                let n = step(self, p);
                if n == p || (moved && n.0 != p.0) {
                    return if moved && n.0 != p.0 { p } else { n };
                }
                moved = true;
                p = n;
            }
        }
        p
    }

    /// Screen column of a character position.
    fn col(&self, p: Pos) -> i32 {
        self.doc[p.0].0[..p.1].iter().fold(0, |x, c| x + if *c == '\t' { 8 - x % 8 } else { printable(*c).1 })
    }
    fn at_col(&self, l: usize, col: i32) -> Pos {
        let mut x = 0;
        for (i, c) in self.doc[l].0.iter().enumerate() {
            let w = if *c == '\t' { 8 - x % 8 } else { printable(*c).1 };
            if x + w > col {
                return (l, i);
            }
            x += w;
        }
        (l, self.len(l))
    }

    pub fn search(&mut self) -> bool {
        let n: Vec<char> = self.needle.chars().flat_map(char::to_lowercase).collect();
        if n.is_empty() {
            return false;
        }
        for i in 0..=self.doc.len() {
            let l = (self.cur.0 + i) % self.doc.len();
            let from = if i == 0 { self.cur.1 } else { 0 };
            // One lower case character per character keeps the positions right.
            let low: Vec<char> = self.doc[l].0.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
            if let Some(p) = low.get(from..).and_then(|s| s.windows(n.len()).position(|w| w == n)) {
                self.mark = Some((l, from + p));
                self.marking = false;
                self.cur = (l, from + p + n.len());
                self.want = None;
                return true;
            }
        }
        false
    }

    pub fn key(&mut self, key: Key) -> EdOut {
        let old = self.cur;
        let (c, s) = (key.ctrl, key.shift);
        let mut vertical = false;
        let to = match key.k {
            K::Left if c => self.word(self.cur, Self::left_of, true),
            K::Right if c => self.word(self.cur, Self::right_of, false),
            K::Left => self.left_of(self.cur),
            K::Right => self.right_of(self.cur),
            K::Home if c => (0, 0),
            K::End if c => (self.doc.len() - 1, self.len(self.doc.len() - 1)),
            K::Home => (self.cur.0, 0),
            K::End => (self.cur.0, self.len(self.cur.0)),
            K::Up | K::Down | K::PgUp | K::PgDn => {
                vertical = true;
                let col = *self.want.get_or_insert(self.doc[old.0].0[..old.1].iter().fold(0, |x, c| {
                    x + if *c == '\t' { 8 - x % 8 } else { printable(*c).1 }
                }));
                let page = self.rows.saturating_sub(1).max(1);
                let l = match key.k {
                    K::Up => self.cur.0.saturating_sub(1),
                    K::Down => self.cur.0 + 1,
                    K::PgUp => {
                        self.top = self.top.saturating_sub(page);
                        self.cur.0.saturating_sub(page)
                    }
                    _ => {
                        self.top = (self.top + page).min(self.doc.len() - 1);
                        self.cur.0 + page
                    }
                };
                self.at_col(l.min(self.doc.len() - 1), col)
            }
            _ => return self.command(key),
        };
        if !vertical {
            self.want = None;
        }
        if s {
            self.mark.get_or_insert(old);
        } else if !self.marking {
            self.mark = None;
        }
        self.cur = to;
        EdOut::Open
    }

    fn command(&mut self, key: Key) -> EdOut {
        self.want = None;
        if let Some(c) = key.typed() {
            self.insert(&c.to_string(), true);
            return EdOut::Open;
        }
        let (l, _) = self.cur;
        match (key.ctrl, key.shift, key.k) {
            (_, _, K::Esc | K::F(10)) => return EdOut::Close,
            (false, false, K::F(2)) | (true, _, K::Char('s')) => return EdOut::Save,
            (false, false, K::F(7)) if !key.alt => return EdOut::Search,
            (_, _, K::F(7)) => {
                if self.needle.is_empty() || !self.search() {
                    return EdOut::Search;
                }
            }
            (_, _, K::F(3)) => {
                self.marking = !self.marking;
                if self.marking {
                    self.mark = Some(self.cur);
                }
            }
            (_, _, K::Enter) => self.insert("\n", false),
            (_, _, K::Tab) => self.insert("\t", true),
            (true, false, K::Char('c') | K::Ins) | (_, _, K::F(5)) => {
                if let Some(s) = self.selected() {
                    return EdOut::Copy(s);
                }
            }
            (true, _, K::Char('x')) | (false, true, K::Del) | (_, _, K::F(6)) => {
                if let (Some(s), Some((a, b))) = (self.selected(), self.block()) {
                    self.erase(a, b);
                    return EdOut::Copy(s);
                }
            }
            (true, _, K::Char('v')) | (false, true, K::Ins) => return EdOut::Paste,
            (true, _, K::Char('a')) => {
                self.mark = Some((0, 0));
                self.cur = (self.doc.len() - 1, self.len(self.doc.len() - 1));
            }
            (true, false, K::Char('z')) | (false, false, K::Backspace) if key.alt || key.ctrl => self.swap(true),
            (true, true, K::Char('z')) | (true, _, K::Char('r')) => self.swap(false),
            (true, _, K::Char('y')) => {
                let end = if l + 1 < self.doc.len() { (l + 1, 0) } else { (l, self.len(l)) };
                self.erase((l, 0), end);
            }
            (true, _, K::Char('k')) => self.erase(self.cur, (l, self.len(l))),
            (_, _, K::F(8)) => {
                if let Some((a, b)) = self.block() {
                    self.erase(a, b);
                }
            }
            (_, _, K::Backspace | K::Del) | (true, _, K::Char('h' | 'g' | 'w' | 't')) => {
                if let Some((a, b)) = self.block() {
                    self.erase(a, b);
                } else {
                    let back = matches!(key.k, K::Backspace | K::Char('h' | 'w'));
                    let word = matches!(key.k, K::Char('w' | 't')) || (key.ctrl && matches!(key.k, K::Backspace | K::Del));
                    let p = match (back, word) {
                        (true, true) => self.word(self.cur, Self::left_of, true),
                        (true, false) => self.left_of(self.cur),
                        (false, true) => self.word(self.cur, Self::right_of, false),
                        (false, false) => self.right_of(self.cur),
                    };
                    self.erase(p.min(self.cur), p.max(self.cur));
                }
            }
            _ => {}
        }
        EdOut::Open
    }

    pub fn mouse(&mut self, m: Mouse, x: i32, y: i32) {
        match m {
            Mouse::WheelUp => (0..3).for_each(|_| { self.key(Key::plain(K::Up)); }),
            Mouse::WheelDown => (0..3).for_each(|_| { self.key(Key::plain(K::Down)); }),
            Mouse::Left | Mouse::Drag if y >= 1 => {
                if m == Mouse::Drag {
                    self.mark.get_or_insert(self.cur);
                } else {
                    self.mark = None;
                }
                let l = (self.top + y as usize - 1).min(self.doc.len() - 1);
                self.cur = self.at_col(l, x + self.left);
                self.want = None;
            }
            _ => {}
        }
    }

    pub fn status(&self) -> String {
        let eol = if self.eol == Eol::CrLf { "CRLF" } else { "LF" };
        format!("{} {eol}  Line {}/{}  Col {}", self.enc.name(), self.cur.0 + 1, self.doc.len(), self.col(self.cur) + 1)
    }

    pub fn draw(&mut self, b: &mut Buf, r: Rect, attr: u8) {
        self.rows = r.h.max(1) as usize;
        self.cols = r.w;
        self.top = self.top.clamp((self.cur.0 + 1).saturating_sub(self.rows), self.cur.0);
        let cx = self.col(self.cur);
        if cx < self.left {
            self.left = (cx - 8).max(0);
        }
        if cx >= self.left + r.w {
            self.left = cx - r.w + 8.min(r.w);
        }
        b.fill(r, ' ', attr);
        let block = self.block();
        for y in 0..r.h {
            let l = self.top + y as usize;
            let Some((line, eol)) = self.doc.get(l) else { break };
            let inside = |c: usize| block.is_some_and(|(a, z)| (l, c) >= a && (l, c) < z);
            let mut x = 0;
            for (i, c) in line.iter().enumerate() {
                let (ch, w) = if *c == '\t' { (' ', 8 - x % 8) } else { printable(*c) };
                let at = if inside(i) { 0x30 } else { attr };
                for k in 0..w {
                    let sx = x + k - self.left;
                    if sx >= 0 && sx < r.w {
                        let half = w == 2 && *c != '\t' && k == 1;
                        b.put(r.x + sx, r.y + y, if half { '\0' } else { ch }, at);
                    }
                }
                x += w;
                if x - self.left >= r.w {
                    break;
                }
            }
            let sx = x - self.left;
            if *eol != Eol::None && inside(line.len()) && sx >= 0 && sx < r.w {
                b.put(r.x + sx, r.y + y, ' ', 0x30);
            }
        }
        b.cursor = Some((r.x + cx - self.left, r.y + (self.cur.0 - self.top) as i32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(data: &[u8]) -> (tempfile::TempDir, Editor) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, data).unwrap();
        let e = Editor::open(&p).unwrap();
        (d, e)
    }
    fn keys(e: &mut Editor, ks: &[Key]) {
        ks.iter().for_each(|k| { e.key(*k); });
    }

    #[test]
    fn unchanged_bytes_survive() {
        for data in [&b"a\r\nb\nc"[..], b"\xf5rv\xedz\r\n", b"\xef\xbb\xbfx\n", b"", b"\n\n", "ő\0x\r".as_bytes()] {
            let (_d, mut e) = ed(data);
            keys(&mut e, &[Key::plain(K::Char('q')), Key::plain(K::Backspace)]);
            e.save().unwrap();
            assert_eq!(std::fs::read(&e.path).unwrap(), data);
        }
    }

    #[test]
    fn edits_and_undoes() {
        let (_d, mut e) = ed(b"one\r\ntwo\r\nthree");
        let start = join(&e.doc);
        keys(&mut e, &[Key::ctrl(K::Char('y')), Key::plain(K::End), Key::plain(K::Enter), Key::plain(K::Char('x'))]);
        assert_eq!(join(&e.doc), "two\r\nx\r\nthree");
        assert!(e.dirty());
        keys(&mut e, &[Key::shift(K::Up), Key::plain(K::Del)]);
        assert_eq!(join(&e.doc), "t\r\nthree");
        let last = join(&e.doc);
        for _ in 0..9 {
            keys(&mut e, &[Key::ctrl(K::Char('z'))]);
        }
        assert_eq!(join(&e.doc), start);
        assert!(!e.dirty());
        for _ in 0..9 {
            keys(&mut e, &[Key::ctrl(K::Char('r'))]);
        }
        assert_eq!(join(&e.doc), last);
    }

    #[test]
    fn save_then_type_is_dirty() {
        let (_d, mut e) = ed(b"");
        keys(&mut e, &[Key::plain(K::Char('a'))]);
        e.save().unwrap();
        keys(&mut e, &[Key::plain(K::Char('b'))]);
        assert!(e.dirty());
        keys(&mut e, &[Key::ctrl(K::Char('z'))]);
        assert!(!e.dirty());
        assert_eq!(join(&e.doc), "a");
    }

    #[test]
    fn new_character_turns_file_to_utf8() {
        let (_d, mut e) = ed(b"\xf5");
        e.insert("日", false);
        e.save().unwrap();
        assert_eq!(std::fs::read_to_string(&e.path).unwrap(), "日ő");
    }
}
