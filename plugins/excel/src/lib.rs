//! Shows Excel workbooks, xlsx and xls: the sheets as tables with a grid, and their text.
use book::{Align, Book, Cell, Sheet, Value, column};
use hc_plugin::{fail, write};
use kit::Out;
use kit::cfb::{self, Cfb};
use kit::font::{Family, width};
use kit::svg::{Style, Svg};
use kit::zip::Zip;
use std::cell::OnceCell;
use std::fmt::Write;

mod book;
mod format;
mod xls;
mod xlsx;

hc_plugin::plugin!(
    "name=Excel workbooks\nviews=*.xlsx;*.xlsm;*.xltx;*.xltm;*.xls;*.xlt\npages=*.xlsx;*.xlsm;*.xltx;*.xltm;*.xls;*.xlt\n"
);

/// A part of a sheet: rows and columns, each from the first to the last, and the cells of these rows.
struct Part {
    sheet: usize,
    rows: (u32, u32),
    cols: (u32, u32),
    cells: (usize, usize),
}

struct Open {
    book: Book,
    parts: Vec<Part>,
}

/// Larger sheets are cut into pages of this size.
const ROWS: u32 = 200;
const COLS: u32 = 50;

/// The plugin works on one file as long as it lives.
fn open() -> &'static Open {
    struct Once(OnceCell<Open>);
    // There are no threads in a plugin.
    unsafe impl Sync for Once {}
    static OPEN: Once = Once(OnceCell::new());
    OPEN.0.get_or_init(|| {
        let b = kit::whole();
        let mut book = if b.starts_with(b"PK") {
            xlsx::read(&Zip::new(b).unwrap_or_else(|| fail("The file is damaged")))
        } else if b.starts_with(cfb::MAGIC) {
            xls::read(&Cfb::new(b).unwrap_or_else(|| fail("The file is damaged")))
        } else {
            fail("This is not an Excel workbook. Alt-F3 shows the file as it is")
        };
        let mut parts = vec![];
        for (i, s) in book.sheets.iter_mut().enumerate() {
            s.cells.sort_by_key(|c| (c.row, c.col));
            s.heights.sort_by_key(|h| h.0);
            cut(i, s, &mut parts);
        }
        if parts.is_empty() {
            fail("The workbook has no visible sheets");
        }
        Open { book, parts }
    })
}

