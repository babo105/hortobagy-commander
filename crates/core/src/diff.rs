//! Compares two files: texts line by line, anything else byte by byte.
use crate::brake::Brake;
use crate::cell::*;
use crate::key::{Key, Mouse, K};
use crate::text::Enc;
use crate::vfs;
use crate::window::{Window, Wish};
use similar::{Algorithm, DiffOp};
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Larger files are compared as bytes.
const TEXT: u64 = 64 << 20;
/// More places with differences are not collected.
const PLACES: usize = 100_000;
const BLOCK: usize = 1 << 20;

/// Spaces and letter case that do not count.
#[derive(Clone, Copy, Default, PartialEq)]
struct Rules {
    spaces: bool,
    case: bool,
}

/// Line numbers on the two sides; a missing one is a gap.
type Row = (Option<u32>, Option<u32>);

struct Lines {
    text: [Vec<String>; 2],
    rows: Vec<Row>,
    /// Rows where a difference starts.
    marks: Vec<usize>,
}

/// Places with different bytes: from, to.
struct Bytes {
    marks: Vec<(u64, u64)>,
    more: bool,
}

enum Found {
    Same,
    Lines(Lines),
    Bytes(Bytes),
}

pub struct Diff {
    path: [PathBuf; 2],
    file: [vfs::Source; 2],
    len: [u64; 2],
    result: Option<Receiver<io::Result<Found>>>,
    since: Instant,
    stop: Arc<Brake>,
    found: Found,
    /// Texts are shown as bytes.
    hex: bool,
    rules: Rules,
    top: u64,
    left: usize,
    page: u64,
    /// Bytes in a row.
    wide: u64,
}

impl Drop for Diff {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

fn is_text(b: &[u8]) -> bool {
    let e = Enc::detect(b, false);
    e.unit() == 2 || !b.contains(&0)
}

/// The lines of a file, without their ends. Tabs become spaces.
fn lines(b: &[u8]) -> Vec<String> {
    let e = Enc::detect(b, true);
    let s: String = if e == Enc::Utf8 {
        String::from_utf8_lossy(b).into_owned()
    } else {
        let mut s = String::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            let (c, n) = e.decode(&b[i..]);
            s.push(c);
            i += n;
        }
        s
    };
    s.trim_start_matches('\u{feff}').lines().map(|l| {
        if !l.contains('\t') {
            return l.to_string();
        }
        let mut o = String::new();
        let mut col = 0;
        for c in l.chars() {
            if c == '\t' {
                let n = 8 - col % 8;
                o.extend(std::iter::repeat_n(' ', n));
                col += n;
            } else {
                o.push(c);
                col += 1;
            }
        }
        o
    }).collect()
}

fn compare_lines(text: [Vec<String>; 2], rules: Rules) -> Lines {
    // Lines become numbers, so that comparing two of them costs nothing.
    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut number = |l: &String| {
        let mut s = if rules.spaces { l.split_whitespace().collect::<Vec<_>>().join(" ") } else { l.clone() };
        if rules.case {
            s = s.to_lowercase();
        }
        let n = ids.len() as u32;
        *ids.entry(s).or_insert(n)
    };
    let a: Vec<u32> = text[0].iter().map(&mut number).collect();
    let b: Vec<u32> = text[1].iter().map(&mut number).collect();
    // Very different files get a rougher result after this time.
    let limit = Instant::now() + Duration::from_secs(5);
    let ops = similar::capture_diff_slices_deadline(Algorithm::Patience, &a, &b, Some(limit));
    let mut rows: Vec<Row> = vec![];
    let mut marks = vec![];
    for op in ops {
        let (r, s) = (op.old_range(), op.new_range());
        if !matches!(op, DiffOp::Equal { .. }) && !rows.last().is_some_and(|_| marks.last() == Some(&rows.len())) {
            marks.push(rows.len());
        }
        for i in 0..r.len().max(s.len()) {
            let at = |r: &std::ops::Range<usize>| (i < r.len()).then(|| (r.start + i) as u32);
            rows.push((at(&r), at(&s)));
        }
    }
    Lines { text, rows, marks }
}

