//! Colour themes: each gives the 16 colours of the VGA text mode another look.
use crate::cell::*;
use crate::key::{Key, Mouse, K};
use crate::window::{Window, Wish};

const fn hex(c: [u32; 16]) -> Palette {
    let mut p = [(0, 0, 0); 16];
    let mut i = 0;
    while i < 16 {
        p[i] = ((c[i] >> 16) as u8, (c[i] >> 8) as u8, c[i] as u8);
        i += 1;
    }
    p
}

/// One colour in different strengths, like the monitors of the time.
const fn mono(r: u32, g: u32, b: u32) -> Palette {
    let light = [6, 14, 60, 48, 28, 50, 55, 66, 24, 60, 80, 72, 88, 84, 100, 100];
    let mut c = [0; 16];
    let mut i = 0;
    while i < 16 {
        let l = light[i];
        c[i] = (r * l / 100) << 16 | (g * l / 100) << 8 | (b * l / 100);
        i += 1;
    }
    hex(c)
}

pub const OWN: &str = "Own colors";

pub const THEMES: [(&str, Palette); 11] = [
    ("Norton", VGA),
    (
        "Midnight",
        hex([
            0x0D1117, 0x161B26, 0x3FB950, 0x4682BE, 0xA62B2B, 0x965ABE, 0xAA7832, 0xC8CED6, 0x5A626E, 0x64A0FA, 0x6EDC82,
            0xAACDEB, 0xFF7873, 0xD296FF, 0xFAC85A, 0xFFFFFF,
        ]),
    ),
    (
        "Paper",
        hex([
            0x1E1E22, 0xFAF7EE, 0x2E8B40, 0x5A96C8, 0xA62020, 0x8A4AA0, 0x8A5A14, 0xE1DED4, 0x787878, 0x3C6EC8, 0x1E8C32,
            0x28324A, 0xC81E1E, 0xA03CB4, 0x960000, 0xFFFFFF,
        ]),
    ),
    (
        "Gruvbox",
        hex([
            0x1D2021, 0x32302F, 0x98971A, 0x5C8A8C, 0x9D1A12, 0xB16286, 0xD65D0E, 0xD5C4A1, 0x7C6F64, 0x83A598, 0xB8BB26,
            0xEBDBB2, 0xFB5A46, 0xD3869B, 0xFABD2F, 0xFBF1C7,
        ]),
    ),
    (
        "Solarized",
        hex([
            0x00212B, 0x073642, 0x859900, 0x2A8C94, 0xB02A28, 0xD33682, 0xCB4B16, 0xB4C0C0, 0x586E75, 0x268BD2, 0xA4BC10,
            0xB0BFBF, 0xF0625F, 0x8C90E0, 0xE6B414, 0xFDF6E3,
        ]),
    ),
    (
        "Nord",
        hex([
            0x20242D, 0x2E3440, 0xA3BE8C, 0x5E8CB0, 0x9C424C, 0xB48EAD, 0xD08770, 0xD8DEE9, 0x5A6478, 0x81A1C1, 0xB4D29C,
            0xCFDCEA, 0xE88A92, 0xC8A0C0, 0xF0D090, 0xF6F8FC,
        ]),
    ),
    (
        "Puszta",
        hex([
            0x1C1408, 0x3A2A14, 0x7C9A3C, 0xB07838, 0x9C2C14, 0xA05A70, 0xC08030, 0xE8D8B0, 0x7A6648, 0x88A8C0, 0xA8C850,
            0xF0DCA8, 0xFF7850, 0xE09CB0, 0xFFD040, 0xFFFAEC,
        ]),
    ),
    (
        "Laptop",
        hex([
            0x000000, 0x000000, 0x909090, 0x808080, 0x505050, 0x909090, 0x909090, 0xAAAAAA, 0x555555, 0x909090, 0xC0C0C0,
            0xAAAAAA, 0xFFFFFF, 0xC0C0C0, 0xFFFFFF, 0xFFFFFF,
        ]),
    ),
    ("Green monitor", mono(60, 255, 100)),
    ("Amber monitor", mono(255, 190, 40)),
    (
        "High contrast",
        hex([
            0x000000, 0x000000, 0x00FF00, 0x0090B0, 0xC00000, 0xFF60FF, 0xFFA000, 0xFFFFFF, 0x808080, 0x60A0FF, 0x00FF00,
            0xFFFFFF, 0xFF7070, 0xFF80FF, 0xFFFF00, 0xFFFFFF,
        ]),
    ),
];

/// What the colours are used for.
const USES: [&str; 16] = [
    "Command line, dark text",
    "Panels",
    "Green",
    "Cursor, menus, key bar",
    "Error windows",
    "Magenta",
    "Brown",
    "Windows, output text",
    "Shadow",
    "Bright blue",
    "Bright green",
    "Text of the panels",
    "Warnings",
    "Bright magenta",
    "Selected files, titles",
    "Text on the cursor",
];

