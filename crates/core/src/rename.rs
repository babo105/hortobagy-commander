//! Renames many files by a pattern. The window shows the new names before anything happens.
use crate::cell::*;
use crate::edit::LineEdit;
use crate::key::{Key, Mouse, K};
use crate::panel::Entry;
use crate::window::{Window, Wish};
use chrono::{DateTime, Local};
use regex::{NoExpand, Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Letter case of the new names.
const CASES: [&str; 4] = ["as it is", "lower", "UPPER", "First Letters"];

pub struct Rules {
    pub name: String,
    pub ext: String,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case: usize,
    pub start: i64,
    pub step: i64,
}

/// `[N]` name, `[N2-5]` some letters of it, `[E]` extension, `[P]` name of the directory,
/// `[C]` or `[C3]` counter, `[Y] [M] [D] [h] [m] [s]` time of the file, `[[]` a bracket.
fn expand(pattern: &str, e: &Entry, parent: &str, count: i64) -> Result<String, String> {
    let (name, ext) = e.split();
    let time = e.time.map(DateTime::<Local>::from);
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('[') {
        out += &rest[..i];
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix("[]") {
            out.push('[');
            rest = r;
            continue;
        }
        let Some(end) = rest.find(']') else { return Err("A ] is missing".into()) };
        let what = &rest[..end];
        rest = &rest[end + 1..];
        let wrong = || format!("[{what}] is not known");
        let mut c = what.chars();
        let (kind, arg) = (c.next().ok_or_else(wrong)?, c.as_str());
        match kind {
            'N' | 'E' | 'P' => {
                let s = match kind {
                    'N' => name,
                    'E' => ext,
                    _ => parent,
                };
                out += &part(s, arg).ok_or_else(wrong)?;
            }
            'C' => {
                let n = if arg.is_empty() { 1 } else { arg.parse::<usize>().ok().filter(|n| *n <= 20).ok_or_else(wrong)? };
                out += &format!("{count:0n$}");
            }
            'Y' | 'M' | 'D' | 'h' | 'm' | 's' if arg.is_empty() => {
                let f = match kind {
                    'Y' => "%Y",
                    'M' => "%m",
                    'D' => "%d",
                    'h' => "%H",
                    'm' => "%M",
                    _ => "%S",
                };
                out += &time.ok_or("The time of the file is not known")?.format(f).to_string();
            }
            _ => return Err(wrong()),
        }
    }
    Ok(out + rest)
}

/// `2-5`: from the second letter to the fifth, `3-`: from the third, `4`: only the fourth.
fn part(s: &str, arg: &str) -> Option<String> {
    if arg.is_empty() {
        return Some(s.into());
    }
    let (a, b) = match arg.split_once('-') {
        Some((a, "")) => (a.parse().ok()?, usize::MAX),
        Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
        None => (arg.parse().ok()?, arg.parse().ok()?),
    };
    let a: usize = a;
    (a > 0).then(|| s.chars().skip(a - 1).take((b + 1).saturating_sub(a)).collect())
}

fn first_letters(s: &str) -> String {
    let mut start = true;
    let mut out = String::new();
    for c in s.chars() {
        if start { out.extend(c.to_uppercase()) } else { out.extend(c.to_lowercase()) }
        start = !c.is_alphanumeric() && c != '\'';
    }
    out
}

/// A name that every system takes.
fn problem(n: &str) -> Option<&'static str> {
    if n.is_empty() || n == "." || n == ".." {
        return Some("No name");
    }
    let bad = |c: char| c == '/' || c == '\0' || cfg!(windows) && (c < ' ' || "\\:*?\"<>|".contains(c));
    if n.chars().any(bad) {
        return Some("Bad character");
    }
    if cfg!(windows) {
        if n.ends_with(['.', ' ']) {
            return Some("Bad ending");
        }
        let base = n.split('.').next().unwrap_or("").trim_end().to_uppercase();
        let port = base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit();
        if port || ["CON", "PRN", "AUX", "NUL"].contains(&&base[..]) {
            return Some("Reserved name");
        }
    }
    (n.len() > 255).then_some("Too long")
}