fn read_full(f: &mut dyn Read, n: usize) -> io::Result<Vec<u8>> {
    let mut b = vec![];
    f.take(n as u64).read_to_end(&mut b)?;
    Ok(b)
}

fn compare_bytes(path: &[PathBuf; 2], stop: &Brake) -> io::Result<Bytes> {
    let (mut a, x) = vfs::source(&path[0])?;
    let (mut b, y) = vfs::source(&path[1])?;
    let mut d = Bytes { marks: vec![], more: false };
    let mut at = 0;
    loop {
        if stop.stopped() {
            return Err(io::Error::other("Stopped"));
        }
        let (p, q) = (read_full(&mut a, BLOCK)?, read_full(&mut b, BLOCK)?);
        let n = p.len().min(q.len());
        if p[..n] != q[..n] {
            for i in (0..n).filter(|i| p[*i] != q[*i]) {
                let o = at + i as u64;
                let full = d.marks.len() >= PLACES;
                match d.marks.last_mut() {
                    // Differences close to each other are one.
                    Some(m) if o < m.1 + 16 => m.1 = o + 1,
                    _ if full => {
                        d.more = true;
                        return Ok(d);
                    }
                    _ => d.marks.push((o, o + 1)),
                }
            }
        }
        at += n as u64;
        if n < BLOCK {
            break;
        }
    }
    if x != y {
        d.marks.push((x.min(y), x.max(y)));
    }
    Ok(d)
}

fn compare(path: &[PathBuf; 2], rules: Rules, hex: bool, stop: &Brake) -> io::Result<Found> {
    if !hex {
        let mut data = [vec![], vec![]];
        let mut text = true;
        for (p, d) in path.iter().zip(&mut data) {
            let (mut f, len) = vfs::source(p)?;
            text &= len <= TEXT;
            *d = read_full(&mut f, if text { TEXT as usize } else { 65536 })?;
            text &= is_text(&d[..d.len().min(65536)]);
        }
        if text {
            if data[0] == data[1] {
                return Ok(Found::Same);
            }
            return Ok(Found::Lines(compare_lines([lines(&data[0]), lines(&data[1])], rules)));
        }
    }
    let d = compare_bytes(path, stop)?;
    Ok(if d.marks.is_empty() { Found::Same } else { Found::Bytes(d) })
}

/// The part in the middle that differs, in letters. Lines with little in common have none.
fn middle(a: &[char], b: &[char]) -> (usize, usize, usize) {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    if (head + tail) * 4 < a.len().max(b.len()) { (0, 0, 0) } else { (head, a.len() - tail, b.len() - tail) }
}

impl Diff {
    pub fn open(path: [PathBuf; 2]) -> Result<Diff, String> {
        let open = |p: &PathBuf| vfs::source(p).map_err(|e| format!("{}: {e}", p.display()));
        let ((a, x), (b, y)) = (open(&path[0])?, open(&path[1])?);
        let mut d = Diff {
            path,
            file: [a, b],
            len: [x, y],
            result: None,
            since: Instant::now(),
            stop: Arc::default(),
            found: Found::Same,
            hex: false,
            rules: Rules::default(),
            top: 0,
            left: 0,
            page: 23,
            wide: 8,
        };
        d.start();
        Ok(d)
    }

    fn start(&mut self) {
        let (tx, rx) = channel();
        let (p, r, h, s) = (self.path.clone(), self.rules, self.hex, self.stop.clone());
        std::thread::spawn(move || drop(tx.send(compare(&p, r, h, &s))));
        self.since = Instant::now();
        self.result = Some(rx);
    }

    fn rows(&self) -> u64 {
        match &self.found {
            Found::Lines(l) => l.rows.len() as u64,
            _ => self.len[0].max(self.len[1]).div_ceil(self.wide),
        }
    }

