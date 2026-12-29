//! Shows the text of Word documents: docx, the doc of Word 6 to 2003, and rtf, which often hides behind doc.
use docx::{Docx, main_part};
use hc_plugin::{fail, write};
use kit::Out;
use kit::bytes::{part, u8, u16, u32};
use kit::cfb::{self, Cfb};
use kit::charset;
use kit::xml::{self, Event, attr};
use kit::zip::Zip;
use layout::Pages;
use std::cell::OnceCell;

mod docx;
mod layout;
mod rtf;

hc_plugin::plugin!("name=Word documents\nviews=*.docx;*.docm;*.dotx;*.dotm;*.doc;*.dot;*.rtf\npages=*.docx;*.docm;*.dotx;*.dotm\n");

struct Open {
    docx: Docx,
    pages: Pages,
}

/// The plugin works on one file as long as it lives.
fn open() -> &'static Open {
    struct Once(OnceCell<Open>);
    // There are no threads in a plugin.
    unsafe impl Sync for Once {}
    static OPEN: Once = Once(OnceCell::new());
    OPEN.0.get_or_init(|| {
        let b = kit::whole();
        if b.starts_with(cfb::MAGIC) && Cfb::new(b.clone()).is_some_and(|c| c.get("EncryptedPackage").is_some()) {
            fail("The document is protected with a password");
        }
        if !b.starts_with(b"PK") {
            fail("This is an old document under a new name. F4 shows its text");
        }
        let docx = Docx::new(Zip::new(b).unwrap_or_else(|| fail("The file is damaged")));
        let pages = layout::pages(&docx);
        Open { docx, pages }
    })
}

#[unsafe(no_mangle)]
extern "C" fn hc_pages() {
    write("\n".repeat(open().pages.len()));
}

#[unsafe(no_mangle)]
extern "C" fn hc_page(i: u32) {
    let o = open();
    write(o.pages.draw(i as usize, &o.docx).unwrap_or_else(|| fail("There is no such page")));
}

#[unsafe(no_mangle)]
extern "C" fn hc_view() {
    let b = kit::whole();
    let mut out = Out::default();
    // Not the name decides: many a doc file is something else.
    let head = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
    if b.starts_with(b"PK") {
        text_of(&Zip::new(b).unwrap_or_else(|| fail("The file is damaged")), &mut out);
    } else if head.trim_ascii_start().starts_with(b"{\\rtf") {
        rtf::show(head, &mut out);
    } else if b.starts_with(cfb::MAGIC) {
        doc(&Cfb::new(b).unwrap_or_else(|| fail("The file is damaged")), &mut out);
    } else {
        fail("This is not a Word document. Alt-F3 shows the file as it is");
    }
    out.end("The document has no text\n");
}

fn text_of(z: &Zip, out: &mut Out) {
    let main = main_part(z);
    let Some(text) = z.text(&main) else { fail("This is not a Word document") };
    body(&text, out);
    let dir = main.rsplit_once('/').map_or("", |d| d.0);
    for (file, title) in [("footnotes", "Footnotes"), ("endnotes", "Endnotes"), ("comments", "Comments")] {
        let Some(text) = z.text(&format!("{dir}/{file}.xml")) else { continue };
        // The title is only written if there is something below it.
        if xml::read(&text).any(|e| matches!(e, Event::Text(t) if !t.trim().is_empty())) {
            out.line("");
            out.line(&format!("── {title} ──"));
            body(&text, out);
        }
    }
}

fn body(text: &str, out: &mut Out) {
    // The paragraph, the row of the table around it, and the rows further out.
    let mut line = String::new();
    let mut rows: Vec<Vec<String>> = vec![];
    let (mut in_text, mut skip) = (false, 0);
    for e in xml::read(text) {
        match e {
            // The same again, for programs that are older than the first version of it.
            Event::Start("Fallback", _) => skip += 1,
            Event::End("Fallback") => skip -= 1,
            _ if skip > 0 => {}
            Event::Start("t", _) => in_text = true,
            Event::End("t") => in_text = false,
            Event::Text(t) if in_text => line.push_str(&t),
            Event::Start("tab", a) if attr(a, "pos").is_none() => line.push('\t'),
            Event::Start("br" | "cr", _) => line.push('\n'),
            Event::Start("noBreakHyphen", _) => line.push('-'),
            Event::Start("numPr", _) if line.is_empty() => line.push_str("• "),
            Event::Start("footnoteReference" | "endnoteReference", a) => {
                line.push_str(&format!("[{}]", attr(a, "id").unwrap_or_default()));
            }
            Event::Start("footnote" | "endnote", a) => {
                if attr(a, "type").is_none() {
                    line.push_str(&format!("[{}] ", attr(a, "id").unwrap_or_default()));
                }
            }
            Event::Start("comment", a) => line.push_str(&format!("{}: ", attr(a, "author").unwrap_or_default())),
            Event::Start("tr", _) => rows.push(vec![]),
            Event::Start("tc", _) => {
                if let Some(r) = rows.last_mut() {
                    r.push(String::new());
                }
            }
            Event::End("p") => {
                let l = std::mem::take(&mut line);
                match rows.last_mut().and_then(|r| r.last_mut()) {
                    Some(cell) => {
                        // A cell stays in one line.
                        if !cell.is_empty() && !l.is_empty() {
                            cell.push(' ');
                        }
                        cell.push_str(&l.replace(['\n', '\t'], " "));
                    }
                    None => l.split('\n').for_each(|l| out.line(l)),
                }
            }
            Event::End("tr") => {
                let Some(row) = rows.pop() else { continue };
                let row = row.join(" │ ");
                match rows.last_mut().and_then(|r| r.last_mut()) {
                    Some(cell) => {
                        if !cell.is_empty() {
                            cell.push_str(" / ");
                        }
                        cell.push_str(&row);
                    }
                    None => out.line(&row),
                }
            }
            _ => {}
        }
    }
    if !line.trim().is_empty() {
        out.line(&line);
    }
}