/// The new name in the directory of the old one.
fn beside(e: &Entry, n: &str) -> OsString {
    match Path::new(&e.os).parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => p.join(n).into(),
        None => n.into(),
    }
}

impl Rules {
    fn finder(&self) -> Result<Option<Regex>, String> {
        if self.search.is_empty() {
            return Ok(None);
        }
        let s = if self.regex { self.search.clone() } else { regex::escape(&self.search) };
        // Plain text is searched like file names are: without regard to case.
        let r = RegexBuilder::new(&s).case_insensitive(!self.regex).build();
        r.map(Some).map_err(|_| "The regular expression is wrong".into())
    }

    /// The new name of each file, or what is wrong with it.
    pub fn names(&self, files: &[Entry], parent: &str, others: &HashSet<String>) -> Vec<Result<String, String>> {
        let find = match self.finder() {
            Ok(f) => f,
            Err(e) => return files.iter().map(|_| Err(e.clone())).collect(),
        };
        let one = |(i, e): (usize, &Entry)| {
            let count = self.start.saturating_add(self.step.saturating_mul(i as i64));
            let mut n = expand(&self.name, e, parent, count)?;
            let x = expand(&self.ext, e, parent, count)?;
            if !x.is_empty() && !e.dir {
                n = format!("{n}.{x}");
            }
            if let Some(f) = &find {
                n = if self.regex { f.replace_all(&n, &self.replace[..]) } else { f.replace_all(&n, NoExpand(&self.replace)) }.into_owned();
            }
            let n = match self.case {
                1 => n.to_lowercase(),
                2 => n.to_uppercase(),
                3 => match n.rfind('.').filter(|i| *i > 0 && !e.dir) {
                    Some(i) => first_letters(&n[..i]) + &n[i..].to_lowercase(),
                    None => first_letters(&n),
                },
                _ => n,
            };
            match problem(&n) {
                Some(p) => Err(format!("{p}: {n}")),
                None => Ok(n),
            }
        };
        let mut v: Vec<Result<String, String>> = files.iter().enumerate().map(one).collect();
        let mut seen: HashMap<String, usize> = HashMap::new();
        // In a list of found files the names can be in different directories.
        let place = |e: &Entry, n: &str| beside(e, n).to_string_lossy().to_lowercase();
        for (e, n) in files.iter().zip(&v) {
            if let Ok(n) = n {
                *seen.entry(place(e, n)).or_default() += 1;
            }
        }
        for (e, r) in files.iter().zip(&mut v) {
            let Ok(n) = r else { continue };
            let low = place(e, n);
            if seen[&low] > 1 {
                *r = Err(format!("Twice: {n}"));
            } else if others.contains(&low) {
                *r = Err(format!("Exists: {n}"));
            }
        }
        v
    }
}

pub struct Rename {
    dir: PathBuf,
    parent: String,
    files: Vec<Entry>,
    /// Lower case names of the files that stay.
    others: HashSet<String>,
    /// Name, extension, search, replace, first number, step.
    text: [LineEdit; 6],
    regex: bool,
    case: usize,
    /// The six lines, then the regular expression and the case.
    focus: usize,
    top: usize,
    page: usize,
    new: Vec<Result<String, String>>,
    /// The last renaming can be taken back.
    undo: bool,
    spots: Vec<(Rect, usize)>,
}

const LABELS: [&str; 6] = ["Name", "Extension", "Search", "Replace with", "Counter from", "Step"];

impl Rename {
    pub fn new(dir: PathBuf, files: Vec<Entry>, all: &[Entry], undo: bool) -> Rename {
        let mine: HashSet<&OsString> = files.iter().map(|e| &e.os).collect();
        let others = all.iter().filter(|e| !mine.contains(&e.os)).map(|e| e.name.to_lowercase()).collect();
        let parent = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let text = ["[N]", "[E]", "", "", "1", "1"].map(LineEdit::new);
        let mut r = Rename { dir, parent, files, others, text, regex: false, case: 0, focus: 0, top: 0, page: 1, new: vec![], undo, spots: vec![] };
        r.update();
        r
    }