    /// First rows of the differences.
    fn mark(&self, forward: bool) -> Option<u64> {
        let marks: Box<dyn DoubleEndedIterator<Item = u64>> = match &self.found {
            Found::Same => return None,
            Found::Lines(l) => Box::new(l.marks.iter().map(|m| *m as u64)),
            Found::Bytes(b) => Box::new(b.marks.iter().map(|m| m.0 / self.wide)),
        };
        // The difference is shown with a few lines before it.
        let mut at = marks.map(|m| m.saturating_sub(3).min(self.last()));
        if forward { at.find(|m| *m > self.top) } else { at.rev().find(|m| *m < self.top) }
    }

    fn last(&self) -> u64 {
        self.rows().saturating_sub(self.page)
    }

    fn bytes(&mut self, side: usize, off: u64) -> Vec<u8> {
        let f = &mut self.file[side];
        f.seek(SeekFrom::Start(off)).and_then(|_| read_full(f, self.wide as usize)).unwrap_or_default()
    }

    fn draw_lines(&self, b: &mut Buf, l: &Lines, h: i32) {
        let half = (b.w - 1) / 2;
        let digits = l.text[0].len().max(l.text[1].len()).max(1).to_string().len() as i32;
        for (y, (p, q)) in l.rows.iter().skip(self.top as usize).take(h as usize).enumerate() {
            let y = 1 + y as i32;
            let line = |s: usize, n: &Option<u32>| n.map(|n| l.text[s][n as usize].chars().collect::<Vec<char>>());
            let (a, c) = (line(0, p), line(1, q));
            let equal = a == c;
            let part = match (&a, &c) {
                (Some(a), Some(c)) if !equal => middle(a, c),
                _ => (0, 0, 0),
            };
            b.put(half, y, if equal { '│' } else if c.is_none() { '«' } else if a.is_none() { '»' } else { '×' }, if equal { 0x1B } else { 0x1E });
            for (x, n, t, end) in [(0, p, &a, part.1), (half + 2, q, &c, part.2)] {
                let w = if x == 0 { half } else { b.w - half - 2 };
                let Some(t) = t else {
                    b.fill(Rect::new(x, y, w, 1), '░', 0x18);
                    continue;
                };
                let at = if equal { 0x1B } else { 0x1E };
                b.text(x, y, digits, &format!("{:>1$}", n.unwrap_or(0) + 1, digits as usize), 0x1B);
                let from = x + digits + 1;
                let mut col = 0;
                for (i, c) in t.iter().enumerate().skip(self.left) {
                    let cw = printable(*c).1;
                    if from + col + cw > x + w {
                        break;
                    }
                    b.put(from + col, y, printable(*c).0, if (part.0..end).contains(&i) { 0x30 } else { at });
                    if cw == 2 {
                        b.put(from + col + 1, y, '\0', at);
                    }
                    col += cw;
                }
            }
        }
    }

    fn draw_bytes(&mut self, b: &mut Buf, h: i32) {
        let n = self.wide as i32;
        for y in 0..h {
            let off = (self.top + y as u64) * self.wide;
            if off >= self.len[0].max(self.len[1]) {
                break;
            }
            let row = [self.bytes(0, off), self.bytes(1, off)];
            b.text(0, y + 1, 10, &format!("{off:09X}"), 0x1B);
            for s in 0..2 {
                let x = 11 + s as i32 * (n * 4 + 2);
                for (i, v) in row[s].iter().enumerate() {
                    let at = if row[1 - s].get(i) == Some(v) { 0x1B } else { 0x30 };
                    let i = i as i32;
                    b.text(x + i * 3, y + 1, 2, &format!("{v:02X}"), at);
                    b.put(x + n * 3 + i, y + 1, printable(Enc::Cp1250.decode(&[*v]).0).0, at);
                }
            }
        }
    }
}

