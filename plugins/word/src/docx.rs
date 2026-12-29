//! Reads the main part of a docx file with its styles, lists and tables.
use hc_plugin::fail;
use kit::font::Family;
use kit::svg::Style;
use kit::xml::{self, Event, Reader, attr};
use kit::zip::Zip;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Both,
}

/// How letters look; what is not set comes from the style.
#[derive(Clone, Default)]
struct Letters {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    hidden: Option<bool>,
    caps: Option<bool>,
    size: Option<f64>,
    color: Option<u32>,
    font: Option<String>,
    /// 1: raised, -1: lowered.
    raised: Option<i8>,
    back: Option<Option<u32>>,
}

#[derive(Clone, Default)]
struct Shape {
    align: Option<Align>,
    left: Option<f64>,
    right: Option<f64>,
    /// The first line; negative if it begins further left.
    first: Option<f64>,
    before: Option<f64>,
    after: Option<f64>,
    /// A multiple of the usual distance of the lines, or points if negative.
    line: Option<f64>,
    /// List and level.
    list: Option<(u32, usize)>,
    /// The next paragraph of the same style follows without a gap.
    tight: Option<bool>,
    new_page: Option<bool>,
    back: Option<Option<u32>>,
    tabs: Vec<Tab>,
}

#[derive(Clone, Copy, Debug)]
pub struct Tab {
    pub at: f64,
    pub right: bool,
    pub dots: bool,
}

macro_rules! over {
    ($a:expr, $b:expr, $($f:ident)*) => { $( if $b.$f.is_some() { $a.$f = $b.$f.clone(); } )* };
}

impl Letters {
    fn over(&mut self, o: &Letters) {
        over!(self, o, bold italic underline strike hidden caps size color font raised back);
    }
}

impl Shape {
    fn over(&mut self, o: &Shape) {
        over!(self, o, align left right first before after line list tight new_page back);
        self.tabs.extend(&o.tabs);
    }
}

pub enum Piece {
    /// The text can have tabs, line breaks, and `\x0C` for a new page.
    Text { text: String, style: Style, rise: f64, back: Option<u32> },
    /// The relation, width and height.
    Image(String, f64, f64),
}

#[derive(Default)]
pub struct Paragraph {
    pub pieces: Vec<Piece>,
    pub align: Align,
    pub left: f64,
    pub right: f64,
    pub first: f64,
    pub before: f64,
    pub after: f64,
    pub line: f64,
    /// The sign or number of a list.
    pub label: Option<(String, Style)>,
    pub new_page: bool,
    pub back: Option<u32>,
    pub tabs: Vec<Tab>,
    /// The size of the letters, for empty paragraphs.
    pub size: f64,
    style: String,
    tight: bool,
}

pub struct Cell {
    pub blocks: Vec<Block>,
    pub span: usize,
    /// Goes on from the cell above.
    pub below: bool,
    pub back: Option<u32>,
}

pub struct Table {
    pub cols: Vec<f64>,
    pub rows: Vec<Vec<Cell>>,
    pub lines: bool,
}

pub enum Block {
    Paragraph(Paragraph),
    Table(Table),
}

#[derive(Clone)]
struct Level {
    kind: String,
    text: String,
    start: u32,
    shape: Shape,
    letters: Letters,
}

#[derive(Default)]
struct Named {
    based: Option<String>,
    shape: Shape,
    letters: Letters,
    /// A table style that draws lines.
    lines: bool,
}

pub struct Paper {
    pub w: f64,
    pub h: f64,
    /// Top, right, bottom, left.
    pub edge: [f64; 4],
}

pub struct Docx {
    pub zip: Zip,
    pub blocks: Vec<Block>,
    pub paper: Paper,
    /// Relation and file, for the pictures.
    pub files: HashMap<String, String>,
    styles: HashMap<String, Named>,
    usual: Option<String>,
    shape: Shape,
    letters: Letters,
    /// By the number of the list: which description, and its own beginnings.
    lists: HashMap<u32, (u32, HashMap<usize, u32>)>,
    levels: HashMap<u32, HashMap<usize, Level>>,
    counts: HashMap<u32, Vec<Option<u32>>>,
    /// What the styles of the tables around the present place say.
    around: Vec<(Shape, Letters)>,
    /// The fonts of the theme for headings and for text.
    fonts: [String; 2],
}