    fn update(&mut self) {
        let t = |i: usize| self.text[i].text();
        let number = |i: usize| t(i).trim().parse().unwrap_or(1);
        let r = Rules {
            name: t(0),
            ext: t(1),
            search: t(2),
            replace: t(3),
            regex: self.regex,
            case: self.case,
            start: number(4),
            step: number(5),
        };
        self.new = r.names(&self.files, &self.parent, &self.others);
    }

    fn flip(&mut self, d: usize) {
        if self.focus == 6 {
            self.regex = !self.regex;
        } else {
            self.case = (self.case + d) % CASES.len();
        }
    }

    fn go(&self) -> Wish {
        let bad = self.new.iter().filter(|n| n.is_err()).count();
        if bad > 0 {
            return Wish::Message("Rename".into(), format!("{bad} of the new names cannot be used. They are marked in the list."));
        }
        let pairs = self.files.iter().zip(&self.new).filter_map(|(e, n)| Some((e, n.as_ref().ok()?))).filter(|(e, n)| e.name != **n);
        let pairs: Vec<_> = pairs.map(|(e, n)| (e.os.clone(), beside(e, n))).collect();
        if pairs.is_empty() { Wish::Message("Rename".into(), "The new names are the same as the old ones.".into()) } else { Wish::Rename(self.dir.clone(), pairs) }
    }
}

impl Window for Rename {
    fn key(&mut self, key: Key) -> Wish {
        let last = self.files.len().saturating_sub(self.page);
        match key.k {
            K::Esc | K::F(10) => return Wish::Close,
            K::F(1) => return Wish::Help,
            K::Enter | K::F(6) => return self.go(),
            K::F(8) if self.undo => return Wish::Undo,
            K::Tab if key.shift => self.focus = (self.focus + 7) % 8,
            K::Up => self.focus = (self.focus + 7) % 8,
            K::Tab | K::Down => self.focus = (self.focus + 1) % 8,
            K::PgDn => self.top = (self.top + self.page).min(last),
            K::PgUp => self.top = self.top.saturating_sub(self.page),
            K::Char(' ') | K::Right if self.focus > 5 => self.flip(1),
            K::Left if self.focus > 5 => self.flip(CASES.len() - 1),
            _ => {
                if let Some(t) = self.text.get_mut(self.focus) {
                    t.key(key);
                }
            }
        }
        self.update();
        Wish::Nothing
    }

    fn paste(&mut self, s: &str) {
        if let Some(t) = self.text.get_mut(self.focus) {
            t.insert(s.lines().next().unwrap_or(""));
        }
        self.update();
    }

    fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> Wish {
        let last = self.files.len().saturating_sub(self.page);
        match m {
            Mouse::WheelUp => self.top = self.top.saturating_sub(3),
            Mouse::WheelDown => self.top = (self.top + 3).min(last),
            Mouse::Left => {
                if let Some((_, i)) = self.spots.iter().find(|s| s.0.has(x, y)) {
                    self.focus = *i;
                    if self.focus > 5 {
                        self.flip(1);
                    }
                    self.update();
                }
            }
            _ => {}
        }
        Wish::Nothing
    }

    fn full(&self) -> bool {
        true
    }

