//! How wide letters are. A plugin cannot see the fonts of the computer, but Arial and Times New Roman, or fonts with
//! the same widths, are everywhere.

/// Made by scripts/letter-widths.py, with the same ranges.
static WIDTHS: &[u8] = include_bytes!("widths.bin");
const RANGES: [(u32, u32); 5] = [(0x20, 0x530), (0x2010, 0x2060), (0x20A0, 0x20C0), (0x2100, 0x2130), (0x2190, 0x2200)];

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Family {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl Family {
    /// The family that is most like a font of this name, and how much smaller its letters have to be to need the
    /// same space.
    pub fn like(name: &str) -> (Family, f64) {
        let n = name.to_lowercase();
        let has = |all: &[&str]| all.iter().any(|a| n.contains(a));
        if has(&["courier", "mono", "consolas", "typewriter", "terminal", "fixed"]) {
            (Family::Mono, if n.contains("consolas") { 0.92 } else { 1.0 })
        } else if has(&["times", "serif", "roman", "georgia", "garamond", "cambria", "book", "palatino", "minion", "century"]) && !has(&["sans"]) {
            (Family::Serif, 1.0)
        } else if has(&["calibri", "carlito", "aptos narrow"]) {
            (Family::Sans, 0.92)
        } else if has(&["narrow", "condensed"]) {
            (Family::Sans, 0.85)
        } else {
            (Family::Sans, 1.0)
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            Family::Sans => "Arial, Liberation Sans, Arimo, Helvetica, DejaVu Sans, Noto Sans, Tahoma, sans-serif",
            Family::Serif => "Times New Roman, Liberation Serif, Tinos, Times, DejaVu Serif, Noto Serif, Tahoma, serif",
            Family::Mono => "Courier New, Liberation Mono, Cousine, Courier, DejaVu Sans Mono, Noto Sans Mono, Tahoma, monospace",
        }
    }
}

/// The width of a letter in a font of size 1.
pub fn letter(c: char, family: Family, bold: bool) -> f64 {
    if family == Family::Mono {
        return 0.6;
    }
    let table = (family == Family::Serif) as usize * 2 + bold as usize;
    let c = c as u32;
    let mut at = table * WIDTHS.len() / 4;
    for (a, b) in RANGES {
        if (a..b).contains(&c) {
            return WIDTHS[at + (c - a) as usize] as f64 / 200.0;
        }
        at += (b - a) as usize;
    }
    match c {
        0..0x20 => 0.0,
        // Marks that stand above the letter before them, and characters of East Asia.
        0xFE00..0xFE10 | 0x200B..0x2010 => 0.0,
        0x1100..0x1200 | 0x2E80..0xD800 | 0xF900..0xFB00 | 0xFF00..0xFF61 | 0x1F000.. => 1.0,
        _ => 0.6,
    }
}

pub fn width(s: &str, family: Family, bold: bool, size: f64) -> f64 {
    s.chars().map(|c| letter(c, family, bold)).sum::<f64>() * size
}

/// As much of the text as there is room for.
pub fn cut(s: &str, family: Family, bold: bool, size: f64, room: f64) -> &str {
    let mut w = 0.0;
    for (i, c) in s.char_indices() {
        w += letter(c, family, bold) * size;
        if w > room + 0.5 {
            return &s[..i];
        }
    }
    s
}

/// Breaks a text between its words; a word that is too long is broken, too.
pub fn wrap(s: &str, family: Family, bold: bool, size: f64, room: f64) -> Vec<String> {
    let mut lines = vec![];
    let mut line = String::new();
    let mut used = 0.0;
    for word in s.split_inclusive(' ') {
        let w = width(word.trim_end(), family, bold, size);
        if used > 0.0 && used + w > room {
            lines.push(std::mem::take(&mut line));
            used = 0.0;
        }
        let mut rest = word;
        while width(rest.trim_end(), family, bold, size) > room.max(size) {
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let n = cut(rest, family, bold, size, room.max(size)).len().max(first);
            lines.push(rest[..n].into());
            rest = &rest[n..];
        }
        line.push_str(rest);
        used += width(rest, family, bold, size);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}