fn number<T: std::str::FromStr>(a: &str, name: &str) -> Option<T> {
    attr(a, name)?.trim().parse().ok()
}

/// A length in twentieths of a point.
fn twips(a: &str, name: &str) -> Option<f64> {
    number::<f64>(a, name).map(|v| v / 20.0)
}

fn on(a: &str) -> Option<bool> {
    Some(attr(a, "val").is_none_or(|v| !matches!(&*v, "0" | "false" | "off" | "none")))
}

fn color(a: &str, name: &str) -> Option<u32> {
    attr(a, name).and_then(|c| u32::from_str_radix(&c, 16).ok())
}

fn skip(r: &mut Reader, name: &str) {
    let mut depth = 1;
    for e in r {
        match e {
            Event::Start(n, _) if n == name => depth += 1,
            Event::End(n) if n == name => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return;
        }
    }
}

fn fill(a: &str) -> Option<u32> {
    // Patterns are shown as their background.
    color(a, "fill")
}

/// The text without what cannot be read twice.
pub fn main_part(z: &Zip) -> String {
    let rels = z.text("_rels/.rels").unwrap_or_default();
    let main = xml::read(&rels).find_map(|e| match e {
        Event::Start("Relationship", a) if attr(a, "Type")?.ends_with("/officeDocument") => {
            Some(attr(a, "Target")?.trim_start_matches('/').to_string())
        }
        _ => None,
    });
    main.unwrap_or_else(|| "word/document.xml".into())
}

impl Docx {
    pub fn new(zip: Zip) -> Docx {
        let main = main_part(&zip);
        let Some(text) = zip.text(&main) else { fail("This is not a Word document") };
        let (dir, file) = main.rsplit_once('/').unwrap_or(("", &main));
        let mut d = Docx {
            blocks: vec![],
            paper: Paper { w: 595.3, h: 841.9, edge: [70.9; 4] },
            files: HashMap::new(),
            styles: HashMap::new(),
            usual: None,
            shape: Shape::default(),
            letters: Letters::default(),
            lists: HashMap::new(),
            levels: HashMap::new(),
            counts: HashMap::new(),
            around: vec![],
            fonts: ["Calibri".into(), "Calibri".into()],
            zip,
        };
        let part = |d: &Docx, name: &str| d.zip.text(&format!("{dir}/{name}")).unwrap_or_default();
        for e in xml::read(&part(&d, &format!("_rels/{file}.rels"))) {
            if let Event::Start("Relationship", a) = e {
                let target = attr(a, "Target").unwrap_or_default();
                let target = target.strip_prefix('/').map_or_else(|| format!("{dir}/{target}"), String::from);
                d.files.insert(attr(a, "Id").unwrap_or_default().into(), target);
            }
        }
        let theme = d.files.values().find(|f| f.contains("/theme/")).cloned().unwrap_or_default();
        d.read_theme(&d.zip.text(&theme).unwrap_or_default());
        d.read_styles(&part(&d, "styles.xml"));
        d.read_lists(&part(&d, "numbering.xml"));
        d.blocks = d.blocks(&mut xml::read(&text), "body");
        for (file, name, title) in [("footnotes", "footnote", "Footnotes"), ("endnotes", "endnote", "Endnotes"), ("comments", "comment", "Comments")] {
            let text = part(&d, &format!("{file}.xml"));
            let mut r = xml::read(&text);
            let mut first = true;
            while let Some(e) = r.next() {
                let Event::Start(n, a) = e else { continue };
                if n != name || attr(a, "type").is_some() {
                    continue;
                }
                let mut sign = format!("[{}] ", attr(a, "id").unwrap_or_default());
                if let Some(w) = attr(a, "author") {
                    sign = format!("{w}: ");
                }
                let mut b = d.blocks(&mut r, name);
                let small = |bold| Style { size: 9.0, bold, ..Style::default() };
                let piece = |text: String, bold| Piece::Text { text, style: small(bold), rise: 0.0, back: None };
                if let Some(Block::Paragraph(p)) = b.first_mut() {
                    p.pieces.insert(0, piece(sign, true));
                }
                if std::mem::take(&mut first) {
                    let head = Paragraph { pieces: vec![piece(title.into(), true)], before: 18.0, after: 4.0, line: 1.0, size: 9.0, ..Default::default() };
                    d.blocks.push(Block::Paragraph(head));
                }
                d.blocks.extend(b);
            }
        }
        d
    }

