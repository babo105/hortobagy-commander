//! Modal dialog boxes, list boxes and the pull-down menu.
use crate::cell::*;
use crate::edit::LineEdit;
use crate::key::{Key, Mouse, K};

pub enum Item {
    Text(String),
    Input(LineEdit),
    /// Shown as stars.
    Secret(LineEdit),
    Check(String, bool),
}

pub struct Dialog {
    pub title: String,
    /// Warnings and errors are red, as in the original.
    pub red: bool,
    pub items: Vec<Item>,
    pub buttons: Vec<String>,
    /// Position among the inputs, check boxes and buttons.
    focus: usize,
    area: Rect,
    spots: Vec<(Rect, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Out {
    Open,
    Cancel,
    Pick(usize),
}

impl Dialog {
    pub fn new(title: &str, items: Vec<Item>, buttons: &[&str]) -> Dialog {
        Dialog {
            title: title.into(),
            red: false,
            items,
            buttons: buttons.iter().map(|s| s.to_string()).collect(),
            focus: 0,
            area: Rect::default(),
            spots: vec![],
        }
    }
    pub fn red(mut self) -> Dialog {
        self.red = true;
        self
    }
    /// Enter and the hot keys of the buttons work at once.
    pub fn focus_button(&mut self) {
        self.focus = self.fields().len();
    }
    fn fields(&self) -> Vec<usize> {
        (0..self.items.len()).filter(|i| !matches!(self.items[*i], Item::Text(_))).collect()
    }
    pub fn input(&self, n: usize) -> String {
        self.items
            .iter()
            .filter_map(|i| if let Item::Input(e) | Item::Secret(e) = i { Some(e.text()) } else { None })
            .nth(n)
            .unwrap_or_default()
    }
    pub fn check(&self, n: usize) -> bool {
        self.items.iter().filter_map(|i| if let Item::Check(_, c) = i { Some(*c) } else { None }).nth(n) == Some(true)
    }
    fn field(&mut self) -> Option<&mut Item> {
        let i = *self.fields().get(self.focus)?;
        self.items.get_mut(i)
    }

    pub fn paste(&mut self, s: &str) {
        if let Some(Item::Input(e) | Item::Secret(e)) = self.field() {
            e.insert(s);
        }
    }

    pub fn key(&mut self, key: Key) -> Out {
        let nf = self.fields().len();
        let n = nf + self.buttons.len();
        let on_button = self.focus >= nf;
        match key.k {
            K::Esc | K::F(10) => return Out::Cancel,
            K::Enter => return Out::Pick(if on_button { self.focus - nf } else { 0 }),
            K::Tab if key.shift => self.focus = (self.focus + n - 1) % n,
            K::Tab | K::Down => self.focus = (self.focus + 1) % n,
            K::Up => self.focus = (self.focus + n - 1) % n,
            K::Left if on_button => self.focus = if self.focus == nf { n - 1 } else { self.focus - 1 },
            K::Right if on_button => self.focus = if self.focus + 1 == n { nf } else { self.focus + 1 },
            _ => {
                match self.field() {
                    Some(Item::Input(e) | Item::Secret(e)) => {
                        e.key(key);
                        return Out::Open;
                    }
                    Some(Item::Check(_, c)) if key.k == K::Char(' ') => {
                        *c = !*c;
                        return Out::Open;
                    }
                    _ => {}
                }
                if key.k == K::Char(' ') && on_button {
                    return Out::Pick(self.focus - nf);
                }
                if let K::Char(c) = key.k {
                    let c = c.to_lowercase().next();
                    if let Some(i) = self.buttons.iter().position(|b| b.to_lowercase().chars().next() == c) {
                        return Out::Pick(i);
                    }
                }
            }
        }
        Out::Open
    }

    pub fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> Out {
        if m != Mouse::Left {
            return Out::Open;
        }
        let nf = self.fields().len();
        if let Some((_, f)) = self.spots.iter().find(|(r, _)| r.has(x, y)).copied() {
            self.focus = f;
            if f >= nf {
                return Out::Pick(f - nf);
            }
            if let Some(Item::Check(_, c)) = self.field() {
                *c = !*c;
            }
        }
        Out::Open
    }

    pub fn draw(&mut self, b: &mut Buf) {
        let (at, hot, inp) = if self.red { (0x4F, 0x70, 0x70) } else { (0x70, 0x0F, 0x30) };
        let bw: i32 = self.buttons.iter().map(|s| width(s) + 6).sum::<i32>() - 2;
        let mut w = bw.max(width(&self.title) + 4);
        for i in &self.items {
            w = w.max(match i {
                Item::Text(s) => width(s),
                Item::Input(_) | Item::Secret(_) => 56,
                Item::Check(s, _) => width(s) + 4,
            });
        }
        let inner = w.min(b.w - 12);
        let h = self.items.len() as i32 + 6;
        let r = Rect::centered(inner + 10, h, b.w, b.h - 2);
        self.area = r;
        self.spots.clear();
        b.shadow(r);
        b.fill(r, ' ', at);
        b.frame(Rect::new(r.x + 3, r.y + 1, r.w - 6, r.h - 2), true, at);
        let t = format!(" {} ", self.title);
        b.text(r.x + (r.w - width(&t)) / 2, r.y + 1, r.w, &t, at);
        let (x, mut y) = (r.x + 5, r.y + 2);
        let mut f = 0;
        b.cursor = None;
        for i in &mut self.items {
            match i {
                Item::Text(s) => {
                    let s = cut(s, inner);
                    b.text(x + (inner - width(&s)) / 2, y, inner, &s, at);
                }
                Item::Input(e) => {
                    e.draw(b, x, y, inner, inp, '·', f == self.focus);
                    self.spots.push((Rect::new(x, y, inner, 1), f));
                    f += 1;
                }
                Item::Secret(e) => {
                    let mut stars = e.clone();
                    stars.t.iter_mut().for_each(|c| *c = '*');
                    stars.draw(b, x, y, inner, inp, '·', f == self.focus);
                    self.spots.push((Rect::new(x, y, inner, 1), f));
                    f += 1;
                }
                Item::Check(s, c) => {
                    let s = format!("[{}] {s}", if *c { 'x' } else { ' ' });
                    b.text(x, y, inner, &s, if f == self.focus { hot } else { at });
                    if f == self.focus {
                        b.cursor = Some((x + 1, y));
                    }
                    self.spots.push((Rect::new(x, y, inner, 1), f));
                    f += 1;
                }
            }
            y += 1;
        }
        y += 1;
        let mut bx = r.x + (r.w - bw) / 2;
        for s in &self.buttons {
            let s = format!("[ {s} ]");
            b.text(bx, y, r.w, &s, if f == self.focus { hot } else { at });
            self.spots.push((Rect::new(bx, y, width(&s), 1), f));
            bx += width(&s) + 2;
            f += 1;
        }
    }
}

/// A scrolling list: drives, history, user menu, search results, help.
pub struct ListBox {
    pub title: String,
    pub items: Vec<String>,
    /// Hot key of each line, if any.
    pub hot: Vec<Option<char>>,
    pub cur: usize,
    top: usize,
    rows: usize,
    pub plain: bool,
    area: Rect,
}

impl ListBox {
    pub fn new(title: &str, items: Vec<String>) -> ListBox {
        ListBox {
            title: title.into(),
            hot: vec![None; items.len()],
            items,
            cur: 0,
            top: 0,
            rows: 1,
            plain: false,
            area: Rect::default(),
        }
    }
    pub fn key(&mut self, key: Key) -> Out {
        let last = self.items.len().saturating_sub(1);
        if self.plain {
            let max = self.items.len().saturating_sub(self.rows);
            self.top = match key.k {
                K::Up => self.top.saturating_sub(1),
                K::Down => self.top + 1,
                K::PgUp => self.top.saturating_sub(self.rows),
                K::PgDn => self.top + self.rows,
                K::Home => 0,
                K::End => max,
                _ => return Out::Cancel,
            }
            .min(max);
            return Out::Open;
        }
        match key.k {
            K::Esc | K::F(10) => return Out::Cancel,
            K::Enter if !self.items.is_empty() => return Out::Pick(self.cur),
            K::Up => self.cur = if self.cur == 0 { last } else { self.cur - 1 },
            K::Down => self.cur = if self.cur >= last { 0 } else { self.cur + 1 },
            K::PgUp => self.cur = self.cur.saturating_sub(self.rows),
            K::PgDn => self.cur = (self.cur + self.rows).min(last),
            K::Home => self.cur = 0,
            K::End => self.cur = last,
            K::F(n) => {
                if let Some(i) = self.items.iter().position(|s| s.starts_with(&format!("F{n} "))) {
                    return Out::Pick(i);
                }
            }
            K::Char(c) => {
                let c = c.to_uppercase().next();
                if let Some(i) = self.hot.iter().position(|h| h.is_some() && *h == c) {
                    return Out::Pick(i);
                }
            }
            _ => {}
        }
        Out::Open
    }
    pub fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> Out {
        match m {
            Mouse::WheelUp => drop(self.key(Key::plain(K::Up))),
            Mouse::WheelDown => drop(self.key(Key::plain(K::Down))),
            Mouse::Left if !self.area.has(x, y) => return Out::Cancel,
            Mouse::Left if !self.plain && y > self.area.y && y < self.area.y + self.area.h - 1 => {
                let i = self.top + (y - self.area.y - 1) as usize;
                if i < self.items.len() {
                    return Out::Pick(i);
                }
            }
            _ => {}
        }
        Out::Open
    }
    /// Draws into `area`, or centered when it is `None`.
    pub fn draw(&mut self, b: &mut Buf, area: Option<Rect>) {
        let w = self.items.iter().map(|s| width(s)).max().unwrap_or(0).max(width(&self.title) + 2) + 4;
        let r = area.unwrap_or_else(|| {
            let h = (self.items.len() as i32).max(1).min(b.h - 8) + 2;
            Rect::centered(w.min(b.w - 4), h, b.w, b.h - 2)
        });
        self.area = r;
        self.rows = (r.h - 2).max(1) as usize;
        self.cur = self.cur.min(self.items.len().saturating_sub(1));
        if !self.plain {
            self.top = self.top.clamp((self.cur + 1).saturating_sub(self.rows), self.cur);
        }
        let at = if self.plain { 0x70 } else { 0x30 };
        b.shadow(r);
        b.fill(r, ' ', at);
        b.frame(r, true, at);
        let t = format!(" {} ", cut(&self.title, r.w - 6));
        b.text(r.x + (r.w - width(&t)) / 2, r.y, r.w, &t, at);
        for i in 0..self.rows {
            let Some(s) = self.items.get(self.top + i) else { break };
            let on = !self.plain && self.top + i == self.cur;
            let y = r.y + 1 + i as i32;
            let a = if on { 0x0F } else { at };
            b.fill(Rect::new(r.x + 1, y, r.w - 2, 1), ' ', a);
            b.text(r.x + 2, y, r.w - 4, &cut(s, r.w - 4), a);
        }
        b.cursor = None;
    }
}

/// One line of a pull-down menu; an empty label is a separator.
#[derive(Clone)]
pub struct MenuItem<C> {
    pub label: &'static str,
    pub key: &'static str,
    pub checked: bool,
    pub cmd: Option<C>,
}

pub struct Menu<C> {
    pub heads: Vec<&'static str>,
    pub lists: Vec<Vec<MenuItem<C>>>,
    pub head: usize,
    pub cur: usize,
    /// Closed: only the top line is active.
    pub open: bool,
}

pub enum MenuOut<C> {
    Open,
    Close,
    Run(C),
}

impl<C: Copy> Menu<C> {
    fn head_x(&self, i: usize) -> i32 {
        4 + self.heads[..i].iter().map(|h| h.len() as i32 + 6).sum::<i32>()
    }
    fn step(&mut self, d: isize) {
        let l = &self.lists[self.head];
        loop {
            self.cur = (self.cur as isize + d).rem_euclid(l.len() as isize) as usize;
            if l[self.cur].cmd.is_some() {
                break;
            }
        }
    }
    pub fn turn(&mut self, d: isize) {
        self.head = (self.head as isize + d).rem_euclid(self.heads.len() as isize) as usize;
        self.cur = 0;
    }
    pub fn key(&mut self, key: Key) -> MenuOut<C> {
        match key.k {
            K::Esc | K::F(10) | K::F(9) => return MenuOut::Close,
            K::Left => self.turn(-1),
            K::Right => self.turn(1),
            K::Down if !self.open => self.open = true,
            K::Enter if !self.open => self.open = true,
            K::Up if self.open => self.step(-1),
            K::Down => self.step(1),
            K::Home => self.cur = 0,
            K::End => {
                self.cur = 0;
                self.step(-1);
            }
            K::Enter => {
                if let Some(c) = self.lists[self.head][self.cur].cmd {
                    return MenuOut::Run(c);
                }
            }
            K::Char(c) => {
                let c = c.to_ascii_uppercase();
                if self.open {
                    let hit = self.lists[self.head].iter().find(|i| hot(i.label) == Some(c));
                    if let Some(cmd) = hit.and_then(|i| i.cmd) {
                        return MenuOut::Run(cmd);
                    }
                } else if let Some(i) = self.heads.iter().position(|h| h.starts_with(c)) {
                    self.head = i;
                    self.cur = 0;
                    self.open = true;
                }
            }
            _ => {}
        }
        MenuOut::Open
    }
    fn area(&self, bw: i32) -> Rect {
        let l = &self.lists[self.head];
        let w = l.iter().map(|i| i.label.len() + i.key.len()).max().unwrap_or(0) as i32 + 8;
        Rect::new((self.head_x(self.head) - 2).min(bw - w - 2).max(0), 1, w, l.len() as i32 + 2)
    }
    pub fn mouse(&mut self, m: Mouse, x: i32, y: i32, bw: i32) -> MenuOut<C> {
        if m != Mouse::Left {
            return MenuOut::Open;
        }
        if y == 0 {
            if let Some(i) = (0..self.heads.len()).rev().find(|i| x >= self.head_x(*i) - 2) {
                self.head = i;
                self.cur = 0;
                self.open = true;
            }
            return MenuOut::Open;
        }
        let a = self.area(bw);
        if !self.open || !a.has(x, y) {
            return MenuOut::Close;
        }
        match self.lists[self.head].get((y - a.y - 1).max(0) as usize).and_then(|i| i.cmd) {
            Some(c) if y > a.y => MenuOut::Run(c),
            _ => MenuOut::Open,
        }
    }
    pub fn draw(&self, b: &mut Buf) {
        b.fill(Rect::new(0, 0, b.w, 1), ' ', 0x30);
        for (i, h) in self.heads.iter().enumerate() {
            let on = i == self.head;
            let x = self.head_x(i);
            b.text(x - 2, 0, 20, &format!("  {h}  "), if on { 0x0F } else { 0x30 });
            b.put(x, 0, h.chars().next().unwrap(), if on { 0x0E } else { 0x3E });
        }
        b.cursor = None;
        if !self.open {
            return;
        }
        let r = self.area(b.w);
        b.shadow(r);
        b.fill(r, ' ', 0x30);
        b.frame(r, true, 0x30);
        for (i, it) in self.lists[self.head].iter().enumerate() {
            let y = r.y + 1 + i as i32;
            if it.cmd.is_none() {
                b.put(r.x, y, '╟', 0x30);
                b.put(r.x + r.w - 1, y, '╢', 0x30);
                for x in r.x + 1..r.x + r.w - 1 {
                    b.put(x, y, '─', 0x30);
                }
                continue;
            }
            let on = i == self.cur;
            let at = if on { 0x0F } else { 0x3F };
            b.fill(Rect::new(r.x + 1, y, r.w - 2, 1), ' ', at);
            if it.checked {
                b.put(r.x + 1, y, '√', at);
            }
            b.text(r.x + 3, y, r.w, it.label, at);
            if let Some(p) = it.label.find(|c: char| c.is_ascii_uppercase()) {
                b.put(r.x + 3 + p as i32, y, it.label.as_bytes()[p] as char, if on { 0x0E } else { 0x3E });
            }
            b.text(r.x + r.w - 2 - it.key.len() as i32, y, r.w, it.key, at);
        }
    }
}

/// The hot key is the first capital letter of the label.
fn hot(label: &str) -> Option<char> {
    label.chars().find(|c| c.is_ascii_uppercase())
}