    fn draw(&mut self, b: &mut Buf) {
        let (w, h) = (b.w, b.h);
        b.fill(Rect::new(0, 0, w, h), ' ', 0x70);
        let bad = self.new.iter().filter(|n| n.is_err()).count();
        let state = if bad > 0 { format!("{bad} wrong of {}", self.files.len()) } else { format!("{} files", self.files.len()) };
        crate::app::title_line(b, "Rename: ", &self.dir.to_string_lossy(), &state);
        b.cursor = None;
        self.spots.clear();
        let half = w / 2;
        for (i, t) in self.text.iter_mut().enumerate() {
            let r = Rect::new((i as i32 % 2) * half + 15, 2 + i as i32 / 2, half - 17, 1);
            b.text(r.x - 13, r.y, 12, LABELS[i], 0x70);
            t.draw(b, r.x, r.y, r.w.max(1), 0x30, '·', i == self.focus);
            self.spots.push((r, i));
        }
        for (i, s) in [format!("[{}] Regular expression", if self.regex { 'x' } else { ' ' }), format!("Letters: ◄ {} ►", CASES[self.case])].iter().enumerate() {
            let r = Rect::new(i as i32 * half + 2, 5, half - 4, 1);
            b.text(r.x, r.y, r.w, s, if self.focus == 6 + i { 0x0F } else { 0x70 });
            self.spots.push((r, 6 + i));
        }
        b.text(2, 6, w - 4, "[N] name   [N2-5] some letters   [E] extension   [P] directory", 0x70);
        b.text(2, 7, w - 4, "[C] [C3] counter   [Y] [M] [D] [h] [m] [s] time of the file   [[] a bracket", 0x70);
        let r = Rect::new(0, 8, w, h - 9);
        b.fill(r, ' ', 0x1B);
        self.page = r.h.max(1) as usize;
        self.top = self.top.min(self.files.len().saturating_sub(self.page));
        for (i, (e, n)) in self.files.iter().zip(&self.new).enumerate().skip(self.top).take(self.page) {
            let y = r.y + (i - self.top) as i32;
            b.text(1, y, half - 3, &cut(&e.name, half - 3), 0x1B);
            b.text(half - 1, y, 1, "»", 0x1B);
            match n {
                Ok(n) => b.text(half + 1, y, w - half - 2, &cut(n, w - half - 2), if *n == e.name { 0x1B } else { 0x1E }),
                Err(s) => b.text(half + 1, y, w - half - 2, &cut(s, w - half - 2), 0x1C),
            };
        }
        crate::app::key_bar(b, &["Help", "", "", "", "", "Rename", "", if self.undo { "Undo" } else { "" }, "", "Quit"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(n: &str, dir: bool) -> Entry {
        let time = Local::now().date_naive().and_hms_opt(4, 5, 6).unwrap().and_local_timezone(Local).unwrap();
        Entry { os: n.into(), name: n.into(), dir, link: false, hidden: false, exec: false, size: 0, time: Some(time.into()), mode: None, sel: false }
    }

    fn rules(name: &str) -> Rules {
        Rules { name: name.into(), ext: "[E]".into(), search: String::new(), replace: String::new(), regex: false, case: 0, start: 1, step: 1 }
    }

    #[test]
    fn patterns() {
        let v = [file("Árvíztűrő kép.JPG", false), file("b.c.txt", false), file("dirs.x", true)];
        let go = |r: Rules| r.names(&v, "szülő", &HashSet::new()).into_iter().map(|n| n.unwrap_or_else(|e| format!("!{e}"))).collect::<Vec<_>>();
        assert_eq!(go(rules("[N]")), ["Árvíztűrő kép.JPG", "b.c.txt", "dirs.x"]);
        assert_eq!(go(Rules { start: 8, step: 5, ..rules("[P] [C3] [N2-4]") }), ["szülő 008 rví.JPG", "szülő 013 .c.txt", "szülő 018 irs"]);
        assert_eq!(go(Rules { case: 3, ..rules("[N]") })[0], "Árvíztűrő Kép.jpg");
        assert_eq!(go(Rules { case: 1, ..rules("[h][m][s][[]x][N1]") })[0], "040506[x]á.jpg");
        assert_eq!(go(Rules { search: "KÉP".into(), replace: "$1".into(), ..rules("[N]") })[0], "Árvíztűrő $1.JPG");
        assert_eq!(go(Rules { search: r"(\w+) (\w+)\.".into(), replace: "$2-$1.".into(), regex: true, ..rules("[N]") })[0], "kép-Árvíztűrő.JPG");
        assert!(go(Rules { search: "(".into(), regex: true, ..rules("[N]") })[0].starts_with("!The regular"));
        assert_eq!(go(rules("[X]"))[0], "![X] is not known");
        assert_eq!(go(rules("[N"))[0], "!A ] is missing");
        assert!(go(Rules { ext: String::new(), ..rules("a") }).iter().all(|n| n == "!Twice: a"));
        assert!(go(rules("a/b"))[0].starts_with("!Bad character"));
        let taken = HashSet::from(["x1.jpg".to_string()]);
        assert_eq!(rules("X[C]").names(&v[..1], "", &taken)[0], Err("Exists: X1.JPG".into()));
    }
}
