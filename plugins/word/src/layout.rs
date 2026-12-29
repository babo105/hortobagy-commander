//! Puts paragraphs and tables on pages. It is simpler than Word, so pages do not end where they do there.
use crate::docx::{Align, Block, Docx, Paragraph, Piece, Table};
use kit::font::{cut, width};
use kit::svg::{Style, Svg};

enum Draw {
    /// The place is where the line of the letters begins.
    Text(f64, f64, String, Style),
    Rect(f64, f64, f64, f64, u32),
    Line(f64, f64, f64, f64, u32),
    Image(f64, f64, f64, f64, String),
}

/// A line, or a row of a table: something that is not cut between two pages.
#[derive(Default)]
struct Strip {
    h: f64,
    /// Space before it, which is left out at the top of a page.
    gap: f64,
    new_page: bool,
    draws: Vec<Draw>,
}

impl Draw {
    fn moved(self, dx: f64, dy: f64) -> Draw {
        match self {
            Draw::Text(x, y, s, t) => Draw::Text(x + dx, y + dy, s, t),
            Draw::Rect(x, y, w, h, c) => Draw::Rect(x + dx, y + dy, w, h, c),
            Draw::Line(x, y, a, b, c) => Draw::Line(x + dx, y + dy, a + dx, b + dy, c),
            Draw::Image(x, y, w, h, i) => Draw::Image(x + dx, y + dy, w, h, i),
        }
    }
}

pub struct Pages {
    pages: Vec<Vec<Draw>>,
}

pub fn pages(d: &Docx) -> Pages {
    let [top, right, bottom, left] = d.paper.edge;
    let (room, high) = (d.paper.w - left - right, d.paper.h - top - bottom);
    let mut pages: Vec<Vec<Draw>> = vec![vec![]];
    let mut y = 0.0;
    for s in strips(&d.blocks, room, high) {
        let gap = if y == 0.0 { 0.0 } else { s.gap };
        if (s.new_page && y > 0.0) || (y + gap + s.h > high && y > 0.0) {
            pages.push(vec![]);
            y = 0.0;
        } else {
            y += gap;
        }
        if let Some(p) = pages.last_mut() {
            p.extend(s.draws.into_iter().map(|d| d.moved(left, top + y)));
        }
        y += s.h;
    }
    Pages { pages }
}

impl Pages {
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn draw(&self, i: usize, d: &Docx) -> Option<String> {
        let mut g = Svg::default();
        for d2 in self.pages.get(i)? {
            match d2 {
                Draw::Text(x, y, s, t) => g.text(*x, *y, s, t),
                Draw::Rect(x, y, w, h, c) => g.rect(*x, *y, *w, *h, *c),
                Draw::Line(x, y, a, b, c) => g.lines(&format!("M{x:.2} {y:.2}L{a:.2} {b:.2}"), *c, 0.6),
                Draw::Image(x, y, w, h, id) => {
                    let data = d.files.get(id).and_then(|f| d.zip.get(f)).unwrap_or_default();
                    let kind = match &data[..] {
                        [0x89, b'P', b'N', b'G', ..] => "png",
                        [0xFF, 0xD8, ..] => "jpeg",
                        [b'G', b'I', b'F', ..] => "gif",
                        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
                        _ => {
                            // Drawings of Windows (wmf, emf) and others: only their place is shown.
                            g.rect(*x, *y, *w, *h, 0xF0F0F0);
                            g.lines(&format!("M{x:.2} {y:.2}h{w:.2}v{h:.2}h-{w:.2}z"), 0xC0C0C0, 0.6);
                            continue;
                        }
                    };
                    g.image(*x, *y, *w, *h, kind, &data);
                }
            }
        }
        Some(g.page(d.paper.w, d.paper.h))
    }
}

/// `high`: how high a strip may be at most.
fn strips(blocks: &[Block], room: f64, high: f64) -> Vec<Strip> {
    let mut all = vec![];
    let mut after = 0.0;
    for b in blocks {
        let from = all.len();
        match b {
            Block::Paragraph(p) => {
                paragraph(p, room, high, &mut all);
                all[from].gap += after;
                after = p.after;
            }
            Block::Table(t) => {
                table(t, room, high, &mut all);
                if let Some(s) = all.get_mut(from) {
                    s.gap += after;
                }
                after = 4.0;
            }
        }
    }
    all
}