impl Window for Diff {
    fn key(&mut self, key: Key) -> Wish {
        let go = |t: u64, d: i64| t.saturating_add_signed(d);
        let page = self.page as i64;
        match key.k {
            K::Esc | K::F(10) | K::F(3) => return Wish::Close,
            K::F(1) => return Wish::Help,
            _ if self.result.is_some() => return Wish::Nothing,
            K::Up => self.top = go(self.top, -1),
            K::Down => self.top = go(self.top, 1),
            K::PgUp => self.top = go(self.top, -page),
            K::PgDn | K::Char(' ') => self.top = go(self.top, page),
            K::Home => (self.top, self.left) = (0, 0),
            K::End => self.top = u64::MAX,
            K::Left => self.left = self.left.saturating_sub(8),
            K::Right => self.left += 8,
            K::F(7) | K::F(8) => match self.mark(key.k == K::F(8)) {
                Some(m) => self.top = m,
                None => return Wish::Message("Compare files".into(), "There are no more differences this way.".into()),
            },
            K::F(4) => {
                self.hex = !matches!(self.found, Found::Bytes(_));
                self.start();
            }
            K::F(5) if matches!(self.found, Found::Lines(_)) => {
                self.rules.spaces = !self.rules.spaces;
                self.start();
            }
            K::F(6) if matches!(self.found, Found::Lines(_)) => {
                self.rules.case = !self.rules.case;
                self.start();
            }
            K::Tab => {
                self.path.swap(0, 1);
                self.file.swap(0, 1);
                self.len.swap(0, 1);
                self.start();
            }
            _ => {}
        }
        self.top = self.top.min(self.last());
        Wish::Nothing
    }

    fn mouse(&mut self, m: Mouse, _x: i32, _y: i32) -> Wish {
        let k = match m {
            Mouse::WheelUp => K::Up,
            Mouse::WheelDown => K::Down,
            _ => return Wish::Nothing,
        };
        (0..3).for_each(|_| drop(self.key(Key::plain(k))));
        Wish::Nothing
    }

    fn tick(&mut self) -> Wish {
        let Some(r) = &self.result else { return Wish::Nothing };
        let found = match r.try_recv() {
            Err(TryRecvError::Empty) => return Wish::Nothing,
            Ok(f) => f,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The comparison has failed")),
        };
        self.result = None;
        match found {
            Ok(Found::Same) => return Wish::End("Compare files".into(), "The two files are the same.".into()),
            Ok(f) => self.found = f,
            Err(e) => return Wish::End("Error".into(), e.to_string()),
        }
        self.top = self.top.min(self.last());
        if self.top == 0 {
            // Starts at the first difference, unless it is on the first page.
            let first = match &self.found {
                Found::Lines(l) => l.marks.first().map_or(0, |m| *m as u64),
                Found::Bytes(b) => b.marks.first().map_or(0, |m| m.0 / self.wide),
                Found::Same => 0,
            };
            self.top = if first < self.page { 0 } else { (first - 3).min(self.last()) };
        }
        Wish::Nothing
    }

    fn busy(&self) -> bool {
        self.result.is_some()
    }

    fn full(&self) -> bool {
        true
    }

