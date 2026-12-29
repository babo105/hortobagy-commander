//! Workbooks since Excel 2007: XML files in a zip file.
use crate::book::*;
use crate::format;
use hc_plugin::fail;
use kit::xml::{self, Event, attr};
use kit::zip::Zip;

/// Column and row from a name like `B12`, counted from 0.
fn place(s: &str) -> Option<(u32, u32)> {
    let n = s.find(|c: char| c.is_ascii_digit())?;
    let col = s[..n].bytes().try_fold(0u32, |a, c| Some(a * 26 + (c.to_ascii_uppercase().checked_sub(b'A')? as u32 + 1)).filter(|c| *c <= 16384))?;
    Some((col.checked_sub(1)?, s[n..].parse::<u32>().ok()?.checked_sub(1)?))
}

fn number<T: std::str::FromStr>(a: &str, name: &str) -> Option<T> {
    attr(a, name)?.trim().parse().ok()
}

fn yes(a: &str, name: &str) -> Option<bool> {
    attr(a, name).map(|v| v == "1" || v == "true")
}

pub fn read(z: &Zip) -> Book {
    let mut b = Book::default();
    let rels = z.text("_rels/.rels").unwrap_or_default();
    let main = relations(&rels, "").into_iter().find(|r| r.1.ends_with("/officeDocument")).map(|r| r.2);
    let main = main.unwrap_or_else(|| "xl/workbook.xml".into());
    if main.ends_with(".bin") {
        fail("Binary workbooks (xlsb) are not known here");
    }
    let Some(book) = z.text(&main) else { fail("This is not an Excel workbook") };
    let (dir, file) = main.rsplit_once('/').unwrap_or(("", &main));
    let rels = relations(&z.text(&format!("{dir}/_rels/{file}.rels")).unwrap_or_default(), dir);
    let part = |kind: &str| rels.iter().find(|r| r.1.ends_with(kind)).and_then(|r| z.text(&r.2));
    if let Some(t) = part("/sharedStrings") {
        texts(&t, &mut b);
    }
    let theme = part("/theme").map(|t| colors(&t)).unwrap_or_default();
    if let Some(t) = part("/styles") {
        styles(&t, &theme, &mut b);
    }
    for e in xml::read(&book) {
        match e {
            Event::Start("workbookPr", a) => b.from_1904 = yes(a, "date1904").unwrap_or(false),
            Event::Start("sheet", a) if attr(a, "state").is_none_or(|s| s == "visible") => {
                let Some(r) = attr(a, "id").and_then(|id| rels.iter().find(|r| r.0 == id)) else { continue };
                // Charts on a sheet of their own have no cells.
                if !r.1.ends_with("/worksheet") {
                    continue;
                }
                let mut s = z.text(&r.2).map(|t| sheet(&t, &b)).unwrap_or_default();
                s.name = attr(a, "name").unwrap_or_default().into();
                b.sheets.push(s);
            }
            _ => {}
        }
    }
    b
}

/// Id, type and target.
fn relations(t: &str, dir: &str) -> Vec<(String, String, String)> {
    let mut all = vec![];
    for e in xml::read(t) {
        let Event::Start("Relationship", a) = e else { continue };
        let target = attr(a, "Target").unwrap_or_default();
        let target = match target.strip_prefix('/') {
            Some(t) => t.to_string(),
            None if dir.is_empty() => target.into(),
            None => match target.strip_prefix("../") {
                Some(t) => dir.rsplit_once('/').map_or(t.to_string(), |d| format!("{}/{t}", d.0)),
                None => format!("{dir}/{target}"),
            },
        };
        all.push((attr(a, "Id").unwrap_or_default().into(), attr(a, "Type").unwrap_or_default().into(), target));
    }
    all
}