/// A part of a line that is not broken, with one look.
struct Bit<'a> {
    text: &'a str,
    style: Style,
    rise: f64,
    back: Option<u32>,
    w: f64,
    h: f64,
    image: Option<&'a str>,
    /// The line can end behind it.
    ends: bool,
    /// `\t`, `\n`, `\x0C`, or 0 for text.
    sign: u8,
}

fn bits<'a>(p: &'a Paragraph, room: f64, high: f64) -> Vec<Bit<'a>> {
    let mut all = vec![];
    for piece in &p.pieces {
        match piece {
            Piece::Image(id, w, h) => {
                let (w, h) = (if *w > 0.0 { *w } else { 100.0 }, if *h > 0.0 { *h } else { 100.0 });
                let k = (room / w).min(high * 0.95 / h).min(1.0);
                let style = Style::default();
                all.push(Bit { text: "", style, rise: 0.0, back: None, w: w * k, h: h * k, image: Some(id), ends: true, sign: 0 });
            }
            Piece::Text { text, style, rise, back } => {
                let mut rest = text.as_str();
                while let Some(c) = rest.chars().next() {
                    let mut bit = Bit { text: "", style: *style, rise: *rise, back: *back, w: 0.0, h: 0.0, image: None, ends: true, sign: 0 };
                    let n = if matches!(c, '\t' | '\n' | '\x0C') {
                        bit.sign = c as u8;
                        1
                    } else {
                        // Up to the end of the word with the blanks behind it.
                        let end = rest.find(|c| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '-' | '\u{2013}')).unwrap_or(rest.len());
                        let more = rest[end..].find(|c| !matches!(c, ' ' | '-' | '\u{2013}')).map_or(rest.len(), |m| end + m);
                        bit.ends = more > end;
                        bit.text = &rest[..more];
                        bit.w = width(bit.text, style.family, style.bold, style.size);
                        more
                    };
                    rest = &rest[n..];
                    all.push(bit);
                }
            }
        }
    }
    all
}

