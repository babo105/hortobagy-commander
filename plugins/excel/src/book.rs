//! What is known about a workbook, whichever format it comes from.
use crate::format;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Align {
    /// Texts to the left, numbers to the right.
    #[default]
    Usual,
    Left,
    Center,
    Right,
}

#[derive(Clone, Default, Debug)]
pub struct Font {
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: u32,
}

#[derive(Clone, Default, Debug)]
pub struct Look {
    pub format: String,
    pub sections: OnceLock<Vec<format::Format>>,
    pub font: Font,
    pub fill: Option<u32>,
    pub align: Align,
    pub wrap: bool,
}

#[derive(Debug)]
pub enum Value {
    Empty,
    Number(f64),
    /// Its place in the list of texts.
    Shared(u32),
    Text(String),
    Bool(bool),
}

#[derive(Debug)]
pub struct Cell {
    pub row: u32,
    pub col: u32,
    pub look: u32,
    pub value: Value,
}

#[derive(Default)]
pub struct Sheet {
    pub name: String,
    pub cells: Vec<Cell>,
    /// First and last column, and the width in letters. 0: hidden.
    pub widths: Vec<(u32, u32, f64)>,
    /// Row and its height in points. 0: hidden.
    pub heights: Vec<(u32, f64)>,
    /// First row and column, last row and column.
    pub merged: Vec<(u32, u32, u32, u32)>,
    /// There was more than can be shown.
    pub cut: bool,
}

#[derive(Default)]
pub struct Book {
    pub sheets: Vec<Sheet>,
    pub looks: Vec<Look>,
    pub texts: Vec<String>,
    pub from_1904: bool,
}

/// More cells of a sheet are left out; nobody reads so much, and the memory is limited.
pub const MOST_CELLS: usize = 1_000_000;

pub static PLAIN: Look = Look {
    format: String::new(),
    sections: OnceLock::new(),
    font: Font { size: 11.0, bold: false, italic: false, underline: false, strike: false, color: 0 },
    fill: None,
    align: Align::Usual,
    wrap: false,
};

impl Book {
    pub fn look(&self, c: &Cell) -> &Look {
        self.looks.get(c.look as usize).unwrap_or(&PLAIN)
    }

    /// What the cell shows, and a colour of its format.
    pub fn shown(&self, c: &Cell) -> (String, Option<u32>) {
        let look = self.look(c);
        let code = &look.format;
        let sections = || look.sections.get_or_init(|| format::sections(code));
        let text = |s: &str| (if code.is_empty() || code == "General" { s.to_string() } else { format::text(s, sections()) }, None);
        match &c.value {
            Value::Empty => (String::new(), None),
            Value::Number(v) if code.is_empty() || code == "General" => (format::general(*v), None),
            Value::Number(v) => format::number(*v, sections(), self.from_1904),
            Value::Shared(i) => text(self.texts.get(*i as usize).map_or("", |s| s)),
            Value::Text(s) => text(s),
            Value::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.into(), None),
        }
    }
}

/// A, B, ... Z, AA, ...
pub fn column(mut c: u32) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        if c < 26 {
            return s;
        }
        c = c / 26 - 1;
    }
}
