//! Character cell screen: everything the program shows is drawn into a [`Buf`].
use crate::picture::{Pic, OUTSIDE};
use unicode_normalization::UnicodeNormalization;
use unicode_width::UnicodeWidthChar;

/// Colour of a cell. `Idx` is a VGA text mode colour (0..=15, VGA order: 1 = blue, 4 = red).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Color {
    Idx(u8),
    Rgb(u8, u8, u8),
}

pub type Palette = [(u8, u8, u8); 16];

/// In a cell that belongs to a picture; see `Buf::pics`. Not a character of any text.
pub const PICTURE: char = '\u{fdd0}';

/// The 16 colours of the VGA text mode palette.
pub const VGA: Palette = [
    (0, 0, 0),
    (0, 0, 170),
    (0, 170, 0),
    (0, 170, 170),
    (170, 0, 0),
    (170, 0, 170),
    (170, 85, 0),
    (170, 170, 170),
    (85, 85, 85),
    (85, 85, 255),
    (85, 255, 85),
    (85, 255, 255),
    (255, 85, 85),
    (255, 85, 255),
    (255, 255, 85),
    (255, 255, 255),
];

impl Color {
    pub fn rgb(self, colors: &Palette) -> (u8, u8, u8) {
        match self {
            Color::Idx(i) => colors[(i & 15) as usize],
            Color::Rgb(r, g, b) => (r, g, b),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    /// `'\0'` marks the right half of a double width character.
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
}

impl Cell {
    /// Builds a cell from a DOS attribute byte (high nibble background, low nibble foreground).
    pub fn new(ch: char, attr: u8) -> Cell {
        Cell { ch, fg: Color::Idx(attr & 15), bg: Color::Idx(attr >> 4) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn centered(w: i32, h: i32, sw: i32, sh: i32) -> Rect {
        Rect::new(((sw - w) / 2).max(0), ((sh - h) / 2).max(0), w, h)
    }
}

#[derive(Clone, PartialEq)]
pub struct Buf {
    pub w: i32,
    pub h: i32,
    pub cells: Vec<Cell>,
    pub cursor: Option<(i32, i32)>,
    pub colors: Palette,
    pub pics: Vec<Pic>,
}

impl Buf {
    pub fn new(w: i32, h: i32) -> Buf {
        let (w, h) = (w.max(1), h.max(1));
        Buf { w, h, cells: vec![Cell::new(' ', 7); (w * h) as usize], cursor: None, colors: VGA, pics: vec![] }
    }
    pub fn get(&self, x: i32, y: i32) -> Cell {
        self.cells[(y * self.w + x) as usize]
    }
    pub fn set(&mut self, x: i32, y: i32, c: Cell) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.cells[(y * self.w + x) as usize] = c;
        }
    }
    /// Draws the pictures with characters, for terminals: each cell holds two pixels, one above the other.
    pub fn half_blocks(&mut self) {
        for p in std::mem::take(&mut self.pics) {
            let (w, h) = (p.area.w as usize, p.area.h as usize);
            // A cell counts as 8 x 16 pixels (`App::cell`).
            let px = p.render(w, 2 * h, 0.125);
            for y in 0..h {
                for x in 0..w {
                    let (cx, cy) = (p.area.x + x as i32, p.area.y + y as i32);
                    if cx < self.w && cy < self.h && self.get(cx, cy).ch == PICTURE {
                        let back = self.get(cx, cy).bg;
                        let c = |v: u32| if v == OUTSIDE { back } else { Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) };
                        self.set(cx, cy, Cell { ch: '▀', fg: c(px[2 * y * w + x]), bg: c(px[(2 * y + 1) * w + x]) });
                    }
                }
            }
        }
    }
    pub fn put(&mut self, x: i32, y: i32, ch: char, attr: u8) {
        self.set(x, y, Cell::new(ch, attr));
    }
    /// Writes at most `max` columns of text and returns the number of columns used.
    pub fn text(&mut self, x: i32, y: i32, max: i32, s: &str, attr: u8) -> i32 {
        let mut n = 0;
        for ch in s.nfc() {
            let (ch, w) = printable(ch);
            if w == 0 {
                continue;
            }
            if n + w > max {
                break;
            }
            self.put(x + n, y, ch, attr);
            if w == 2 {
                self.put(x + n + 1, y, '\0', attr);
            }
            n += w;
        }
        n
    }
    pub fn fill(&mut self, r: Rect, ch: char, attr: u8) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.put(x, y, ch, attr);
            }
        }
    }
    pub fn frame(&mut self, r: Rect, double: bool, attr: u8) {
        let c: [char; 6] = if double {
            ['╔', '╗', '╚', '╝', '═', '║']
        } else {
            ['┌', '┐', '└', '┘', '─', '│']
        };
        let (x2, y2) = (r.x + r.w - 1, r.y + r.h - 1);
        for x in r.x + 1..x2 {
            self.put(x, r.y, c[4], attr);
            self.put(x, y2, c[4], attr);
        }
        for y in r.y + 1..y2 {
            self.put(r.x, y, c[5], attr);
            self.put(x2, y, c[5], attr);
        }
        self.put(r.x, r.y, c[0], attr);
        self.put(x2, r.y, c[1], attr);
        self.put(r.x, y2, c[2], attr);
        self.put(x2, y2, c[3], attr);
    }
    /// The classic drop shadow: two columns to the right, one row below.
    pub fn shadow(&mut self, r: Rect) {
        let mut dim = |x: i32, y: i32| {
            if x >= 0 && y >= 0 && x < self.w && y < self.h {
                let c = &mut self.cells[(y * self.w + x) as usize];
                c.fg = Color::Idx(8);
                c.bg = Color::Idx(0);
            }
        };
        for y in r.y + 1..r.y + r.h {
            dim(r.x + r.w, y);
            dim(r.x + r.w + 1, y);
        }
        for x in r.x + 2..r.x + r.w + 2 {
            dim(x, r.y + r.h);
        }
    }
    /// Plain text of one row, for tests.
    pub fn row(&self, y: i32) -> String {
        (0..self.w).map(|x| self.get(x, y).ch).filter(|c| *c != '\0').collect()
    }
    pub fn dump(&self) -> String {
        (0..self.h).map(|y| self.row(y) + "\n").collect()
    }
}