pub fn colors(name: &str, own: &Palette) -> Palette {
    match THEMES.iter().find(|t| t.0 == name) {
        Some(t) => t.1,
        None if name == OWN => *own,
        None => VGA,
    }
}

pub fn format(p: &Palette) -> String {
    p.iter().map(|(r, g, b)| format!("{r:02X}{g:02X}{b:02X}")).collect::<Vec<_>>().join(" ")
}

pub fn parse(s: &str) -> Option<Palette> {
    let mut p = VGA;
    let v: Option<Vec<u32>> = s.split_whitespace().map(|x| u32::from_str_radix(x, 16).ok()).collect();
    let v = v.filter(|v| v.len() == 16)?;
    for (o, c) in p.iter_mut().zip(v) {
        *o = ((c >> 16) as u8, (c >> 8) as u8, c as u8);
    }
    Some(p)
}

/// The window of the colours. The screen shows each change at once.
pub struct Colors {
    now: Palette,
    own: Palette,
    /// Line of the theme list; the last one is the user's own.
    theme: usize,
    color: usize,
    /// Red, green, blue.
    part: usize,
    /// 0 is the list of themes, 1 the colours, 2 the strength of the parts.
    focus: usize,
    /// Hexadecimal digits typed so far.
    typed: String,
    at: Rect,
}

const HIGH: i32 = 24;

impl Colors {
    pub fn new(name: &str, own: Palette) -> Colors {
        let theme = if name == OWN { THEMES.len() } else { THEMES.iter().position(|t| t.0 == name).unwrap_or(0) };
        let now = colors(name, &own);
        Colors { now, own, theme, color: 1, part: 0, focus: 0, typed: String::new(), at: Rect::default() }
    }

    fn choose(&mut self, i: usize) {
        self.theme = i.min(THEMES.len());
        self.now = THEMES.get(self.theme).map_or(self.own, |t| t.1);
    }

    /// Changing a colour of a ready theme starts the own colours from there.
    fn set(&mut self, c: (u8, u8, u8)) {
        self.now[self.color] = c;
        self.own = self.now;
        self.theme = THEMES.len();
    }

    fn part(&mut self) -> &mut u8 {
        let c = &mut self.now[self.color];
        [&mut c.0, &mut c.1, &mut c.2].into_iter().nth(self.part).unwrap()
    }

    fn change(&mut self, d: i32) {
        let p = self.part();
        *p = (*p as i32 + d).clamp(0, 255) as u8;
        self.set(self.now[self.color]);
    }

    fn step(&mut self, d: i32) {
        self.typed.clear();
        let go = |v: usize, n: usize| (v as i32 + d).clamp(0, n as i32 - 1) as usize;
        match self.focus {
            0 => self.choose(go(self.theme, THEMES.len() + 1)),
            1 => self.color = go(self.color, 16),
            _ => self.part = go(self.part, 3),
        }
    }
}

impl Window for Colors {
    fn key(&mut self, key: Key) -> Wish {
        match key.k {
            K::Esc | K::F(10) => return Wish::Close,
            K::F(1) => return Wish::Help,
            K::Enter => {
                let name = THEMES.get(self.theme).map_or(OWN, |t| t.0);
                return Wish::Colors(name.into(), self.own);
            }
            K::Tab => self.focus = (self.focus + if key.shift { 2 } else { 1 }) % 3,
            K::Up => self.step(-1),
            K::Down => self.step(1),
            K::Home => self.step(-99),
            K::End => self.step(99),
            K::Left | K::Right if self.focus == 2 => {
                let n = if key.ctrl || key.shift { 1 } else { 5 };
                self.change(if key.k == K::Left { -n } else { n });
            }
            K::PgUp if self.focus == 2 => self.change(-32),
            K::PgDn if self.focus == 2 => self.change(32),
            K::Left => self.focus = 0,
            K::Right => self.focus += 1,
            K::Backspace => drop(self.typed.pop()),
            K::Char(c) if c.is_ascii_hexdigit() && !key.ctrl && !key.alt && self.focus > 0 => {
                self.typed.push(c.to_ascii_uppercase());
                if self.typed.len() == 6 {
                    let v = u32::from_str_radix(&self.typed, 16).unwrap();
                    self.typed.clear();
                    self.set(((v >> 16) as u8, (v >> 8) as u8, v as u8));
                }
            }
            _ => {}
        }
        Wish::Nothing
    }

    fn paste(&mut self, s: &str) {
        let s = s.trim().trim_start_matches('#');
        if s.len() == 6 {
            if let Ok(v) = u32::from_str_radix(s, 16) {
                self.set(((v >> 16) as u8, (v >> 8) as u8, v as u8));
            }
        }
    }

    fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> Wish {
        let (x, y) = (x - self.at.x, y - self.at.y);
        match m {
            Mouse::WheelUp => self.step(-1),
            Mouse::WheelDown => self.step(1),
            Mouse::Left if y >= 2 && x >= 2 => {
                self.typed.clear();
                let row = (y - 2) as usize;
                if x < 21 && row <= THEMES.len() {
                    self.focus = 0;
                    self.choose(row);
                } else if x >= 21 && row < 16 {
                    self.focus = 1;
                    self.color = row;
                } else if x >= 25 && (17..20).contains(&row) {
                    self.focus = 2;
                    self.part = row - 17;
                    let v = ((x - 25) * 255 / 31).clamp(0, 255);
                    let old = *self.part() as i32;
                    self.change(v - old);
                }
            }
            _ => {}
        }
        Wish::Nothing
    }

    fn colors(&self) -> Option<Palette> {
        Some(self.now)
    }

    fn draw(&mut self, b: &mut Buf) {
        let r = Rect::centered(66, HIGH, b.w, b.h);
        self.at = r;
        b.shadow(r);
        b.fill(r, ' ', 0x70);
        b.frame(r, true, 0x70);
        b.text(r.x + 28, r.y, r.w, " Colors ", 0x70);
        let y = r.y + 2;
        let line = |on: bool, here: bool| if on && here { 0x0F } else if on { 0x30 } else { 0x70 };
        for i in 0..=THEMES.len() {
            let a = line(i == self.theme, self.focus == 0);
            b.fill(Rect::new(r.x + 2, y + i as i32, 18, 1), ' ', a);
            b.text(r.x + 3, y + i as i32, 16, THEMES.get(i).map_or(OWN, |t| t.0), a);
        }
        for i in 0..16 {
            let (a, y) = (line(i == self.color, self.focus == 1), y + i as i32);
            b.fill(Rect::new(r.x + 21, y, 43, 1), ' ', a);
            for x in 0..4 {
                b.set(r.x + 22 + x, y, Cell { ch: ' ', fg: Color::Idx(0), bg: Color::Idx(i as u8) });
            }
            b.text(r.x + 28, y, 27, USES[i], a);
            let (h, g, l) = self.now[i];
            let s = if i == self.color && !self.typed.is_empty() { format!("{:_<6}", self.typed) } else { format!("{h:02X}{g:02X}{l:02X}") };
            b.text(r.x + 56, y, 7, &s, a);
        }
        let c = self.now[self.color];
        for (i, (n, v)) in [("R", c.0), ("G", c.1), ("B", c.2)].into_iter().enumerate() {
            let a = line(i == self.part, self.focus == 2);
            let y = y + 17 + i as i32;
            b.text(r.x + 22, y, 2, n, a);
            for x in 0..32 {
                b.put(r.x + 25 + x, y, if x <= v as i32 * 31 / 255 { '█' } else { '░' }, 0x70);
            }
            b.text(r.x + 59, y, 4, &format!("{v:>3}"), 0x70);
        }
        b.text(r.x + 3, y + 14, 18, "Tab   next part", 0x70);
        b.text(r.x + 3, y + 15, 18, "Enter save", 0x70);
        b.text(r.x + 3, y + 16, 18, "Esc   cancel", 0x70);
        b.text(r.x + 3, y + 18, 18, "Hex digits set", 0x70);
        b.text(r.x + 3, y + 19, 18, "the color", 0x70);
        b.cursor = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let l = |c: (u8, u8, u8)| {
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2) + 0.05
        };
        let (a, b) = (l(a), l(b));
        if a > b { a / b } else { b / a }
    }

    /// Everything can be read with every theme.
    #[test]
    fn readable() {
        let pairs = [(11, 1, 4.5), (14, 1, 4.0), (12, 1, 3.0), (10, 1, 3.0), (0, 3, 3.0), (15, 3, 2.7), (14, 3, 1.5), (0, 7, 4.5), (15, 0, 4.5), (14, 0, 1.6), (7, 0, 4.5), (15, 4, 4.0)];
        let mut bad = String::new();
        for (n, p) in &THEMES {
            for (f, g, least) in pairs {
                let c = contrast(p[f], p[g]);
                if c < least {
                    bad += &format!("{n}: {f} on {g} is {c:.1}, not {least}\n");
                }
            }
        }
        assert!(bad.is_empty(), "\n{bad}");
    }

    #[test]
    fn own_colors() {
        let mut c = Colors::new("Paper", VGA);
        c.key(Key::plain(K::Tab));
        "10a0FF".chars().for_each(|k| drop(c.key(Key::plain(K::Char(k)))));
        let Wish::Colors(n, p) = c.key(Key::plain(K::Enter)) else { panic!() };
        assert_eq!((n.as_str(), p[1], p[11]), (OWN, (0x10, 0xA0, 0xFF), THEMES[2].1[11]));
        assert_eq!(parse(&format(&p)), Some(p));
        assert_eq!(parse("12 zz"), None);
        c.key(Key::plain(K::Tab));
        c.key(Key::plain(K::Left));
        assert_eq!(c.colors().unwrap()[1].0, 0x0B);
    }
}