    fn read_theme(&mut self, t: &str) {
        let mut at = None;
        for e in xml::read(t) {
            match e {
                Event::Start("majorFont", _) => at = Some(0),
                Event::Start("minorFont", _) => at = Some(1),
                Event::Start("latin", a) => {
                    if let (Some(i), Some(f)) = (at.take(), attr(a, "typeface").filter(|f| !f.is_empty())) {
                        self.fonts[i] = f.into();
                    }
                }
                _ => {}
            }
        }
    }

    fn read_styles(&mut self, t: &str) {
        let mut r = xml::read(t);
        let mut now = String::new();
        let mut usual = true;
        while let Some(e) = r.next() {
            match e {
                Event::Start("docDefaults", _) => usual = true,
                Event::End("docDefaults") => usual = false,
                Event::Start("style", a) => {
                    usual = false;
                    now = attr(a, "styleId").unwrap_or_default().into();
                    if attr(a, "type").is_some_and(|t| t == "paragraph") && attr(a, "default").is_some_and(|d| d == "1" || d == "true") {
                        self.usual = Some(now.clone());
                    }
                    self.styles.insert(now.clone(), Named::default());
                }
                Event::Start("basedOn", a) => {
                    if let Some(s) = self.styles.get_mut(&now) {
                        s.based = attr(a, "val").map(|v| v.into());
                    }
                }
                Event::Start("tblBorders", _) => {
                    let lines = borders(&mut r, "tblBorders");
                    if let Some(s) = self.styles.get_mut(&now) {
                        s.lines = lines;
                    }
                }
                // What only holds for the first row of a table, and the like.
                Event::Start("tblStylePr", _) => skip(&mut r, "tblStylePr"),
                Event::Start("rPr", _) => {
                    let l = self.letters_of(&mut r).1;
                    if usual {
                        self.letters = l;
                    } else if let Some(s) = self.styles.get_mut(&now) {
                        s.letters = l;
                    }
                }
                Event::Start("pPr", _) => {
                    let p = self.shape_of(&mut r).1;
                    if usual {
                        self.shape = p;
                    } else if let Some(s) = self.styles.get_mut(&now) {
                        s.shape = p;
                    }
                }
                _ => {}
            }
        }
    }

    fn read_lists(&mut self, t: &str) {
        let mut r = xml::read(t);
        let (mut id, mut level, mut list) = (0, 0, 0);
        let mut own = false;
        while let Some(e) = r.next() {
            match e {
                Event::Start("abstractNum", a) => {
                    id = number(a, "abstractNumId").unwrap_or(0);
                    own = false;
                }
                Event::Start("num", a) => {
                    list = number(a, "numId").unwrap_or(0);
                    own = true;
                }
                Event::Start("abstractNumId", a) => {
                    self.lists.insert(list, (number(a, "val").unwrap_or(0), HashMap::new()));
                }
                Event::Start("lvlOverride", a) => level = number(a, "ilvl").unwrap_or(0),
                Event::Start("startOverride", a) => {
                    if let (Some(l), Some(n)) = (self.lists.get_mut(&list), number(a, "val")) {
                        l.1.insert(level, n);
                    }
                }
                Event::Start("lvl", a) if !own => {
                    level = number(a, "ilvl").unwrap_or(0);
                    let l = Level { kind: String::new(), text: String::new(), start: 1, shape: Shape::default(), letters: Letters::default() };
                    self.levels.entry(id).or_default().insert(level, l);
                }
                Event::Start(k @ ("start" | "numFmt" | "lvlText"), a) if !own => {
                    let Some(l) = self.levels.get_mut(&id).and_then(|l| l.get_mut(&level)) else { continue };
                    let v = attr(a, "val").unwrap_or_default();
                    match k {
                        "start" => l.start = v.parse().unwrap_or(1),
                        "numFmt" => l.kind = v.into(),
                        _ => l.text = v.into(),
                    }
                }
                Event::Start("pPr", _) => {
                    let s = self.shape_of(&mut r).1;
                    if let Some(l) = self.levels.get_mut(&id).and_then(|l| l.get_mut(&level)).filter(|_| !own) {
                        l.shape = s;
                    }
                }
                Event::Start("rPr", _) => {
                    let s = self.letters_of(&mut r).1;
                    if let Some(l) = self.levels.get_mut(&id).and_then(|l| l.get_mut(&level)).filter(|_| !own) {
                        l.letters = s;
                    }
                }
                _ => {}
            }
        }
    }

