//! One line text input used by the command line and by dialogs.
use crate::cell::{printable, Buf};
use crate::key::{Key, K};

#[derive(Clone, Default, Debug)]
pub struct LineEdit {
    pub t: Vec<char>,
    pub cur: usize,
    scroll: usize,
    /// The preset text is replaced by the first typed character.
    pub fresh: bool,
}

impl LineEdit {
    pub fn new(s: &str) -> LineEdit {
        let t: Vec<char> = s.chars().collect();
        LineEdit { cur: t.len(), fresh: !t.is_empty(), t, scroll: 0 }
    }
    pub fn text(&self) -> String {
        self.t.iter().collect()
    }
    pub fn set(&mut self, s: &str) {
        self.t = s.chars().collect();
        self.cur = self.t.len();
        self.scroll = 0;
        self.fresh = false;
    }
    pub fn clear(&mut self) {
        self.set("");
    }
    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }
    pub fn insert(&mut self, s: &str) {
        if self.fresh {
            self.clear();
        }
        for c in s.chars().filter(|c| !c.is_control()) {
            self.t.insert(self.cur, c);
            self.cur += 1;
        }
    }
    fn word_left(&self) -> usize {
        let mut i = self.cur;
        while i > 0 && !self.t[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && self.t[i - 1].is_alphanumeric() {
            i -= 1;
        }
        i
    }
    fn word_right(&self) -> usize {
        let mut i = self.cur;
        while i < self.t.len() && self.t[i].is_alphanumeric() {
            i += 1;
        }
        while i < self.t.len() && !self.t[i].is_alphanumeric() {
            i += 1;
        }
        i
    }
    /// Returns true if the key was used. Arrow keys are included; the command line filters them.
    pub fn key(&mut self, key: Key) -> bool {
        if let Some(c) = key.typed() {
            self.insert(&c.to_string());
            return true;
        }
        if key.alt {
            return false;
        }
        let n = self.t.len();
        match (key.ctrl, key.k) {
            (false, K::Left) | (true, K::Char('s')) => self.cur = self.cur.saturating_sub(1),
            (false, K::Right) | (true, K::Char('d')) => self.cur = (self.cur + 1).min(n),
            (true, K::Left) | (true, K::Char('a')) => self.cur = self.word_left(),
            (true, K::Right) | (true, K::Char('f')) => self.cur = self.word_right(),
            (false, K::Home) => self.cur = 0,
            (false, K::End) => self.cur = n,
            (false, K::Backspace) | (true, K::Char('h')) => {
                if self.cur > 0 {
                    self.cur -= 1;
                    self.t.remove(self.cur);
                }
            }
            (false, K::Del) | (true, K::Char('g')) => {
                if self.cur < n {
                    self.t.remove(self.cur);
                }
            }
            (true, K::Backspace) | (true, K::Char('w')) => {
                let i = self.word_left();
                self.t.drain(i..self.cur);
                self.cur = i;
            }
            (true, K::Char('t')) => {
                let i = self.word_right();
                self.t.drain(self.cur..i);
            }
            (true, K::Char('k')) => self.t.truncate(self.cur),
            (true, K::Char('y')) => self.clear(),
            _ => return false,
        }
        self.fresh = false;
        true
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, b: &mut Buf, x: i32, y: i32, w: i32, attr: u8, fill: char, focus: bool) {
        for i in 0..w {
            b.put(x + i, y, fill, attr);
        }
        if self.cur < self.scroll {
            self.scroll = self.cur;
        }
        let cols = |t: &[char]| t.iter().map(|c| printable(*c).1).sum::<i32>();
        while self.scroll < self.cur && cols(&self.t[self.scroll..self.cur]) >= w {
            self.scroll += 1;
        }
        let shown: String = self.t[self.scroll..].iter().collect();
        b.text(x, y, w, &shown, attr);
        if focus {
            b.cursor = Some((x + cols(&self.t[self.scroll..self.cur]), y));
        }
    }
}