fn doc(c: &Cfb, out: &mut Out) {
    let Some(w) = c.get("WordDocument") else {
        if c.get("EncryptedPackage").is_some() {
            fail("The document is protected with a password");
        }
        fail("This is not a Word document");
    };
    let (version, flags) = (u16(&w, 2), u16(&w, 10));
    if flags & 0x100 != 0 {
        fail("The document is protected with a password");
    }
    let page = charset::page_of(u16(&w, 6));
    if version < 101 {
        fail("Word documents before version 6 are not known here");
    }
    // Word 6 and 95: characters of one byte, usually in one piece.
    let old = version < 106;
    let (clx_at, counts) = if old { (0x160, 0x34) } else { (0x1A2, 0x4C) };
    let table = if old {
        w.clone()
    } else {
        let name = if flags & 0x200 != 0 { "1Table" } else { "0Table" };
        c.get(name).unwrap_or_else(|| fail("The document is damaged"))
    };
    let count = |i: usize| u32(&w, counts + i * 4) as usize;
    // Behind the text come the footnotes, headers, macros, comments, endnotes and text boxes.
    let parts = if old { [count(0), count(1), 0, 0, 0, 0, 0] } else { std::array::from_fn(count) };
    let chars = pieces(&w, part(&table, u32(&w, clx_at) as usize, u32(&w, clx_at + 4) as usize), old, page);
    let chars = match chars {
        Some(c) => c,
        None => {
            let (from, to) = (u32(&w, 0x18) as usize, u32(&w, 0x1C) as usize);
            charset::decode(page, part(&w, from, to.saturating_sub(from))).chars().collect()
        }
    };
    let mut at = 0;
    for (len, title) in parts.into_iter().zip(["", "Footnotes", "", "", "Comments", "Endnotes", "Text boxes"]) {
        let from = at.min(chars.len());
        at = from + len.min(chars.len() - from);
        let text = plain(&chars[from..at]);
        // Headers and footers would come again for every section.
        if (from > 0 && title.is_empty()) || text.trim().is_empty() {
            continue;
        }
        if !title.is_empty() {
            out.line("");
            out.line(&format!("── {title} ──"));
        }
        text.split('\n').for_each(|l| out.line(l));
    }
}

/// The text of a document that was saved in pieces: a table tells where each of them is.
fn pieces(w: &[u8], clx: &[u8], old: bool, page: u16) -> Option<Vec<char>> {
    let mut at = 0;
    while u8(clx, at) == 1 {
        at += 3 + u16(clx, at + 1) as usize;
    }
    if u8(clx, at) != 2 {
        return None;
    }
    let plc = part(clx, at + 5, u32(clx, at + 1) as usize);
    let n = plc.len().saturating_sub(4) / 12;
    let mut out = vec![];
    for i in 0..n {
        let len = u32(plc, i * 4 + 4).saturating_sub(u32(plc, i * 4)) as usize;
        let fc = u32(plc, (n + 1) * 4 + i * 8 + 2);
        if old {
            out.extend(charset::decode(page, part(w, fc as usize, len)).chars());
        } else if fc & 0x4000_0000 != 0 {
            out.extend(charset::decode(1252, part(w, (fc & 0x3FFF_FFFF) as usize / 2, len)).chars());
        } else {
            // Every unit counts as a character, so pairs must not become one.
            let b = part(w, fc as usize, len.saturating_mul(2));
            out.extend(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).map(unit));
        }
    }
    Some(out)
}

/// Half of a pair is kept in the private area until `plain` puts the pair together.
fn unit(u: u16) -> char {
    char::from_u32(u as u32).unwrap_or_else(|| char::from_u32(0x10_0000 + u as u32 - 0xD800).unwrap_or('?'))
}

/// Without the marks of Word. A field has its command and its result; only the result is text.
fn plain(chars: &[char]) -> String {
    let mut out = String::new();
    // For every open field: is this its command?
    let mut fields: Vec<bool> = vec![];
    let mut high = None;
    for (i, c) in chars.iter().enumerate() {
        match *c {
            '\x13' => fields.push(true),
            '\x14' => drop(fields.last_mut().map(|f| *f = false)),
            '\x15' => drop(fields.pop()),
            _ if fields.contains(&true) => {}
            '\r' | '\x0B' | '\x0C' | '\x0E' => out.push('\n'),
            // The end of a cell; two of them: the end of the row.
            '\x07' if i > 0 && chars[i - 1] == '\x07' => {
                out.truncate(out.trim_end_matches([' ', '│']).len());
                out.push('\n');
            }
            '\x07' => out.push_str(" │ "),
            '\x1E' => out.push('-'),
            '\t' => out.push('\t'),
            '\u{a0}' => out.push(' '),
            '\0'..='\x1F' => {}
            '\u{100000}'..='\u{1003FF}' => high = Some(*c as u32 - 0x10_0000),
            '\u{100400}'..='\u{1007FF}' => {
                let low = *c as u32 - 0x10_0400;
                out.push(high.take().and_then(|h| char::from_u32(0x1_0000 + (h << 10) + low)).unwrap_or('\u{fffd}'));
            }
            c => out.push(c),
        }
    }
    out
}