fn paragraph(p: &Paragraph, room: f64, high: f64, out: &mut Vec<Strip>) {
    // Indents of odd documents must leave some space.
    let left = p.left.clamp(-20.0, room * 0.7);
    let right = (room - p.right.clamp(-20.0, room * 0.5)).max(left + 30.0);
    let bits = bits(p, right - left, high);
    let first_out = out.len();
    let mut new_page = p.new_page;
    let mut at = 0;
    let mut first = true;
    loop {
        let from = if first { (left + p.first).max(-20.0) } else { left };
        let mut x = from;
        let mut label = None;
        if first {
            if let Some((t, s)) = &p.label {
                let end = x + width(t, s.family, s.bold, s.size) + s.size * 0.4;
                label = Some(Draw::Text(x, 0.0, t.clone(), *s));
                // The text begins at the indent, or at the next tab if the number is too long.
                x = if end <= left { left } else { p.tabs.iter().map(|t| t.at).find(|t| *t >= end).unwrap_or(end) };
            }
        }
        let start = x;
        // Bits on this line with their places.
        let mut line: Vec<(f64, usize)> = vec![];
        let mut dots: Vec<(f64, f64)> = vec![];
        let mut pieces: Vec<(f64, &str, usize)> = vec![];
        let mut hard = false;
        let mut page = false;
        let mut tabs = false;
        while at < bits.len() {
            let b = &bits[at];
            match b.sign {
                b'\n' | 0x0C => {
                    at += 1;
                    (hard, page) = (true, b.sign == 0x0C);
                    break;
                }
                b'\t' => {
                    tabs = true;
                    let stop = p.tabs.iter().find(|t| t.at > x + 1.0);
                    let old = x;
                    match stop {
                        Some(t) if t.right => {
                            // What follows ends at this place.
                            let rest = bits[at + 1..].iter().take_while(|b| b.sign == 0).map(|b| b.w).sum::<f64>();
                            x = (t.at.min(right) - rest).max(x + 3.0);
                        }
                        Some(t) => x = t.at.min(right.max(x + 3.0)),
                        None => x = ((x / 35.4).floor() + 1.0) * 35.4,
                    }
                    if stop.is_some_and(|t| t.dots) {
                        dots.push((old + 2.0, x - 2.0));
                    }
                    at += 1;
                    if x > right && !line.is_empty() {
                        break;
                    }
                }
                _ => {
                    // All up to the next place where the line can end.
                    let n = bits[at..].iter().position(|b| b.ends || b.sign != 0).map_or(bits.len() - at, |n| n + (bits[at + n].sign == 0) as usize);
                    let word = &bits[at..at + n];
                    let last = word.last().map_or(0.0, |b| b.w - width(b.text.trim_end(), b.style.family, b.style.bold, b.style.size));
                    let w = word.iter().map(|b| b.w).sum::<f64>();
                    let w_seen = if word.last().is_some_and(|b| b.image.is_some()) { w } else { w - last };
                    if x + w_seen > right + 0.5 && x > start + 0.1 {
                        break;
                    }
                    if w_seen > right - x + 0.5 && word[0].image.is_none() {
                        // Longer than a whole line: as many letters as fit, at every place.
                        for (i, b) in word.iter().enumerate() {
                            let mut rest = b.text;
                            while !rest.is_empty() {
                                let part = cut(rest, b.style.family, b.style.bold, b.style.size, (right - x).max(b.style.size));
                                let part = if part.is_empty() { &rest[..rest.chars().next().map_or(1, char::len_utf8)] } else { part };
                                pieces.push((x, part, at + i));
                                x += width(part, b.style.family, b.style.bold, b.style.size);
                                rest = &rest[part.len()..];
                                if !rest.is_empty() {
                                    pieces.push((f64::NAN, "", 0));
                                    x = left;
                                }
                            }
                        }
                        at += n;
                        break;
                    }
                    for (i, b) in word.iter().enumerate() {
                        line.push((x, at + i));
                        x += b.w;
                    }
                    at += n;
                }
            }
        }
        let last = at >= bits.len() || hard;
        let mut lines = vec![];
        if !line.is_empty() || pieces.is_empty() {
            // The blanks at the end do not count.
            let end = line.last().map_or(start, |(x, i)| {
                let b = &bits[*i];
                x + if b.image.is_some() { b.w } else { width(b.text.trim_end(), b.style.family, b.style.bold, b.style.size) }
            });
            let free = (right - end).max(0.0);
            let gaps = line.iter().take(line.len().saturating_sub(1)).filter(|l| bits[l.1].ends).count();
            let mut shift = match p.align {
                _ if tabs => 0.0,
                Align::Center => free / 2.0,
                Align::Right => free,
                _ => 0.0,
            };
            let stretch = if p.align == Align::Both && !last && !tabs && gaps > 0 && free < (right - left) * 0.3 { free / gaps as f64 } else { 0.0 };
            let mut all = vec![];
            for (x, i) in line {
                all.push((x + shift, bits[i].text, i));
                if bits[i].ends {
                    shift += stretch;
                }
            }
            lines.push(all);
        }
        if !pieces.is_empty() {
            for part in pieces.split(|p| p.0.is_nan()) {
                lines.push(part.to_vec());
            }
        }
        for l in lines {
            let mut s = strip(p, &bits, &l);
            for (a, b) in dots.drain(..) {
                let style = Style { size: p.size, ..Style::default() };
                let n = ((b - a) / width(". ", style.family, false, p.size * 0.9)).max(0.0) as usize;
                let y = s.1;
                s.0.draws.push(Draw::Text(a, y, ". ".repeat(n), Style { size: p.size * 0.9, ..style }));
            }
            if let Some(d) = label.take() {
                let y = s.1;
                s.0.draws.push(d.moved(0.0, y));
            }
            s.0.new_page = std::mem::take(&mut new_page);
            out.push(finish(s.0, p, left, right));
        }
        new_page = page;
        first = false;
        // A break at the very end only ends the page.
        if at >= bits.len() {
            if page {
                out.push(Strip { new_page: true, ..Strip::default() });
            }
            break;
        }
    }
    out[first_out].gap = p.before;
}

