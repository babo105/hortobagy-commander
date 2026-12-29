//! Rich Text Format.
use kit::Out;
use kit::charset;

/// Parts that are not text of the document.
const HIDDEN: [&str; 24] = [
    "fonttbl", "colortbl", "stylesheet", "info", "pict", "object", "header", "headerl", "headerr", "headerf", "footer", "footerl",
    "footerr", "footerf", "fldinst", "listtable", "listoverridetable", "rsidtbl", "generator", "themedata", "datastore", "xmlnstbl",
    "latentstyles", "nonshppict",
];

#[derive(Clone)]
struct Group {
    hidden: bool,
    /// How many characters stand in for a Unicode character, for old programs.
    skip: usize,
}

pub fn show(b: &[u8], out: &mut Out) {
    let mut line = String::new();
    let mut stack = vec![];
    let mut g = Group { hidden: false, skip: 1 };
    let mut page = 1252;
    let (mut skip, mut high) = (0, 0u32);
    let mut raw: Vec<u8> = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        i += 1;
        // Characters in the character set of the document are collected until something else comes.
        let hex = |i: usize| std::str::from_utf8(b.get(i..i + 2)?).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
        let byte = match c {
            b'\r' | b'\n' => continue,
            b'{' | b'}' => None,
            b'\\' if b.get(i) == Some(&b'\'') => {
                i += 3;
                hex(i - 2)
            }
            b'\\' if matches!(b.get(i), Some(b'\\' | b'{' | b'}')) => {
                i += 1;
                Some(b[i - 1])
            }
            b'\\' => None,
            c => Some(c),
        };
        if let Some(byte) = byte {
            if skip > 0 {
                skip -= 1;
            } else if !g.hidden {
                raw.push(byte);
            }
            continue;
        }
        if !raw.is_empty() {
            line.push_str(&charset::decode(page, &raw));
            raw.clear();
        }
        match c {
            b'{' => stack.push(g.clone()),
            b'}' => {
                skip = 0;
                if let Some(old) = stack.pop() {
                    g = old;
                }
            }
            _ => {
                let start = i;
                while b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) {
                    i += 1;
                }
                let word = std::str::from_utf8(&b[start..i]).unwrap_or_default();
                if word.is_empty() {
                    match b.get(i) {
                        // A part that a program may leave out if it does not know it.
                        Some(b'*') => g.hidden = true,
                        Some(b'~') if !g.hidden => line.push(' '),
                        Some(b'_') if !g.hidden => line.push('-'),
                        Some(b'\n' | b'\r') if !g.hidden => end(&mut line, out),
                        _ => {}
                    }
                    i += 1;
                    continue;
                }
                let digits = i;
                i += (b.get(i) == Some(&b'-')) as usize;
                while b.get(i).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                }
                let n: Option<i32> = std::str::from_utf8(&b[digits..i]).ok().and_then(|n| n.parse().ok());
                i += (b.get(i) == Some(&b' ')) as usize;
                match word {
                    "ansicpg" => page = n.unwrap_or(1252) as u16,
                    "uc" => g.skip = n.unwrap_or(1).clamp(0, 9) as usize,
                    "bin" => i += n.unwrap_or(0).max(0) as usize,
                    w if HIDDEN.contains(&w) => g.hidden = true,
                    _ if g.hidden => {}
                    "u" => {
                        let u = n.unwrap_or(0) as u16 as u32;
                        skip = g.skip;
                        match u {
                            0xD800..0xDC00 => high = u,
                            0xDC00..0xE000 => line.extend(char::from_u32(0x1_0000 + ((high & 0x3FF) << 10) + (u & 0x3FF))),
                            _ => line.extend(char::from_u32(u)),
                        }
                    }
                    "par" | "line" | "sect" | "page" => end(&mut line, out),
                    "row" => {
                        line.truncate(line.trim_end_matches([' ', '│']).len());
                        end(&mut line, out);
                    }
                    "cell" => line.push_str(" │ "),
                    "nestcell" => line.push_str(" / "),
                    "tab" => line.push('\t'),
                    "emdash" => line.push('—'),
                    "endash" => line.push('–'),
                    "bullet" => line.push('•'),
                    "lquote" => line.push('‘'),
                    "rquote" => line.push('’'),
                    "ldblquote" => line.push('“'),
                    "rdblquote" => line.push('”'),
                    _ => {}
                }
            }
        }
    }
    line.push_str(&charset::decode(page, &raw));
    end(&mut line, out);
}

fn end(line: &mut String, out: &mut Out) {
    out.line(line);
    line.clear();
}
