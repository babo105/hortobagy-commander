//! Workbooks of Excel 5 to 2003: a stream of records.
use crate::book::*;
use crate::format;
use crate::xlsx::PALETTE;
use hc_plugin::fail;
use kit::bytes::{f64 as float, part, u8, u16, u32, utf16};
use kit::cfb::Cfb;
use kit::charset;

struct Records<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Records<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.at + 4 > self.b.len() {
            return None;
        }
        let (kind, len) = (u16(self.b, self.at), u16(self.b, self.at + 2) as usize);
        let body = part(self.b, self.at + 4, len);
        self.at += 4 + len;
        Some((kind, body))
    }
}

/// Text of the version 8: the number of letters, then a byte that tells how they are written.
fn text8(b: &[u8], count: usize) -> String {
    let flags = u8(b, 0);
    let skip = 1 + if flags & 8 != 0 { 2 } else { 0 } + if flags & 4 != 0 { 4 } else { 0 };
    if flags & 1 != 0 { utf16(part(b, skip, count * 2)) } else { part(b, skip, count).iter().map(|c| *c as char).collect() }
}

/// The list of texts can go on over many records, and each of them says again how its letters are written.
struct Texts<'a> {
    parts: Vec<&'a [u8]>,
    part: usize,
    at: usize,
}

impl Texts<'_> {
    fn left(&mut self) -> usize {
        while self.part < self.parts.len() && self.at >= self.parts[self.part].len() {
            (self.part, self.at) = (self.part + 1, 0);
        }
        self.parts.get(self.part).map_or(0, |p| p.len() - self.at)
    }

    fn take(&mut self, mut n: usize, out: &mut Vec<u8>) {
        while n > 0 {
            let k = self.left().min(n);
            if k == 0 {
                return;
            }
            out.extend_from_slice(&self.parts[self.part][self.at..self.at + k]);
            (self.at, n) = (self.at + k, n - k);
        }
    }

    fn number(&mut self, bytes: usize) -> usize {
        let mut b = vec![];
        self.take(bytes, &mut b);
        u32(&b, 0) as usize
    }

    fn next(&mut self) -> Option<String> {
        if self.left() == 0 {
            return None;
        }
        let mut count = self.number(2);
        let mut flags = self.number(1);
        let runs = if flags & 8 != 0 { self.number(2) } else { 0 };
        let extra = if flags & 4 != 0 { self.number(4) } else { 0 };
        let mut wide = vec![];
        while count > 0 {
            if self.parts.get(self.part).is_none_or(|p| self.at >= p.len()) {
                if self.left() == 0 {
                    break;
                }
                flags = self.number(1);
            }
            let size = 1 + (flags & 1);
            let k = count.min((self.parts[self.part].len() - self.at) / size);
            if k == 0 {
                break;
            }
            let from = part(self.parts[self.part], self.at, k * size);
            if size == 2 {
                wide.extend_from_slice(from);
            } else {
                from.iter().for_each(|c| wide.extend([*c, 0]));
            }
            (self.at, count) = (self.at + k * size, count - k);
        }
        // How parts of the text look, and how it is pronounced.
        self.take(runs * 4 + extra, &mut vec![]);
        Some(utf16(&wide))
    }
}