/// The line with the height above its letters.
fn strip(p: &Paragraph, bits: &[Bit], line: &[(f64, &str, usize)]) -> (Strip, f64) {
    let mut size = 0.0f64;
    let mut image = 0.0f64;
    for (_, _, i) in line {
        let b = &bits[*i];
        if b.image.is_some() {
            image = image.max(b.h);
        } else {
            size = size.max(b.style.size + b.rise.abs() * 1.2);
        }
    }
    if size == 0.0 {
        size = p.size;
    }
    let normal = size * 1.17;
    let h = if p.line < 0.0 && image == 0.0 { -p.line } else { normal * p.line.max(0.7) };
    let y = (h - normal).max(0.0) * 0.8 + size * 0.93;
    let (h, y) = if image > y { (image + h - y, image) } else { (h, y) };
    let mut s = Strip { h, ..Strip::default() };
    let mut now: Option<(f64, f64, String, Style)> = None;
    let done = |now: &mut Option<(f64, f64, String, Style)>, draws: &mut Vec<Draw>| {
        if let Some((x, y, t, style)) = now.take() {
            let end = x + width(t.trim_end(), style.family, style.bold, style.size);
            if style.underline {
                draws.push(Draw::Line(x, y + style.size * 0.12, end, y + style.size * 0.12, style.color));
            }
            if style.strike {
                draws.push(Draw::Line(x, y - style.size * 0.28, end, y - style.size * 0.28, style.color));
            }
            draws.push(Draw::Text(x, y, t, style));
        }
    };
    let mut expected = f64::NAN;
    for (x, text, i) in line {
        let b = &bits[*i];
        if let Some(id) = b.image {
            done(&mut now, &mut s.draws);
            s.draws.push(Draw::Image(*x, y - b.h, b.w, b.h, id.into()));
            continue;
        }
        let w = width(text, b.style.family, b.style.bold, b.style.size);
        if let Some(c) = b.back {
            done(&mut now, &mut s.draws);
            s.draws.push(Draw::Rect(*x, y - size * 0.95, w, size * 1.2, c));
        }
        let y = y - b.rise;
        match &mut now {
            Some((_, y0, t, style)) if *style == b.style && *y0 == y && (x - expected).abs() < 0.01 => t.push_str(text),
            _ => {
                done(&mut now, &mut s.draws);
                now = Some((*x, y, text.to_string(), b.style));
            }
        }
        expected = x + w;
    }
    done(&mut now, &mut s.draws);
    (s, y)
}

fn finish(mut s: Strip, p: &Paragraph, left: f64, right: f64) -> Strip {
    if let Some(c) = p.back {
        s.draws.insert(0, Draw::Rect(left, 0.0, right - left, s.h + 0.2, c));
    }
    s
}

/// Space between the lines and the text of a table.
const PAD: f64 = 5.0;
const TOP: f64 = 0.8;

fn table(t: &Table, room: f64, high: f64, out: &mut Vec<Strip>) {
    let sum: f64 = t.cols.iter().sum();
    let k = if sum > room { room / sum } else { 1.0 };
    let mut x = vec![0.0];
    t.cols.iter().for_each(|c| x.push(x[x.len() - 1] + c * k));
    const GREY: u32 = 0x909090;
    for (n, row) in t.rows.iter().enumerate() {
        // Left and right edge, the contents, and whether the cell goes on from above, and to below.
        let mut cells = vec![];
        let mut col = 0;
        for c in row {
            let end = (col + c.span).min(t.cols.len());
            let (a, b) = (x[col.min(end)], x[end]);
            let below = t.rows.get(n + 1).and_then(|r| {
                let mut at = 0;
                r.iter().find(|c| {
                    at += c.span;
                    at > col
                })
            });
            let inner = if c.below { vec![] } else { strips(&c.blocks, (b - a - 2.0 * PAD).max(10.0), high - 10.0) };
            cells.push((a, b, inner.into_iter().peekable(), c.below, below.is_some_and(|c| c.below), c.back));
            col = end;
        }
        // A row that is higher than a page is cut.
        let mut first = true;
        loop {
            let mut s = Strip::default();
            let mut most: f64 = 8.0;
            for (a, _, inner, ..) in &mut cells {
                let mut y = TOP;
                while let Some(i) = inner.next_if(|i| y + i.gap + i.h <= high - 4.0 || y == TOP) {
                    if y > TOP {
                        y += i.gap;
                    }
                    s.draws.extend(i.draws.into_iter().map(|d| d.moved(*a + PAD, y)));
                    y += i.h;
                }
                most = most.max(y + 1.5);
            }
            s.h = most;
            let more = cells.iter_mut().any(|c| c.2.peek().is_some());
            let mut under = vec![];
            for (a, b, _, above, below, back) in &cells {
                if let Some(c) = back {
                    under.push(Draw::Rect(*a, 0.0, b - a, most, *c));
                }
                if t.lines {
                    under.push(Draw::Line(*a, 0.0, *a, most, GREY));
                    under.push(Draw::Line(*b, 0.0, *b, most, GREY));
                    if first && !above {
                        under.push(Draw::Line(*a, 0.0, *b, 0.0, GREY));
                    }
                    if !more && !below {
                        under.push(Draw::Line(*a, most, *b, most, GREY));
                    }
                }
            }
            under.append(&mut s.draws);
            s.draws = under;
            out.push(s);
            first = false;
            if !more {
                break;
            }
        }
    }
}