fn cut(sheet: usize, s: &Sheet, parts: &mut Vec<Part>) {
    let before = parts.len();
    let mut from = 0;
    while from < s.cells.len() {
        let first = s.cells[from].row / ROWS * ROWS;
        let to = from + s.cells[from..].partition_point(|c| c.row < first + ROWS);
        let used = |c: &&Cell| !matches!(c.value, Value::Empty);
        let all = &s.cells[from..to];
        // Colour alone does not make a page: many files colour whole columns to the very end.
        if let Some(last) = all.iter().rfind(used) {
            let right = all.iter().filter(used).map(|c| c.col).max().unwrap_or(0);
            for left in (0..=right).step_by(COLS as usize) {
                let end = right.min(left + COLS - 1);
                if left == 0 || all.iter().filter(used).any(|c| (left..=end).contains(&c.col)) {
                    parts.push(Part { sheet, rows: (first, last.row), cols: (left, end), cells: (from, to) });
                }
            }
        }
        from = to;
    }
    if parts.len() == before {
        parts.push(Part { sheet, rows: (0, 0), cols: (0, 0), cells: (0, 0) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn hc_pages() {
    let o = open();
    let mut out = String::new();
    for p in &o.parts {
        let name = o.book.sheets[p.sheet].name.replace(char::is_control, " ");
        if o.parts.iter().filter(|q| q.sheet == p.sheet).nth(1).is_some() {
            let _ = writeln!(out, "{name}  {}{}:{}{}", column(p.cols.0), p.rows.0 + 1, column(p.cols.1), p.rows.1 + 1);
        } else {
            let _ = writeln!(out, "{name}");
        }
    }
    write(out);
}

/// Letters are drawn a little smaller than Excel does, as Arial is wider than its usual font.
const SMALLER: f64 = 10.0 / 11.0;
/// Space on both sides of a text.
const EDGE: f64 = 2.5;

#[unsafe(no_mangle)]
extern "C" fn hc_page(i: u32) {
    let o = open();
    let Some(p) = o.parts.get(i as usize) else { fail("There is no such page") };
    write(draw(&o.book, &o.book.sheets[p.sheet], p));
}

/// A cell that is ready to be drawn.
struct Shown<'a> {
    cell: &'a Cell,
    lines: Vec<String>,
    style: Style,
    align: Align,
    fill: Option<u32>,
}

fn draw(b: &Book, s: &Sheet, p: &Part) -> String {
    let (cols, rows) = ((p.cols.1 - p.cols.0 + 1) as usize, (p.rows.1 - p.rows.0 + 1) as usize);
    let mut wide: Vec<f64> = (p.cols.0..=p.cols.1)
        .map(|c| {
            let w = s.widths.iter().find(|w| (w.0..=w.1).contains(&c)).map_or(8.43, |w| w.2);
            if w == 0.0 { 0.0 } else { w.min(255.0) * 5.4 + 4.0 }
        })
        .collect();
    let mut high: Vec<Option<f64>> = vec![None; rows];
    for h in &s.heights[s.heights.partition_point(|h| h.0 < p.rows.0)..] {
        match high.get_mut((h.0 - p.rows.0) as usize) {
            Some(r) => *r = Some(h.1.min(409.0)),
            None => break,
        }
    }
    let merged = |c: &Cell| s.merged.iter().find(|m| m.0 == c.row && m.1 == c.col);
    let mut need = vec![15.0f64; rows];
    let mut all: Vec<Shown> = vec![];
    for cell in s.cells[p.cells.0..p.cells.1].iter().filter(|c| c.row <= p.rows.1 && (p.cols.0..=p.cols.1).contains(&c.col)) {
        let look = b.look(cell);
        let f = &look.font;
        let (text, color) = b.shown(cell);
        let size = if f.size > 0.0 { f.size } else { 11.0 } * SMALLER;
        let style = Style {
            family: Family::Sans,
            size,
            bold: f.bold,
            italic: f.italic,
            underline: f.underline,
            strike: f.strike,
            color: color.unwrap_or(f.color),
        };
        let number = matches!(cell.value, Value::Number(_));
        let align = match look.align {
            Align::Usual if number => Align::Right,
            Align::Usual if matches!(cell.value, Value::Bool(_)) => Align::Center,
            Align::Usual => Align::Left,
            a => a,
        };
        let (row, col) = ((cell.row - p.rows.0) as usize, (cell.col - p.cols.0) as usize);
        let m = merged(cell);
        // A number is never cut: its column becomes wider.
        if number && m.is_none() && wide[col] > 0.0 {
            wide[col] = wide[col].max(width(&text, Family::Sans, f.bold, size) + 2.0 * EDGE).min(400.0);
        }
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        if look.wrap && !number {
            let to = m.map_or(col, |m| ((m.3.min(p.cols.1) - p.cols.0) as usize).max(col));
            let room = wide[col..=to].iter().sum::<f64>() - 2.0 * EDGE;
            lines = lines.iter().flat_map(|l| kit::font::wrap(l, Family::Sans, f.bold, size, room)).collect();
        } else {
            lines = vec![lines.join(" ")];
        }
        if m.is_none_or(|m| m.0 == m.2) {
            need[row] = need[row].max(lines.len() as f64 * size * 1.2 + 3.0);
        }
        all.push(Shown { cell, lines, style, align, fill: look.fill });
    }
    // Where the rows and columns begin. The first column has the numbers of the rows.
    let side = width(&(p.rows.1 + 1).to_string(), Family::Sans, false, 9.0).max(16.0) + 8.0;
    const TOP: f64 = 16.0;
    let sums = |start: f64, sizes: &mut dyn Iterator<Item = f64>| {
        let mut all = vec![start];
        sizes.for_each(|s| all.push(all[all.len() - 1] + s));
        all
    };
    let x = sums(side, &mut wide.iter().copied());
    let y = sums(TOP, &mut high.iter().zip(&need).map(|(h, n)| h.unwrap_or(*n)));
    let (right, bottom) = (x[cols], y[rows]);
    let mut g = Svg::default();
    g.rect(0.0, 0.0, right, TOP, 0xE4E8EC);
    g.rect(0.0, 0.0, side, bottom, 0xE4E8EC);
    for c in &all {
        if let Some(f) = c.fill {
            let (row, col) = ((c.cell.row - p.rows.0) as usize, (c.cell.col - p.cols.0) as usize);
            g.rect(x[col], y[row], x[col + 1] - x[col], y[row + 1] - y[row], f);
        }
    }
    let mut grid = String::new();
    for x in &x {
        let _ = write!(grid, "M{x:.2} 0V{bottom:.2}");
    }
    for y in &y {
        let _ = write!(grid, "M0 {y:.2}H{right:.2}");
    }
    g.lines(&grid, 0xC8CCD0, 0.5);
    let head = Style { size: 9.0, color: 0x505860, ..Style::default() };
    for (i, w) in wide.iter().enumerate().filter(|w| *w.1 > 0.0) {
        let name = column(p.cols.0 + i as u32);
        g.text(x[i] + (w - width(&name, Family::Sans, false, 9.0)) / 2.0, TOP - 4.5, &name, &head);
    }
    for i in 0..rows {
        if y[i + 1] - y[i] > 6.0 {
            let n = (p.rows.0 + i as u32 + 1).to_string();
            g.text(side - 4.0 - width(&n, Family::Sans, false, 9.0), y[i + 1] - 4.0, &n, &head);
        }
    }
    for (i, c) in all.iter().enumerate() {
        let (row, col) = ((c.cell.row - p.rows.0) as usize, (c.cell.col - p.cols.0) as usize);
        let (x0, y0) = (x[col], y[row]);
        let (mut x1, mut y1) = (x[col + 1], y[row + 1]);
        if let Some(m) = merged(c.cell) {
            (x1, y1) = (x[(m.3.min(p.cols.1) - p.cols.0) as usize + 1], y[(m.2.min(p.rows.1) - p.rows.0) as usize + 1]);
            // Hides the grid within.
            g.rect(x0 + 0.25, y0 + 0.25, x1 - x0 - 0.5, y1 - y0 - 0.5, c.fill.unwrap_or(0xFF_FFFF));
        } else if c.lines.len() == 1 && c.align == Align::Left && matches!(c.cell.value, Value::Shared(_) | Value::Text(_)) {
            // A long text goes on over empty cells.
            let next = all[i + 1..].iter().take_while(|n| n.cell.row == c.cell.row).find(|n| !matches!(n.cell.value, Value::Empty));
            x1 = next.map_or(right, |n| x[(n.cell.col - p.cols.0) as usize]);
        }
        if x[col + 1] <= x0 || y1 <= y0 {
            continue;
        }
        let step = c.style.size * 1.2;
        let room = x1 - x0 - 2.0 * EDGE;
        let mut base = y1 - 3.5 - step * (c.lines.len().max(1) - 1) as f64;
        // What does not fit into a low row begins at the top.
        base = base.max(y0 + c.style.size * 0.95);
        for l in &c.lines {
            if base > y1 + 1.0 {
                break;
            }
            let l = kit::font::cut(l, c.style.family, c.style.bold, c.style.size, room);
            let w = width(l, c.style.family, c.style.bold, c.style.size);
            let at = match c.align {
                Align::Right => x1 - EDGE - w,
                Align::Center => (x0 + x1 - w) / 2.0,
                _ => x0 + EDGE,
            };
            g.text(at, base, l, &c.style);
            let line = |y: f64| format!("M{at:.2} {y:.2}h{w:.2}");
            if c.style.underline && !l.is_empty() {
                g.lines(&line(base + 1.2), c.style.color, 0.6);
            }
            if c.style.strike && !l.is_empty() {
                g.lines(&line(base - c.style.size * 0.3), c.style.color, 0.6);
            }
            base += step;
        }
    }
    g.page(right + 1.0, bottom + 1.0)
}

/// Columns of the text are not wider than this.
const MOST: usize = 40;

#[unsafe(no_mangle)]
extern "C" fn hc_view() {
    let o = open();
    let mut out = Out::default();
    for s in &o.book.sheets {
        out.line("");
        out.line(&format!("── {} ──", s.name));
        out.line("");
        let long = |c: &Cell| o.book.shown(c).0.replace(['\n', '\r', '\t'], " ");
        let mut wide: Vec<usize> = vec![];
        for (i, c) in s.cells.iter().enumerate().filter(|(_, c)| !matches!(c.value, Value::Empty) && c.col < 512) {
            wide.resize(wide.len().max(c.col as usize + 1), 0);
            // The beginning of a large table is enough to know its columns, and a title above it is none of them.
            let alone = !s.cells.get(i + 1).is_some_and(|n| n.row == c.row) && !(i > 0 && s.cells[i - 1].row == c.row);
            let w = &mut wide[c.col as usize];
            if i < 20_000 && *w < MOST && !alone {
                *w = (*w).max(long(c).chars().count().min(MOST));
            }
        }
        let mut from = 0;
        while from < s.cells.len() {
            let row = s.cells[from].row;
            let to = from + s.cells[from..].partition_point(|c| c.row == row);
            let mut line = String::new();
            let mut cells = s.cells[from..to].iter().peekable();
            for (i, w) in wide.iter().enumerate() {
                let c = cells.next_if(|c| c.col as usize == i);
                let t = c.map(&long).unwrap_or_default();
                let gap = " ".repeat(w.saturating_sub(t.chars().count()));
                if i > 0 {
                    line.push_str(" │ ");
                }
                if c.is_some_and(|c| matches!(c.value, Value::Number(_))) {
                    line.push_str(&gap);
                    line.push_str(&t);
                } else {
                    line.push_str(&t);
                    line.push_str(&gap);
                }
            }
            // No signs of empty columns at the end.
            out.line(line.trim_end_matches([' ', '│']));
            from = to;
        }
        if s.cut {
            out.line("");
            out.line("(The sheet goes on; it is too large to show all of it.)");
        }
    }
    out.end("The workbook is empty\n");
}