fn texts(t: &str, b: &mut Book) {
    let (mut now, mut on, mut sound) = (String::new(), false, false);
    for e in xml::read(t) {
        match e {
            Event::Start("t", _) => on = !sound,
            Event::End("t") => on = false,
            // How Japanese is pronounced.
            Event::Start("rPh", _) => sound = true,
            Event::End("rPh") => sound = false,
            Event::Text(t) if on => now.push_str(&t),
            Event::End("si") => b.texts.push(std::mem::take(&mut now)),
            _ => {}
        }
    }
}

/// The colours of the theme, in the order in which the cells count them.
fn colors(t: &str) -> Vec<u32> {
    let mut all = vec![];
    let mut on = false;
    for e in xml::read(t) {
        match e {
            Event::Start("clrScheme", _) => on = true,
            Event::End("clrScheme") => break,
            Event::Start("sysClr", a) if on => all.push(hex(attr(a, "lastClr"))),
            Event::Start("srgbClr", a) if on => all.push(hex(attr(a, "val"))),
            _ => {}
        }
    }
    if all.len() > 3 {
        all.swap(0, 1);
        all.swap(2, 3);
    }
    all
}

fn hex(s: Option<std::borrow::Cow<str>>) -> u32 {
    s.and_then(|s| u32::from_str_radix(&s, 16).ok()).unwrap_or(0) & 0xFF_FFFF
}

/// The old palette, which some files still use.
pub const PALETTE: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000, 0x800080,
    0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF,
    0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF,
    0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300,
    0x993300, 0x993366, 0x333399, 0x333333,
];

fn color(a: &str, theme: &[u32]) -> Option<u32> {
    let c = if let Some(c) = attr(a, "rgb") {
        hex(Some(c))
    } else if let Some(i) = number::<usize>(a, "theme") {
        *theme.get(i)?
    } else {
        let i = number::<usize>(a, "indexed")?;
        *PALETTE.get(if i < 8 { i } else { i - 8 })?
    };
    let tint: f64 = number(a, "tint").unwrap_or(0.0);
    let mix = |c: u32| if tint < 0.0 { c as f64 * (1.0 + tint) } else { c as f64 + (255.0 - c as f64) * tint };
    Some([16, 8, 0].iter().fold(0, |a, s| a << 8 | (mix(c >> s & 255).round().clamp(0.0, 255.0)) as u32))
}

fn styles(t: &str, theme: &[u32], b: &mut Book) {
    let mut formats: Vec<(u32, String)> = vec![];
    let (mut fonts, mut fills): (Vec<Font>, Vec<Option<u32>>) = (vec![], vec![]);
    let mut part = "";
    let mut solid = false;
    for e in xml::read(t) {
        match e {
            Event::Start(p @ ("fonts" | "fills" | "cellXfs" | "cellStyleXfs" | "dxfs" | "borders"), _) => part = p,
            Event::End(p) if p == part => part = "",
            Event::Start("numFmt", a) if part.is_empty() => {
                formats.push((number(a, "numFmtId").unwrap_or(0), attr(a, "formatCode").unwrap_or_default().into()));
            }
            Event::Start("font", _) if part == "fonts" => fonts.push(PLAIN.font.clone()),
            Event::Start(k, a) if part == "fonts" => {
                let Some(f) = fonts.last_mut() else { continue };
                let on = yes(a, "val").unwrap_or(true);
                match k {
                    "b" => f.bold = on,
                    "i" => f.italic = on,
                    "strike" => f.strike = on,
                    "u" => f.underline = attr(a, "val").is_none_or(|v| v != "none"),
                    "sz" => f.size = number(a, "val").unwrap_or(11.0),
                    "color" => f.color = color(a, theme).unwrap_or(0),
                    _ => {}
                }
            }
            Event::Start("fill", _) if part == "fills" => fills.push(None),
            Event::Start("patternFill", a) if part == "fills" => solid = attr(a, "patternType").is_some_and(|p| p != "none"),
            Event::Start("fgColor", a) if part == "fills" && solid => {
                if let Some(f) = fills.last_mut() {
                    *f = color(a, theme);
                }
            }
            Event::Start("xf", a) if part == "cellXfs" => {
                let id: u32 = number(a, "numFmtId").unwrap_or(0);
                let own = formats.iter().find(|f| f.0 == id).map(|f| f.1.clone());
                b.looks.push(Look {
                    format: own.unwrap_or_else(|| format::known(id).into()),
                    font: number(a, "fontId").and_then(|i: usize| fonts.get(i).cloned()).unwrap_or(PLAIN.font.clone()),
                    fill: number(a, "fillId").and_then(|i: usize| *fills.get(i)?),
                    ..Look::default()
                });
            }
            Event::Start("alignment", a) if part == "cellXfs" => {
                let Some(l) = b.looks.last_mut() else { continue };
                l.wrap = yes(a, "wrapText").unwrap_or(false);
                l.align = match attr(a, "horizontal").as_deref() {
                    Some("left") => Align::Left,
                    Some("center" | "centerContinuous") => Align::Center,
                    Some("right") => Align::Right,
                    _ => Align::Usual,
                };
            }
            _ => {}
        }
    }
}

