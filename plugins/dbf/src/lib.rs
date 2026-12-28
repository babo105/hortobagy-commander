//! Shows dBASE tables as text, as Norton Commander did.
use hc_plugin::{fail, read, size, take, write};

hc_plugin::plugin!("name=dBASE tables\nviews=*.dbf\n");

struct Field {
    name: String,
    kind: u8,
    len: usize,
    /// Width of the column.
    width: usize,
}

fn text(b: &[u8]) -> String {
    let b = b.split(|c| *c == 0).next().unwrap_or_default();
    // Tables of our time are in UTF-8. The rest is mostly in one of the DOS code pages; the Hungarian letters of
    // 852 are in their places in most of them.
    match std::str::from_utf8(b) {
        Ok(s) => s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect(),
        Err(_) => b.iter().map(|c| dos(*c)).collect(),
    }
}

fn dos(c: u8) -> char {
    const HUNGARIAN: [(u8, char); 18] = [
        (0x81, 'ü'), (0x82, 'é'), (0x8A, 'Ő'), (0x8B, 'ő'), (0x90, 'É'), (0x94, 'ö'), (0x99, 'Ö'), (0x9A, 'Ü'), (0xA0, 'á'),
        (0xA1, 'í'), (0xA2, 'ó'), (0xA3, 'ú'), (0xB5, 'Á'), (0xD6, 'Í'), (0xE0, 'Ó'), (0xE9, 'Ú'), (0xEB, 'Ű'), (0xFB, 'ű'),
    ];
    match c {
        0x20..0x7F => c as char,
        0..0x80 => ' ',
        _ => HUNGARIAN.iter().find(|x| x.0 == c).map_or('?', |x| x.1),
    }
}

/// One value, with the numbers on the right side.
fn cell(f: &Field, b: &[u8]) -> String {
    let int = |b: &[u8]| b.try_into().map(i32::from_le_bytes);
    let s = match (f.kind, b.len()) {
        (b'D', 8) if b[0].is_ascii_digit() => {
            let s = text(b);
            let part = |a, z| s.get(a..z).unwrap_or_default();
            format!("{}-{}-{}", part(0, 4), part(4, 6), part(6, 8))
        }
        (b'I', 4) => int(b).map(|n| n.to_string()).unwrap_or_default(),
        _ => text(b).trim().to_string(),
    };
    let pad = " ".repeat(f.width.saturating_sub(s.chars().count()));
    if matches!(f.kind, b'N' | b'F' | b'I') { pad + &s } else { s + &pad }
}

#[unsafe(no_mangle)]
extern "C" fn hc_view() {
    let head: [u8; 32] = take(0);
    let short = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]) as usize;
    let count = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    let (start, row) = (short(8), short(10));
    if !matches!(head[0] & 7, 3 | 0..=2 | 5) || start < 33 || row < 2 {
        fail("This is not a dBASE table");
    }
    let mut fields = vec![];
    for d in read(32, start - 32).chunks_exact(32).take_while(|d| d[0] != 0x0D) {
        let name = text(&d[..11]);
        let len = d[16] as usize;
        let width = match d[11] {
            b'D' => 10,
            b'I' => 11,
            _ => len,
        };
        fields.push(Field { width: width.max(name.chars().count()), name, kind: d[11], len });
    }
    if fields.iter().map(|f| f.len).sum::<usize>() + 1 > row {
        fail("The header of the table is damaged");
    }
    write(format!("{count} records, {} fields\n\n ", fields.len()));
    let line = |parts: Vec<String>, sep: &str| parts.join(sep).trim_end().to_string() + "\n";
    write(line(fields.iter().map(|f| f.name.clone() + &" ".repeat(f.width - f.name.chars().count())).collect(), "│"));
    write("─");
    write(line(fields.iter().map(|f| "─".repeat(f.width)).collect(), "┼"));
    let (mut at, mut left) = (start as u64, count as usize);
    while left > 0 && at < size() {
        let n = (1 + 65536 / row).min(left);
        let block = read(at, n * row);
        for r in block.chunks_exact(row) {
            let mut pos = 1;
            let cells = fields.iter().map(|f| {
                pos += f.len;
                cell(f, &r[pos - f.len..pos])
            });
            // Deleted records are still in the file.
            let mark = if r[0] == b'*' { "*" } else { " " };
            write(mark.to_string() + &line(cells.collect(), "│"));
        }
        at += (n * row) as u64;
        left -= n;
    }
}
