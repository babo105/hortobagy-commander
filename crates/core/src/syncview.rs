//! The window of the directory comparison: one line for each file, with the direction in the middle.
use crate::cell::*;
use crate::key::*;
use crate::ops::{Row, Way};
use crate::panel::short_size;
use crate::vfs::Meta;

pub enum SyncOut {
    Open,
    Close,
    Start,
}

pub struct SyncView {
    pub rows: Vec<Row>,
    pub title: [String; 2],
    /// Equal files are shown, too.
    all: bool,
    /// Rows on the screen, as indices.
    shown: Vec<usize>,
    cur: usize,
    top: usize,
    page: usize,
    area: Rect,
}

/// What the chosen directions mean together.
#[derive(Default)]
pub struct Sum {
    /// Files and bytes to the right and to the left.
    pub copy: [(u64, u64); 2],
    pub delete: u64,
}

fn side(m: &Option<Meta>) -> String {
    match m {
        None => String::new(),
        Some(m) if m.dir => "►SUB-DIR◄".into(),
        Some(m) => {
            let t = m.time.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%y-%m-%d %H:%M").to_string());
            format!("{} {}", short_size(m.len), t.unwrap_or_default())
        }
    }
}

impl SyncView {
    pub fn new(rows: Vec<Row>, title: [String; 2]) -> SyncView {
        let mut v = SyncView { rows, title, all: false, shown: vec![], cur: 0, top: 0, page: 1, area: Rect::default() };
        v.choose();
        v
    }

    fn choose(&mut self) {
        let at = self.shown.get(self.cur).copied().unwrap_or(0);
        self.shown = (0..self.rows.len()).filter(|i| self.all || !self.rows[*i].same).collect();
        self.cur = self.shown.iter().position(|i| *i >= at).unwrap_or(0);
    }

    pub fn sum(&self) -> Sum {
        let mut s = Sum::default();
        for r in &self.rows {
            let (i, m) = match r.way {
                Way::Right => (0, &r.meta[0]),
                Way::Left => (1, &r.meta[1]),
                Way::Stay => continue,
            };
            match m {
                Some(m) => {
                    s.copy[i].0 += 1;
                    s.copy[i].1 += m.len;
                }
                None => s.delete += 1,
            }
        }
        s
    }

    fn set(&mut self, w: Way) {
        if let Some(r) = self.shown.get(self.cur).map(|i| &mut self.rows[*i]).filter(|r| !r.clash) {
            r.way = w;
        }
        self.step(1);
    }

    fn step(&mut self, d: isize) {
        self.cur = self.cur.saturating_add_signed(d).min(self.shown.len().saturating_sub(1));
    }

    pub fn key(&mut self, k: Key) -> SyncOut {
        let page = self.page as isize;
        match k.k {
            K::Esc | K::F(10) => return SyncOut::Close,
            K::Enter | K::F(5) => return SyncOut::Start,
            K::Up => self.step(-1),
            K::Down => self.step(1),
            K::PgUp => self.step(-page),
            K::PgDn => self.step(page),
            K::Home => self.cur = 0,
            K::End => self.step(isize::MAX),
            K::Right => self.set(Way::Right),
            K::Left => self.set(Way::Left),
            K::Ins | K::Char(' ') => self.set(Way::Stay),
            K::F(2) => {
                self.all = !self.all;
                self.choose();
            }
            _ => {}
        }
        SyncOut::Open
    }

    pub fn mouse(&mut self, m: Mouse, _x: i32, y: i32) {
        match m {
            Mouse::WheelUp => self.step(-3),
            Mouse::WheelDown => self.step(3),
            Mouse::Left if y >= self.area.y && y < self.area.y + self.area.h => {
                self.cur = (self.top + (y - self.area.y) as usize).min(self.shown.len().saturating_sub(1));
            }
            _ => {}
        }
    }

    pub fn draw(&mut self, b: &mut Buf) {
        let (w, h) = (b.w, b.h);
        let r = Rect::new(0, 0, w, h - 1);
        b.fill(r, ' ', 0x1B);
        b.frame(r, true, 0x1B);
        let half = (w - 5) / 2;
        // Size and time need 24 columns on each side; the name gets the rest.
        let info = if w >= 100 { 24 } else { 9.min(half) };
        let name = (w - 2 - 2 * info - 5).max(4);
        for (i, x) in [(0, 2), (1, w / 2 + 2)] {
            b.text(x, 0, half - 2, &format!(" {} ", cut_left(&self.title[i], half - 6)), 0x1B);
        }
        let area = Rect::new(1, 1, w - 2, (h - 5).max(1));
        self.area = area;
        self.page = area.h as usize;
        self.top = self.top.clamp((self.cur + 1).saturating_sub(self.page), self.cur);
        for k in 0..self.page {
            let Some(i) = self.shown.get(self.top + k) else { break };
            let row = &self.rows[*i];
            let y = area.y + k as i32;
            let at = if self.top + k == self.cur { 0x30 } else { 0x1B };
            b.fill(Rect::new(1, y, w - 2, 1), ' ', at);
            b.text(1, y, name, &cut_left(&row.name, name), at);
            let (sign, color) = match row.way {
                _ if row.clash => (" ! ", 0x1C),
                _ if row.same => (" = ", 0x1B),
                Way::Stay => (" ≠ ", 0x1E),
                Way::Right if row.deletes() => (" ×»", 0x1C),
                Way::Left if row.deletes() => ("«× ", 0x1C),
                Way::Right => (" ──»", 0x1F),
                Way::Left => ("«── ", 0x1F),
            };
            let x = 1 + name;
            for (j, x) in [(0, x), (1, x + info + 5)] {
                let s = side(&row.meta[j]);
                // On a narrow screen there is no room for the time.
                let s = if info < 24 { s.split(' ').next().unwrap_or("").to_string() } else { s };
                let sw = width(&s).min(info);
                b.text(x + info - sw, y, sw, &s, at);
            }
            b.text(x + info + 1, y, 4, sign, if at == 0x30 { 0x30 } else { color });
        }
        let y = h - 4;
        for x in 1..w - 1 {
            b.put(x, y, '─', 0x1B);
        }
        let s = self.sum();
        let part = |(n, bytes): (u64, u64)| format!("{} files, {} bytes", commas(n), commas(bytes));
        let text = format!("»  {}   «  {}   ×  {}", part(s.copy[0]), part(s.copy[1]), commas(s.delete));
        b.text(2, y + 1, w - 4, &text, 0x1E);
        b.cursor = None;
        crate::app::key_bar(b, &["", if self.all { "Differ" } else { "All" }, "", "", "Start", "", "", "", "", "Quit"]);
    }
}