fn rk(v: u32) -> f64 {
    let n = if v & 2 != 0 { ((v as i32) >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
    if v & 1 != 0 { n / 100.0 } else { n }
}

fn error(code: u8) -> &'static str {
    match code {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x0F => "#VALUE!",
        0x17 => "#REF!",
        0x1D => "#NAME?",
        0x24 => "#NUM!",
        _ => "#N/A",
    }
}

pub fn read(c: &Cfb) -> Book {
    let Some(w) = c.get("Workbook").or_else(|| c.get("Book")) else {
        if c.get("EncryptedPackage").is_some() {
            fail("The workbook is protected with a password");
        }
        fail("This is not an Excel workbook");
    };
    let mut b = Book::default();
    let (mut new, mut page) = (true, 1252);
    let mut formats: Vec<(u16, String)> = vec![];
    let mut fonts: Vec<Font> = vec![];
    let mut palette = PALETTE;
    // The colours are known only at the end of this part.
    let mut looks: Vec<(u16, u16, Align, bool, Option<u16>)> = vec![];
    let mut font_colors: Vec<u16> = vec![];
    let mut sheets: Vec<(usize, String)> = vec![];
    let mut records = Records { b: &w, at: 0 };
    while let Some((kind, r)) = records.next() {
        match kind {
            0x0809 if records.at == 4 + r.len() => new = u16(r, 0) >= 0x600,
            0x000A => break,
            0x002F => fail("The workbook is protected with a password"),
            0x0042 => page = u16(r, 0),
            0x0022 => b.from_1904 = u16(r, 0) == 1,
            0x0085 => {
                // Only visible sheets with cells.
                if u8(r, 4) == 0 && u8(r, 5) == 0 {
                    let n = u8(r, 6) as usize;
                    let name = if new { text8(part(r, 7, usize::MAX), n) } else { charset::decode(page, part(r, 7, n)) };
                    sheets.push((u32(r, 0) as usize, name));
                }
            }
            0x00FC => {
                let mut parts = vec![part(r, 8, usize::MAX)];
                while u16(&w, records.at) == 0x003C {
                    parts.extend(records.next().map(|r| r.1));
                }
                let mut t = Texts { parts, part: 0, at: 0 };
                let count = u32(r, 4) as usize;
                while b.texts.len() < count {
                    let Some(s) = t.next() else { break };
                    b.texts.push(s);
                }
            }
            0x041E => {
                let s = if new { text8(part(r, 4, usize::MAX), u16(r, 2) as usize) } else { charset::decode(page, part(r, 3, u8(r, 2) as usize)) };
                formats.push((u16(r, 0), s));
            }
            0x0031 => {
                let bits = u16(r, 2);
                fonts.push(Font {
                    size: u16(r, 0) as f64 / 20.0,
                    bold: u16(r, 6) >= 600,
                    italic: bits & 2 != 0,
                    strike: bits & 8 != 0,
                    underline: u8(r, 10) != 0,
                    color: 0,
                });
                font_colors.push(u16(r, 4));
            }
            0x00E0 => {
                let align = match u8(r, 6) & 7 {
                    1 => Align::Left,
                    2 | 6 => Align::Center,
                    3 => Align::Right,
                    _ => Align::Usual,
                };
                let (solid, color) =
                    if new { (u32(r, 14) >> 26, u16(r, 18) & 0x7F) } else { (u16(r, 10) as u32 & 0x3F, u16(r, 8) & 0x7F) };
                looks.push((u16(r, 0), u16(r, 2), align, u8(r, 6) & 8 != 0, (solid != 0).then_some(color)));
            }
            0x0092 => {
                for (i, p) in palette.iter_mut().enumerate().take(u16(r, 0) as usize) {
                    let c = part(r, 2 + i * 4, 3);
                    *p = (u8(c, 0) as u32) << 16 | (u8(c, 1) as u32) << 8 | u8(c, 2) as u32;
                }
            }
            _ => {}
        }
    }
    let color = |i: u16| match i {
        0..=7 => Some(PALETTE[i as usize]),
        8..=63 => Some(palette[i as usize - 8]),
        _ => None,
    };
    for (f, c) in fonts.iter_mut().zip(font_colors) {
        f.color = color(c).unwrap_or(0);
    }
    for (font, id, align, wrap, fill) in looks {
        // There is no font with the number 4.
        let font = fonts.get(if font > 4 { font - 1 } else { font } as usize).cloned().unwrap_or(PLAIN.font.clone());
        let own = formats.iter().find(|f| f.0 == id).map(|f| f.1.clone());
        // The file also names the formats that everybody knows, but in the way of one country.
        let own = own.filter(|_| !(14..=22).contains(&id));
        b.looks.push(Look {
            format: own.unwrap_or_else(|| format::known(id as u32).into()),
            font,
            fill: fill.and_then(color),
            align,
            wrap,
            ..Look::default()
        });
    }
    for (at, name) in sheets {
        let mut s = sheet(Records { b: &w, at }, &b, new, page);
        s.name = name;
        b.sheets.push(s);
    }
    b
}

fn sheet(mut records: Records, b: &Book, new: bool, page: u16) -> Sheet {
    let mut s = Sheet::default();
    // Charts within the sheet have records of their own.
    let mut depth = 0;
    let mut waits = false;
    while let Some((kind, r)) = records.next() {
        match kind {
            0x0809 => depth += 1,
            0x000A if depth <= 1 => break,
            0x000A => depth -= 1,
            _ if depth > 1 => {}
            _ if s.cells.len() >= MOST_CELLS => {
                s.cut = true;
                break;
            }
            _ => {}
        }
        if depth != 1 {
            continue;
        }
        let mut add = |col: u32, look: u16, value: Value| {
            if !matches!(value, Value::Empty) || b.looks.get(look as usize).is_some_and(|l| l.fill.is_some()) {
                s.cells.push(Cell { row: u16(r, 0) as u32, col, look: look as u32, value });
            }
        };
        let (col, look) = (u16(r, 2) as u32, u16(r, 4));
        match kind {
            0x00FD => add(col, look, Value::Shared(u32(r, 6))),
            0x0204 | 0x00D6 => {
                let n = u16(r, 6) as usize;
                let t = if new { text8(part(r, 8, usize::MAX), n) } else { charset::decode(page, part(r, 8, n)) };
                add(col, look, Value::Text(t));
            }
            0x0203 => add(col, look, Value::Number(float(r, 6))),
            0x027E => add(col, look, Value::Number(rk(u32(r, 6)))),
            0x00BD => {
                for (i, c) in r[4.min(r.len())..].chunks_exact(6).enumerate() {
                    add(col + i as u32, u16(c, 0), Value::Number(rk(u32(c, 2))));
                }
            }
            0x00BE => {
                for (i, c) in r[4.min(r.len())..r.len().saturating_sub(2).max(4.min(r.len()))].chunks_exact(2).enumerate() {
                    add(col + i as u32, u16(c, 0), Value::Empty);
                }
            }
            0x0201 => add(col, look, Value::Empty),
            0x0205 => {
                let v = if u8(r, 7) != 0 { Value::Text(error(u8(r, 6)).into()) } else { Value::Bool(u8(r, 6) != 0) };
                add(col, look, v);
            }
            0x0006 => {
                waits = false;
                let v = if u16(r, 12) != 0xFFFF {
                    Value::Number(float(r, 6))
                } else {
                    match u8(r, 6) {
                        // The text comes in a record of its own.
                        0 => {
                            waits = true;
                            Value::Text(String::new())
                        }
                        1 => Value::Bool(u8(r, 8) != 0),
                        2 => Value::Text(error(u8(r, 8)).into()),
                        _ => Value::Empty,
                    }
                };
                add(col, look, v);
            }
            0x0207 if waits => {
                waits = false;
                let n = u16(r, 0) as usize;
                let t = if new { text8(part(r, 2, usize::MAX), n) } else { charset::decode(page, part(r, 2, n)) };
                if let Some(c) = s.cells.last_mut() {
                    c.value = Value::Text(t);
                }
            }
            0x007D => {
                let w = if u16(r, 8) & 1 != 0 { 0.0 } else { u16(r, 4) as f64 / 256.0 };
                s.widths.push((u16(r, 0) as u32, u16(r, 2) as u32, w));
            }
            0x0208 => {
                let bits = u16(r, 12);
                if bits & 0x20 != 0 {
                    s.heights.push((u16(r, 0) as u32, 0.0));
                } else if bits & 0x40 != 0 {
                    s.heights.push((u16(r, 0) as u32, (u16(r, 6) & 0x7FFF) as f64 / 20.0));
                }
            }
            0x00E5 => {
                for c in r[2.min(r.len())..].chunks_exact(8) {
                    s.merged.push((u16(c, 0) as u32, u16(c, 4) as u32, u16(c, 2) as u32, u16(c, 6) as u32));
                }
            }
            _ => {}
        }
    }
    s
}