    /// The name of the style, and what is set beside it.
    fn letters_of(&self, r: &mut Reader) -> (Option<String>, Letters) {
        let (mut style, mut l) = (None, Letters::default());
        while let Some(e) = r.next() {
            match e {
                Event::End("rPr") => break,
                // How it was before a change.
                Event::Start("rPrChange", _) => skip(r, "rPrChange"),
                Event::Start(k, a) => match k {
                    "rStyle" => style = attr(a, "val").map(|v| v.into()),
                    "b" => l.bold = on(a),
                    "i" => l.italic = on(a),
                    "u" => l.underline = on(a),
                    "strike" | "dstrike" => l.strike = on(a),
                    "vanish" => l.hidden = on(a),
                    "caps" => l.caps = on(a),
                    "sz" => l.size = number::<f64>(a, "val").map(|v| v / 2.0),
                    "color" => l.color = Some(color(a, "val").unwrap_or(0)),
                    "shd" => l.back = Some(fill(a)),
                    "highlight" => {
                        l.back = Some(match attr(a, "val").as_deref() {
                            Some("yellow") => Some(0xFFFF00),
                            Some("green") => Some(0x60FF60),
                            Some("cyan") => Some(0x60FFFF),
                            Some("magenta") => Some(0xFF80FF),
                            Some("red") => Some(0xFF8080),
                            Some("lightGray" | "darkGray") => Some(0xD0D0D0),
                            _ => None,
                        });
                    }
                    "vertAlign" => {
                        l.raised = Some(match attr(a, "val").as_deref() {
                            Some("superscript") => 1,
                            Some("subscript") => -1,
                            _ => 0,
                        });
                    }
                    "rFonts" => {
                        l.font = match attr(a, "asciiTheme") {
                            Some(t) => Some(self.fonts[!t.starts_with("major") as usize].clone()),
                            None => attr(a, "ascii").or_else(|| attr(a, "hAnsi")).map(|v| v.into()),
                        };
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        (style, l)
    }

    fn shape_of(&mut self, r: &mut Reader) -> (Option<String>, Shape) {
        let (mut style, mut s) = (None, Shape::default());
        let mut level = 0;
        while let Some(e) = r.next() {
            match e {
                Event::End("pPr") => break,
                Event::Start("pPrChange", _) => skip(r, "pPrChange"),
                // The mark at the end of the paragraph.
                Event::Start("rPr", _) => skip(r, "rPr"),
                Event::Start("sectPr", _) => self.paper(r),
                Event::Start(k, a) => match k {
                    "pStyle" => style = attr(a, "val").map(|v| v.into()),
                    "jc" => {
                        s.align = Some(match attr(a, "val").as_deref() {
                            Some("center") => Align::Center,
                            Some("right" | "end") => Align::Right,
                            Some("both" | "distribute") => Align::Both,
                            _ => Align::Left,
                        });
                    }
                    "ind" => {
                        s.left = twips(a, "left").or(twips(a, "start")).or(s.left);
                        s.right = twips(a, "right").or(twips(a, "end")).or(s.right);
                        s.first = twips(a, "hanging").map(|h| -h).or(twips(a, "firstLine")).or(s.first);
                    }
                    "spacing" => {
                        s.before = twips(a, "before");
                        s.after = twips(a, "after");
                        s.line = number::<f64>(a, "line").map(|v| match attr(a, "lineRule").as_deref() {
                            Some("exact") => -v / 20.0,
                            Some("atLeast") => 1.0,
                            _ => v / 240.0,
                        });
                    }
                    "ilvl" => level = number(a, "val").unwrap_or(0),
                    "numId" => s.list = Some((number(a, "val").unwrap_or(0), 0)),
                    "contextualSpacing" => s.tight = on(a),
                    "pageBreakBefore" => s.new_page = on(a),
                    "shd" => s.back = Some(fill(a)),
                    "tab" => {
                        let kind = attr(a, "val").unwrap_or_default();
                        if let Some(at) = twips(a, "pos").filter(|_| !matches!(&*kind, "clear" | "bar")) {
                            let dots = attr(a, "leader").is_some_and(|l| l != "none");
                            s.tabs.push(Tab { at, right: matches!(&*kind, "right" | "end" | "decimal"), dots });
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if let Some(l) = &mut s.list {
            l.1 = level;
        }
        (style, s)
    }

    fn paper(&mut self, r: &mut Reader) {
        while let Some(e) = r.next() {
            match e {
                Event::End("sectPr") => break,
                Event::Start("pgSz", a) => {
                    let p = &mut self.paper;
                    (p.w, p.h) = (twips(a, "w").unwrap_or(p.w).clamp(72.0, 4000.0), twips(a, "h").unwrap_or(p.h).clamp(72.0, 4000.0));
                }
                Event::Start("pgMar", a) => {
                    for (i, k) in ["top", "right", "bottom", "left"].iter().enumerate() {
                        let most = if i % 2 == 0 { self.paper.h } else { self.paper.w } / 3.0;
                        self.paper.edge[i] = twips(a, k).unwrap_or(70.9).abs().clamp(10.0, most);
                    }
                }
                _ => {}
            }
        }
    }

    /// What a style says, with everything that it is based on.
    fn named(&self, name: &str) -> (Shape, Letters) {
        let mut chain = vec![];
        let mut next = Some(name.to_string());
        while let Some(s) = next.as_ref().and_then(|n| self.styles.get(n)).filter(|_| chain.len() < 20) {
            chain.push(s);
            next = s.based.clone();
        }
        let (mut shape, mut letters) = (Shape::default(), Letters::default());
        for s in chain.iter().rev() {
            shape.over(&s.shape);
            letters.over(&s.letters);
        }
        (shape, letters)
    }

    fn blocks(&mut self, r: &mut Reader, until: &str) -> Vec<Block> {
        let mut all: Vec<Block> = vec![];
        while let Some(e) = r.next() {
            match e {
                Event::End(n) if n == until => break,
                Event::Start("Fallback", _) => skip(r, "Fallback"),
                Event::Start("p", _) => {
                    let mut inner = vec![];
                    let p = self.paragraph(r, &mut inner);
                    if let Some(Block::Paragraph(q)) = all.last_mut() {
                        // Between two paragraphs only the larger one of the gaps counts, or none at all.
                        let same = q.style == p.style;
                        if same && q.tight {
                            q.after = 0.0;
                        }
                        q.after = if same && p.tight { 0.0 } else { (q.after - p.before).max(0.0) };
                    }
                    all.push(Block::Paragraph(p));
                    all.extend(inner);
                }
                Event::Start("tbl", _) => all.push(Block::Table(self.table(r))),
                Event::Start("sectPr", _) => self.paper(r),
                _ => {}
            }
        }
        if let Some(Block::Paragraph(p)) = all.first_mut().filter(|_| until == "tc") {
            p.before = 0.0;
        }
        all
    }

    fn style(&self, l: &Letters) -> (Style, f64) {
        let (family, scale) = l.font.as_deref().map_or((Family::Sans, 1.0), Family::like);
        let mut size = l.size.unwrap_or(10.0).clamp(1.0, 400.0) * scale;
        let rise = match l.raised {
            Some(1) => size * 0.35,
            Some(-1) => -size * 0.12,
            _ => 0.0,
        };
        if rise != 0.0 {
            size *= 0.65;
        }
        let yes = |b: Option<bool>| b.unwrap_or(false);
        let s = Style {
            family,
            size,
            bold: yes(l.bold),
            italic: yes(l.italic),
            underline: yes(l.underline),
            strike: yes(l.strike),
            color: l.color.unwrap_or(0),
        };
        (s, rise)
    }

    /// `inner`: text boxes in the paragraph; they come after it.
    fn paragraph(&mut self, r: &mut Reader, inner: &mut Vec<Block>) -> Paragraph {
        let (mut shape, mut letters) = (self.shape.clone(), self.letters.clone());
        if let Some((s, l)) = self.around.last() {
            shape.over(s);
            letters.over(l);
        }
        let mut own = Shape::default();
        let mut style = self.usual.clone().unwrap_or_default();
        let apply = |d: &Docx, name: &str, shape: &mut Shape, letters: &mut Letters| {
            let (s, l) = d.named(name);
            shape.over(&s);
            letters.over(&l);
        };
        let mut pieces = vec![];
        let mut known = false;
        while let Some(e) = r.next() {
            match e {
                Event::End("p") => break,
                Event::Start("pPr", _) => {
                    let (name, s) = self.shape_of(r);
                    style = name.unwrap_or(style);
                    apply(self, &style, &mut shape, &mut letters);
                    (known, own) = (true, s);
                }
                Event::Start("Fallback", _) => skip(r, "Fallback"),
                Event::Start("r", _) => {
                    if !std::mem::replace(&mut known, true) {
                        apply(self, &style, &mut shape, &mut letters);
                    }
                    self.run(r, "r", &letters, &mut pieces, inner);
                }
                _ => {}
            }
        }
        if !known {
            apply(self, &style, &mut shape, &mut letters);
        }
        // The list stands between the style and what is set at the paragraph itself.
        let mut label = None;
        if let Some((list, level)) = own.list.or(shape.list).filter(|l| l.0 > 0) {
            if let Some((text, l)) = self.count(list, level) {
                shape.over(&l.shape);
                let mut look = letters.clone();
                look.over(&l.letters);
                // Signs are often taken from fonts that only have signs.
                if l.kind == "bullet" {
                    look.font = None;
                }
                label = Some((text, self.style(&look).0)).filter(|t| !t.0.is_empty());
            }
        }
        shape.over(&own);
        shape.tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
        Paragraph {
            pieces,
            align: shape.align.unwrap_or_default(),
            left: shape.left.unwrap_or(0.0),
            right: shape.right.unwrap_or(0.0),
            first: shape.first.unwrap_or(0.0),
            before: shape.before.unwrap_or(0.0).clamp(0.0, 400.0),
            after: shape.after.unwrap_or(0.0).clamp(0.0, 400.0),
            line: shape.line.unwrap_or(1.0).clamp(-400.0, 10.0),
            label,
            new_page: shape.new_page.unwrap_or(false),
            back: shape.back.flatten(),
            tabs: shape.tabs,
            size: self.style(&letters).0.size,
            style,
            tight: shape.tight.unwrap_or(false),
        }
    }

    /// The next number of a list, and how it looks.
    fn count(&mut self, list: u32, level: usize) -> Option<(String, Level)> {
        let (id, starts) = self.lists.get(&list)?;
        let levels = self.levels.get(id)?;
        let l = levels.get(&level)?.clone();
        // Lists with a beginning of their own count alone.
        let key = if starts.is_empty() { *id } else { list | 1 << 31 };
        let counts = self.counts.entry(key).or_insert_with(|| vec![None; 10]);
        if counts.len() <= level {
            return None;
        }
        let start = |i: usize| starts.get(&i).copied().or(levels.get(&i).map(|l| l.start)).unwrap_or(1);
        counts[level] = Some(counts[level].map_or(start(level), |n| n.wrapping_add(1)));
        counts[level + 1..].fill(None);
        if l.kind == "bullet" {
            let c = l.text.chars().next().unwrap_or('•');
            // Symbol and Wingdings keep their signs where no other font has any.
            let c = match c {
                'o' => '◦',
                '\u{F0A7}' | '\u{A7}' => '▪',
                '\u{F0D8}' => '➢',
                '\u{F0FC}' => '✓',
                '\u{E000}'..='\u{F8FF}' => '•',
                c => c,
            };
            return Some((c.into(), l));
        }
        let mut text = String::new();
        let mut chars = l.text.chars();
        while let Some(c) = chars.next() {
            let Some(i) = Some(c).filter(|c| *c == '%').and_then(|_| chars.next()?.to_digit(10)) else {
                text.push(c);
                continue;
            };
            let i = (i as usize).saturating_sub(1);
            let n = counts.get(i).copied().flatten().unwrap_or(start(i));
            text.push_str(&count_as(n, levels.get(&i).map_or("decimal", |l| &l.kind)));
        }
        Some((text, l))
    }

    fn run(&mut self, r: &mut Reader, until: &str, base: &Letters, out: &mut Vec<Piece>, inner: &mut Vec<Block>) {
        let mut letters = base.clone();
        let mut text = String::new();
        let mut in_text = false;
        let mut size = (0.0, 0.0);
        while let Some(e) = r.next() {
            match e {
                Event::End(n) if n == until => break,
                Event::Start("rPr", _) => {
                    let (name, own) = self.letters_of(r);
                    if let Some(n) = name {
                        letters.over(&self.named(&n).1);
                    }
                    letters.over(&own);
                }
                Event::Start("t", _) => in_text = true,
                Event::End("t") => in_text = false,
                Event::Text(t) if in_text => text.push_str(&t),
                Event::Start("tab", _) => text.push('\t'),
                Event::Start("cr", _) => text.push('\n'),
                Event::Start("br", a) => text.push(if attr(a, "type").is_some_and(|t| t == "page") { '\x0C' } else { '\n' }),
                Event::Start("noBreakHyphen", _) => text.push('\u{2011}'),
                Event::Start("footnoteReference" | "endnoteReference", a) => {
                    text.push_str(&format!("[{}]", attr(a, "id").unwrap_or_default()));
                }
                Event::Start("Fallback", _) => skip(r, "Fallback"),
                Event::Start("txbxContent", _) => inner.extend(self.blocks(r, "txbxContent")),
                // In units of which a point has 12700.
                Event::Start("extent", a) => size = (number(a, "cx").unwrap_or(0.0) / 12700.0, number(a, "cy").unwrap_or(0.0) / 12700.0),
                Event::Start("shape", a) => size = css_size(&attr(a, "style").unwrap_or_default()).unwrap_or(size),
                Event::Start("blip", a) => {
                    if let Some(id) = attr(a, "embed") {
                        self.flush(&mut text, &letters, out);
                        out.push(Piece::Image(id.into(), size.0, size.1));
                    }
                }
                Event::Start("imagedata", a) => {
                    if let Some(id) = attr(a, "id") {
                        self.flush(&mut text, &letters, out);
                        out.push(Piece::Image(id.into(), size.0, size.1));
                    }
                }
                _ => {}
            }
        }
        self.flush(&mut text, &letters, out);
    }

    fn flush(&self, text: &mut String, letters: &Letters, out: &mut Vec<Piece>) {
        let mut text = std::mem::take(text);
        if text.is_empty() || letters.hidden == Some(true) {
            return;
        }
        if letters.caps == Some(true) {
            text = text.to_uppercase();
        }
        let (style, rise) = self.style(letters);
        out.push(Piece::Text { text, style, rise, back: letters.back.flatten() });
    }

    fn table(&mut self, r: &mut Reader) -> Table {
        let mut t = Table { cols: vec![], rows: vec![], lines: false };
        self.around.push(Default::default());
        while let Some(e) = r.next() {
            match e {
                Event::End("tbl") => break,
                Event::Start("tblStyle", a) => {
                    let mut name = attr(a, "val").map(String::from);
                    if let (Some(n), Some(l)) = (&name, self.around.len().checked_sub(1)) {
                        self.around[l] = self.named(n);
                    }
                    for _ in 0..10 {
                        let Some(s) = name.as_ref().and_then(|n| self.styles.get(n)) else { break };
                        t.lines |= s.lines;
                        name = s.based.clone();
                    }
                }
                Event::Start("tblBorders", _) => t.lines = borders(r, "tblBorders"),
                Event::Start("tcBorders", _) => t.lines |= borders(r, "tcBorders"),
                Event::Start("gridCol", a) => t.cols.push(twips(a, "w").unwrap_or(40.0).clamp(4.0, 2000.0)),
                Event::Start("tblGridChange", _) => skip(r, "tblGridChange"),
                Event::Start("tr", _) => t.rows.push(vec![]),
                Event::Start("tc", _) => {
                    let c = self.cell(r, &mut t.lines);
                    match t.rows.last_mut() {
                        Some(row) => row.push(c),
                        None => t.rows.push(vec![c]),
                    }
                }
                _ => {}
            }
        }
        self.around.pop();
        let wide = t.rows.iter().map(|r| r.iter().map(|c| c.span).sum()).max().unwrap_or(0);
        t.cols.resize(wide.max(t.cols.len()), 60.0);
        t
    }

    fn cell(&mut self, r: &mut Reader, lines: &mut bool) -> Cell {
        let mut c = Cell { blocks: vec![], span: 1, below: false, back: None };
        // The settings come first; `peek` is not needed, as everything else is a block.
        let mut ahead = r.clone();
        if let Some(Event::Start("tcPr", _)) = ahead.by_ref().find(|e| !matches!(e, Event::Text(_))) {
            while let Some(e) = ahead.next() {
                match e {
                    Event::End("tcPr") => break,
                    Event::Start("gridSpan", a) => c.span = number(a, "val").unwrap_or(1).clamp(1, 64),
                    Event::Start("vMerge", a) => c.below = attr(a, "val").is_none_or(|v| v != "restart"),
                    Event::Start("shd", a) => c.back = fill(a),
                    Event::Start("tcBorders", _) => *lines |= borders(&mut ahead, "tcBorders"),
                    _ => {}
                }
            }
            *r = ahead;
        }
        c.blocks = self.blocks(r, "tc");
        c
    }
}

fn borders(r: &mut Reader, until: &str) -> bool {
    let mut any = false;
    for e in r {
        match e {
            Event::End(n) if n == until => break,
            Event::Start(_, a) => any |= attr(a, "val").is_some_and(|v| !matches!(&*v, "nil" | "none")),
            _ => {}
        }
    }
    any
}

/// Width and height in the way of old drawings: `width:120pt;height:2in`.
fn css_size(s: &str) -> Option<(f64, f64)> {
    let one = |name: &str| {
        let v = s.split(';').filter_map(|p| p.split_once(':')).find(|p| p.0.trim() == name)?.1.trim();
        let n = v.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(v.len());
        let unit = match &v[n..] {
            "in" => 72.0,
            "cm" => 28.35,
            "mm" => 2.835,
            "px" => 0.75,
            _ => 1.0,
        };
        Some(v[..n].parse::<f64>().ok()? * unit)
    };
    Some((one("width")?, one("height")?))
}

fn count_as(n: u32, kind: &str) -> String {
    let letters = |a: u8| {
        let i = n.max(1) - 1;
        ((a + (i % 26) as u8) as char).to_string().repeat((i / 26 + 1).min(5) as usize)
    };
    match kind {
        "lowerLetter" => letters(b'a'),
        "upperLetter" => letters(b'A'),
        "lowerRoman" => roman(n).to_lowercase(),
        "upperRoman" => roman(n),
        "decimalZero" => format!("{n:02}"),
        "none" => String::new(),
        _ => n.to_string(),
    }
}

fn roman(mut n: u32) -> String {
    let mut s = String::new();
    if n > 4000 {
        return n.to_string();
    }
    for (v, r) in [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ] {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}