fn sheet(t: &str, b: &Book) -> Sheet {
    let mut s = Sheet::default();
    let (mut row, mut col) = (0u32, 0u32);
    let mut kind = String::new();
    let mut look = 0;
    let (mut on, mut value) = (false, String::new());
    for e in xml::read(t) {
        match e {
            Event::Start("col", a) => {
                let (from, to) = (number(a, "min").unwrap_or(1u32), number(a, "max").unwrap_or(1u32));
                let w = if yes(a, "hidden") == Some(true) { 0.0 } else { number(a, "width").unwrap_or(8.43) };
                s.widths.push((from.saturating_sub(1), to.saturating_sub(1), w));
            }
            Event::Start("row", a) => {
                row = number::<u32>(a, "r").map_or(row, |r| r.saturating_sub(1));
                col = 0;
                if yes(a, "hidden") == Some(true) {
                    s.heights.push((row, 0.0));
                } else if yes(a, "customHeight") == Some(true) {
                    s.heights.extend(number(a, "ht").map(|h| (row, h)));
                }
            }
            Event::End("row") => row += 1,
            Event::Start("c", a) => {
                (col, row) = attr(a, "r").and_then(|r| place(&r)).unwrap_or((col, row));
                look = number(a, "s").unwrap_or(0);
                kind.clear();
                kind.push_str(&attr(a, "t").unwrap_or_default());
                value.clear();
            }
            Event::Start("v" | "t", _) => on = true,
            Event::End("v" | "t") => on = false,
            Event::Text(t) if on => value.push_str(&t),
            Event::End("c") => {
                if s.cells.len() == MOST_CELLS {
                    s.cut = true;
                    break;
                }
                let v = match kind.as_str() {
                    _ if value.is_empty() => Value::Empty,
                    "s" => value.trim().parse().map_or(Value::Empty, Value::Shared),
                    "b" => Value::Bool(value.trim() == "1"),
                    "str" | "inlineStr" | "e" | "d" => Value::Text(std::mem::take(&mut value)),
                    _ => match value.trim().parse() {
                        Ok(v) => Value::Number(v),
                        Err(_) => Value::Text(std::mem::take(&mut value)),
                    },
                };
                // An empty cell is only seen by its colour.
                if !matches!(v, Value::Empty) || b.looks.get(look as usize).is_some_and(|l| l.fill.is_some()) {
                    s.cells.push(Cell { row, col, look, value: v });
                }
                col += 1;
            }
            Event::Start("mergeCell", a) => {
                let r = attr(a, "ref").unwrap_or_default();
                let mut p = r.split(':').map(place);
                if let (Some(Some(a)), Some(Some(b))) = (p.next(), p.next()) {
                    s.merged.push((a.1, a.0, b.1, b.0));
                }
            }
            _ => {}
        }
    }
    s
}