/// Replaces control characters and returns the column width.
pub fn printable(ch: char) -> (char, i32) {
    match ch {
        '\0'..='\x1f' | '\x7f'..='\u{9f}' => ('·', 1),
        _ => (ch, ch.width().unwrap_or(0) as i32),
    }
}

pub fn width(s: &str) -> i32 {
    s.nfc().map(|c| printable(c).1).sum()
}

/// Cuts text to `max` columns, marking the cut with `…` at the end.
pub fn cut(s: &str, max: i32) -> String {
    if width(s) <= max {
        return s.nfc().collect();
    }
    let mut out = String::new();
    let mut n = 0;
    for c in s.nfc() {
        let w = printable(c).1;
        if n + w > max - 1 {
            break;
        }
        n += w;
        out.push(c);
    }
    if max > 0 {
        out.push('…');
    }
    out
}

/// Cuts text to `max` columns, keeping its end. Used for paths.
pub fn cut_left(s: &str, max: i32) -> String {
    if width(s) <= max {
        return s.nfc().collect();
    }
    let mut out: Vec<char> = Vec::new();
    let mut n = 0;
    for c in s.nfc().collect::<Vec<_>>().into_iter().rev() {
        let w = printable(c).1;
        if n + w > max - 1 {
            break;
        }
        n += w;
        out.push(c);
    }
    if max > 0 {
        out.push('…');
    }
    out.iter().rev().collect()
}

/// `1234567` -> `1,234,567`
pub fn commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