    fn draw(&mut self, b: &mut Buf) {
        let (w, h) = (b.w, b.h - 2);
        self.page = h.max(1) as u64;
        // The place in the file stays when the window gets wider.
        let wide = if w >= 11 + 2 * 66 { 16 } else { 8 };
        if !matches!(self.found, Found::Lines(_)) {
            self.top = self.top * self.wide / wide;
        }
        self.wide = wide;
        b.fill(Rect::new(0, 0, w, b.h), ' ', 0x1B);
        b.cursor = None;
        let names = self.path.each_ref().map(|p| p.display().to_string());
        let half = (w - 1) / 2;
        b.fill(Rect::new(0, 0, w, 1), ' ', 0x30);
        let state = match &self.found {
            _ if self.result.is_some() => String::new(),
            Found::Lines(l) => format!(" {} differences ", l.marks.len()),
            Found::Bytes(d) => format!(" {}{} places ", d.marks.len(), if d.more { "+" } else { "" }),
            Found::Same => String::new(),
        };
        let sw = width(&state);
        b.text(1, 0, half - 1, &cut_left(&names[0], half - 1), 0x30);
        b.text(half + 1, 0, w - half - 1 - sw, &cut_left(&names[1], w - half - 2 - sw), 0x30);
        b.text(w - sw, 0, sw, &state, 0x30);
        if self.result.is_some() {
            if self.since.elapsed() > Duration::from_millis(200) {
                b.text(2, 2, w - 4, "Comparing...", 0x1B);
            }
        } else if let Found::Lines(l) = &self.found {
            self.draw_lines(b, l, h);
        } else {
            self.draw_bytes(b, h);
        }
        let text = matches!(self.found, Found::Lines(_));
        let (space, case) = match text {
            true => (if self.rules.spaces { "Spaces" } else { "NoSpac" }, if self.rules.case { "Case" } else { "NoCase" }),
            false => ("", ""),
        };
        crate::app::key_bar(b, &["Help", "", "Quit", if text { "Hex" } else if self.hex { "Text" } else { "" }, space, case, "Prev", "Next", "", "Quit"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(a: &[u8], b: &[u8]) -> (tempfile::TempDir, Diff) {
        let d = tempfile::tempdir().unwrap();
        let p = ["a", "b"].map(|n| d.path().join(n));
        std::fs::write(&p[0], a).unwrap();
        std::fs::write(&p[1], b).unwrap();
        let f = Diff::open(p).unwrap();
        (d, f)
    }

    fn wait(d: &mut Diff) -> Wish {
        while d.busy() {
            let w = d.tick();
            if !matches!(w, Wish::Nothing) {
                return w;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Wish::Nothing
    }

    #[test]
    fn texts() {
        let (_d, mut f) = open(b"one\ntwo\nthree\nfour\n", "one\r\nTWO \r\nthree\r\nnew\r\nfour\r\n".as_bytes());
        wait(&mut f);
        let rows = |f: &Diff| match &f.found {
            Found::Lines(l) => (l.rows.clone(), l.marks.clone()),
            _ => panic!(),
        };
        let s = |a: u32, b: u32| (Some(a), Some(b));
        assert_eq!(rows(&f), (vec![s(0, 0), s(1, 1), s(2, 2), (None, Some(3)), s(3, 4)], vec![1, 3]));
        let mut b = Buf::new(60, 10);
        f.draw(&mut b);
        assert!(b.row(2).contains("2 two") && b.row(2).contains("× 2 TWO"), "{}", b.row(2));
        f.key(Key::plain(K::F(5)));
        f.key(Key::plain(K::Esc));
        wait(&mut f);
        f.key(Key::plain(K::F(6)));
        wait(&mut f);
        assert_eq!(rows(&f).1, [3]);
        f.key(Key::plain(K::F(4)));
        wait(&mut f);
        assert!(matches!(&f.found, Found::Bytes(_)));
        f.draw(&mut b);
    }

    #[test]
    fn bytes() {
        let mut x = vec![0u8; 3 * BLOCK];
        let mut y = x.clone();
        (x[5], x[BLOCK + 1], x[BLOCK + 9]) = (1, 2, 3);
        y.push(0);
        let (_d, mut f) = open(&x, &y);
        wait(&mut f);
        let Found::Bytes(d) = &f.found else { panic!() };
        let n = BLOCK as u64;
        assert_eq!(d.marks, [(5, 6), (n + 1, n + 10), (3 * n, 3 * n + 1)]);
        let mut b = Buf::new(80, 20);
        f.draw(&mut b);
        f.key(Key::plain(K::F(8)));
        assert_eq!(f.top, n / 8 - 3);
        f.draw(&mut b);
        assert!(b.row(4).starts_with("000100000"), "{}", b.row(4));
        let (_d, mut f) = open(&x, &x);
        assert!(matches!(wait(&mut f), Wish::End(..)));
    }
}
