//! Colours of source files, as in the Borland editors. Each language is a small text file: the ones
//! in `languages/` are built in, others are read from the `languages` directory of the settings.
//! docs/languages.md describes the format.
use crate::cell::Palette;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

const BUILT_IN: &[&str] = &[
    include_str!("../languages/pascal.lang"),
    include_str!("../languages/c.lang"),
    include_str!("../languages/cpp.lang"),
    include_str!("../languages/javascript.lang"),
    include_str!("../languages/assembler.lang"),
    include_str!("../languages/basic.lang"),
    include_str!("../languages/batch.lang"),
    include_str!("../languages/clipper.lang"),
    include_str!("../languages/cobol.lang"),
    include_str!("../languages/csharp.lang"),
    include_str!("../languages/css.lang"),
    include_str!("../languages/dart.lang"),
    include_str!("../languages/go.lang"),
    include_str!("../languages/hlasm.lang"),
    include_str!("../languages/html.lang"),
    include_str!("../languages/ini.lang"),
    include_str!("../languages/java.lang"),
    include_str!("../languages/jcl.lang"),
    include_str!("../languages/json.lang"),
    include_str!("../languages/kotlin.lang"),
    include_str!("../languages/makefile.lang"),
    include_str!("../languages/markdown.lang"),
    include_str!("../languages/mumps.lang"),
    include_str!("../languages/natural.lang"),
    include_str!("../languages/php.lang"),
    include_str!("../languages/pli.lang"),
    include_str!("../languages/powershell.lang"),
    include_str!("../languages/python.lang"),
    include_str!("../languages/rexx.lang"),
    include_str!("../languages/rpg.lang"),
    include_str!("../languages/ruby.lang"),
    include_str!("../languages/rust.lang"),
    include_str!("../languages/shell.lang"),
    include_str!("../languages/sql.lang"),
    include_str!("../languages/swift.lang"),
    include_str!("../languages/tal.lang"),
    include_str!("../languages/toml.lang"),
    include_str!("../languages/typescript.lang"),
    include_str!("../languages/xml.lang"),
    include_str!("../languages/yaml.lang"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Word,
    Comment,
    Str,
    Number,
    Directive,
    Asm,
}

impl Kind {
    /// The colour on the background of the panels.
    pub fn color(self, p: &Palette) -> u8 {
        let light = |c: (u8, u8, u8)| c.0 as i32 * 3 + c.1 as i32 * 6 + c.2 as i32;
        let back = light(p[1]);
        let dark = back < 1280;
        let (c, other) = match self {
            Kind::Text => (14, 11),
            Kind::Word => (15, 9),
            Kind::Comment => (7, 8),
            Kind::Str => (11, 14),
            Kind::Number => (3, 10),
            Kind::Directive => (12, 13),
            Kind::Asm => (10, 10),
        };
        let c = if dark { c } else { other };
        // Own colours may hide one of these; the colour of the panel's text can always be read.
        if (light(p[c as usize]) - back).abs() < 500 { 11 } else { c }
    }
}

/// Something with a beginning and an end: a comment, a string or a directive.
#[derive(Clone)]
struct Rule {
    kind: Kind,
    open: Vec<char>,
    /// None: it ends with the line.
    close: Option<Vec<char>>,
    escape: Option<char>,
    lines: bool,
    nested: bool,
    /// Only as the first thing in a line.
    first: bool,
    /// Only after a blank or at the start of the line.
    blank: bool,
    /// Only in this column, counted from 0.
    column: Option<usize>,
    /// What follows it on the line is code again.
    word: bool,
}

/// Another language inside a page: after a tag (`script`) or a mark (`<?php`).
#[derive(Clone)]
struct Inside {
    open: Vec<char>,
    close: Vec<char>,
    name: String,
    tag: bool,
}

#[derive(Clone, Default)]
pub struct Language {
    pub name: String,
    /// `*.pas` as `.pas`, or a whole name; in small letters.
    files: Vec<String>,
    /// Programs named in the `#!` line.
    scripts: Vec<String>,
    words: HashSet<String>,
    any_case: bool,
    /// Further characters of words, of numbers, and in front of numbers.
    letters: Vec<char>,
    digits: Vec<char>,
    prefix: Vec<char>,
    /// Quote and escape of a single character: `'` alone does not start anything.
    quote: Option<(char, char)>,
    asm: Option<(String, String)>,
    /// A word in front of this character is a key.
    keys: Option<char>,
    /// Code stands between these columns; what is around it counts as a comment.
    margins: Option<(usize, usize)>,
    /// Words are only commands if they stand alone, as in MUMPS: `S X=1`.
    commands: bool,
    /// Tags in the code, as in React.
    tags: bool,
    markup: bool,
    /// Characters below 128 that can start a rule or another language.
    opens: Vec<bool>,
    rules: Vec<Rule>,
    inside: Vec<Inside>,
}

impl Language {
    /// `known` are the languages that `like` can refer to.
    pub fn parse(text: &str, known: &[Language]) -> Result<Language, String> {
        let mut l = Language::default();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = |what: &str| format!("line {}: {what}", i + 1);
            let (k, v) = line.split_once('=').ok_or_else(|| bad("= is missing"))?;
            let v: Vec<&str> = v.split_whitespace().collect();
            let chars = || v.iter().flat_map(|s| s.chars());
            let one = v.first().copied().ok_or_else(|| bad("the value is missing"))?;
            match k.trim() {
                "name" => l.name = v.join(" "),
                "like" => {
                    let name = v.join(" ");
                    let o = known.iter().find(|o| o.name == name).ok_or_else(|| bad("this language is not known"))?;
                    l = Language { name: l.name, files: l.files, scripts: vec![], ..o.clone() };
                }
                "files" => l.files.extend(v.iter().map(|s| s.trim_start_matches('*').to_lowercase())),
                "scripts" => l.scripts.extend(v.iter().map(|s| s.to_string())),
                "words" => l.words.extend(v.iter().map(|s| s.to_string())),
                "case" => l.any_case = one == "any",
                "letters" => l.letters.extend(chars()),
                "digits" => l.digits.extend(chars()),
                "numbers" => l.prefix.extend(chars()),
                "character" => l.quote = one.chars().next().map(|q| (q, v.get(1).and_then(|s| s.chars().next()).unwrap_or('\\'))),
                "assembler" => l.asm = Some((one.into(), v.get(1).ok_or_else(|| bad("the end is missing"))?.to_string())),
                "keys" => l.keys = one.chars().next(),
                "margins" => {
                    let n = |i: usize| v.get(i).and_then(|s| s.parse().ok()).ok_or_else(|| bad("two numbers are needed"));
                    l.margins = Some((n(0)?, n(1)?));
                }
                "commands" => l.commands = one == "yes",
                "tags" => l.tags = one == "yes",
                "markup" => l.markup = one == "yes",
                "inside" if v.len() > 1 => {
                    let mark = one.starts_with('<');
                    let close = if mark { v[1].into() } else { format!("</{one}") };
                    let name = v[if mark { 2 } else { 1 }..].join(" ");
                    l.inside.push(Inside { open: one.chars().collect(), close: close.chars().collect(), name, tag: !mark });
                }
                k @ ("comment" | "string" | "directive" | "title") => {
                    let kind = match k {
                        "comment" => Kind::Comment,
                        "string" => Kind::Str,
                        "title" => Kind::Word,
                        _ => Kind::Directive,
                    };
                    let has = |s: &str| v[1..].contains(&s);
                    let column = v[1..].iter().find_map(|s| s.strip_prefix('@')?.parse::<usize>().ok()).map(|n| n.max(1) - 1);
                    let known = ["line", "lines", "nested", "first", "blank", "escape", "word"];
                    let place = |s: &str| s.len() > 1 && s.starts_with('@') && s[1..].bytes().all(|b| b.is_ascii_digit());
                    let mut rest = v[1..].iter().filter(|s| !known.contains(s) && !place(s));
                    let close: Option<Vec<char>> = rest.next().map(|s| s.chars().collect());
                    l.rules.push(Rule {
                        kind,
                        open: one.chars().collect(),
                        lines: has("lines") || (kind == Kind::Comment && close.is_some() && !has("line")),
                        close,
                        escape: has("escape").then_some('\\').or(rest.next().and_then(|s| s.chars().next())),
                        nested: has("nested"),
                        first: has("first"),
                        blank: has("blank"),
                        column,
                        word: has("word"),
                    });
                }
                _ => return Err(bad("unknown setting")),
            }
        }
        if l.name.is_empty() {
            return Err("the name is missing".into());
        }
        if l.any_case {
            l.words = l.words.iter().map(|w| w.to_lowercase()).collect();
        }
        // `{$` is tried before `{`.
        l.rules.sort_by_key(|r| std::cmp::Reverse(r.open.len()));
        l.opens = vec![false; 128];
        for c in l.rules.iter().map(|r| r.open[0]).chain(l.inside.iter().filter(|i| !i.tag).map(|i| i.open[0])) {
            for c in [c.to_ascii_lowercase(), c.to_ascii_uppercase()] {
                l.opens.get_mut(c as usize).into_iter().for_each(|o| *o = true);
            }
        }
        Ok(l)
    }

    fn word(&self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || self.letters.contains(&c)
    }
}

/// The directories of the language files: the one beside the program, and the one of the user.
pub fn dirs() -> Vec<PathBuf> {
    crate::platform::data_dirs("languages")
}

fn load(own: Vec<String>) -> Vec<Language> {
    let mut all: Vec<Language> = vec![];
    for t in BUILT_IN.iter().map(|s| s.to_string()).chain(own) {
        // A mistake in a file of the user only leaves that language out.
        if let Ok(l) = Language::parse(&t, &all) {
            all.push(l);
        }
    }
    all
}

/// The languages of the user come last and win over the built-in ones.
fn languages() -> &'static [Language] {
    static ALL: OnceLock<Vec<Language>> = OnceLock::new();
    ALL.get_or_init(|| {
        // The last one wins, so those of the first directory come last.
        let dirs = dirs();
        let mut files = crate::platform::files_in(&dirs, "lang");
        files.sort_by_key(|f| std::cmp::Reverse(dirs.iter().position(|d| f.parent() == Some(d))));
        load(files.iter().filter_map(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).collect())
    })
}

fn named(all: &[Language], name: &str) -> Option<usize> {
    all.iter().rposition(|l| l.name == name)
}

fn pick(all: &[Language], file: &str, head: &str) -> Option<usize> {
    let file = file.to_lowercase();
    let fits = |f: &String| if f.starts_with('.') { file.ends_with(f.as_str()) } else { file == *f };
    all.iter().rposition(|l| l.files.iter().any(fits)).or_else(|| {
        let first = head.lines().next()?.strip_prefix("#!")?;
        let program = first.split_whitespace().map(|w| w.rsplit('/').next().unwrap_or(w)).find(|w| *w != "env" && !w.starts_with('-'))?;
        let program = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        all.iter().rposition(|l| l.scripts.iter().any(|s| s == program))
    })
}

/// The language of a file, by its name or its first line.
pub fn find(file: &str, head: &str) -> Option<Scan> {
    pick(languages(), file, head).map(|i| Scan::new(languages(), i))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Code,
    /// In a rule, with the depth of nesting.
    In(usize, u32),
    /// In a tag; the number of the language that starts behind it.
    Tag(Option<usize>),
}

/// Where the reading of a file stands; small, so that it can be kept for many places of the file.
#[derive(Clone, Copy)]
pub struct Scan {
    all: &'static [Language],
    lang: usize,
    /// The page around this language, and the number of the `inside` entry.
    outer: Option<(usize, usize)>,
    mode: Mode,
    asm: bool,
}

fn starts(s: &[(char, u64)], w: &[char]) -> bool {
    s.len() >= w.len() && s.iter().zip(w).all(|(a, b)| a.0 == *b || a.0.eq_ignore_ascii_case(b))
}

impl Scan {
    fn new(all: &'static [Language], lang: usize) -> Scan {
        Scan { all, lang, outer: None, mode: Mode::Code, asm: false }
    }

    pub fn name(&self) -> &'static str {
        &self.all[self.lang].name
    }

    fn enter(&mut self, n: usize) {
        let i = &self.all[self.lang].inside[n];
        if let Some(l) = named(self.all, &i.name) {
            self.outer = Some((self.lang, n));
            self.lang = l;
        }
        self.mode = Mode::Code;
    }

    /// The rule that starts at `s[i]`.
    fn rule(&self, s: &[(char, u64)], i: usize, comments: bool) -> Option<usize> {
        let l = &self.all[self.lang];
        l.rules.iter().position(|r| {
            let last = r.open[r.open.len() - 1];
            starts(&s[i..], &r.open)
                && (!comments || r.kind == Kind::Comment)
                && (!r.first || s[..i].iter().all(|c| c.0.is_whitespace()))
                && r.column.is_none_or(|c| c == i)
                && (!r.blank || i == 0 || s[i - 1].0.is_whitespace())
                && !(last.is_alphanumeric() && s.get(i + r.open.len()).is_some_and(|c| l.word(c.0)))
        })
    }

    /// The same between the parts of a line. In a page, strings only belong to tags.
    fn opened(&self, s: &[(char, u64)], i: usize) -> Option<usize> {
        let l = &self.all[self.lang];
        self.rule(s, i, false).filter(|n| !l.markup || (l.rules[*n].kind == Kind::Str) == matches!(self.mode, Mode::Tag(_)))
    }

    /// Reads a line, or a part of it if it has no `end`, and reports the start of each colour.
    pub fn line(&mut self, s: &[(char, u64)], end: bool, out: &mut Vec<(u64, Kind)>) {
        let mut word = String::new();
        let whole = s;
        let mut i = 0;
        let mut s = s;
        if let Some((a, z)) = self.all[self.lang].margins {
            // Free format has code at the left edge.
            if !s.iter().take(a).any(|c| c.0.is_alphabetic()) {
                s = &s[..z.min(s.len())];
                i = a.min(s.len());
                if i > 0 {
                    out.push((s[0].1, Kind::Comment));
                }
            }
        }
        while i < s.len() {
            let from = i;
            let l = &self.all[self.lang];
            let opens = l.opens.get(s[i].0 as usize).copied().unwrap_or(false);
            let leave = self.outer.filter(|o| starts(&s[i..], &self.all[o.0].inside[o.1].close));
            let kind = if let Some((lang, n)) = leave {
                let inside = &self.all[lang].inside[n];
                (self.lang, self.outer, self.mode, self.asm) = (lang, None, Mode::Code, false);
                if inside.tag {
                    continue;
                }
                i += inside.close.len();
                Kind::Directive
            } else if let Mode::In(n, depth) = self.mode {
                let r = &l.rules[n];
                let c = s[i].0;
                if r.escape == Some(c) {
                    // At the end of the line it takes the next one along.
                    i += 2;
                    if i > s.len() && end {
                        out.push((s[from].1, r.kind));
                        return;
                    }
                    i = i.min(s.len());
                } else if r.nested && starts(&s[i..], &r.open) {
                    i += r.open.len();
                    self.mode = Mode::In(n, depth + 1);
                } else if r.close.as_ref().is_some_and(|c| starts(&s[i..], c)) {
                    i += r.close.as_ref().unwrap().len();
                    self.mode = if depth > 1 { Mode::In(n, depth - 1) } else { Mode::Code };
                } else if let Some(c) = self.rule(s, i, true).filter(|_| r.kind == Kind::Directive && r.close.is_none()) {
                    self.mode = Mode::In(c, 1);
                    continue;
                } else {
                    i += 1;
                }
                r.kind
            } else if let Some(n) = l.inside.iter().position(|x| opens && !x.tag && starts(&s[i..], &x.open)) {
                i += l.inside[n].open.len();
                self.enter(n);
                Kind::Directive
            } else if let Some(n) = opens.then(|| self.opened(s, i)).flatten() {
                let r = &l.rules[n];
                i += r.open.len();
                if let (Mode::Tag(_), Some(close)) = (self.mode, &r.close) {
                    // The value of an attribute; the tag goes on behind it.
                    while i < s.len() && !starts(&s[i..], close) {
                        i += 1;
                    }
                    i = (i + close.len()).min(s.len());
                } else if !r.word {
                    self.mode = Mode::In(n, 1);
                }
                r.kind
            } else if l.markup {
                self.markup(s, &mut i, &mut word)
            } else {
                self.code(s, &mut i, &mut word)
            };
            if out.last().is_none_or(|o| o.1 != kind) {
                out.push((s[from].1, kind));
            }
        }
        if s.len() < whole.len() {
            out.push((whole[s.len()].1, Kind::Comment));
        }
        if end {
            if let Mode::In(n, _) = self.mode {
                let r = &self.all[self.lang].rules[n];
                if !r.lines {
                    self.mode = Mode::Code;
                }
            }
        }
    }

    /// `<div` or `</div`, but not `a<b` or `list<T>`.
    fn tag(&self, s: &[(char, u64)], i: usize) -> bool {
        let slash = s.get(i + 1).is_some_and(|c| c.0 == '/');
        let named = s.get(i + 1 + slash as usize).is_some_and(|c| c.0.is_alphabetic());
        named && (slash || !s[..i].last().is_some_and(|c| c.0.is_alphanumeric() || "_)]".contains(c.0)))
    }

    fn code(&mut self, s: &[(char, u64)], i: &mut usize, word: &mut String) -> Kind {
        let l = &self.all[self.lang];
        let c = s[*i].0;
        let next = |k: usize| s.get(k).map_or('\0', |c| c.0);
        let mut kind = Kind::Text;
        if c.is_ascii_digit() || (l.prefix.contains(&c) && next(*i + 1).is_ascii_hexdigit()) {
            let start = *i;
            *i += 1;
            loop {
                let (c, n) = (next(*i), next(*i + 1));
                let hex = next(start + 1).eq_ignore_ascii_case(&'x') || l.prefix.contains(&s[start].0);
                let e = !hex && matches!(next(*i - 1), 'e' | 'E') && matches!(c, '+' | '-') && n.is_ascii_digit();
                if !(c.is_alphanumeric() || c == '_' || e || (c == '.' && n.is_ascii_digit()) || (l.digits.contains(&c) && n.is_alphanumeric())) {
                    break;
                }
                *i += 1;
            }
            // A name can start with digits: 1000-INIT.
            let number = !s.get(*i).is_some_and(|c| l.word(c.0));
            while s.get(*i).is_some_and(|c| l.word(c.0)) {
                *i += 1;
            }
            kind = if number { Kind::Number } else { Kind::Text };
        } else if l.word(c) {
            let start = *i;
            word.clear();
            // `C*` of RPG is a comment from the asterisk on.
            let column = |i: usize| l.rules.iter().any(|r| r.column == Some(i) && starts(&s[i..], &r.open));
            while *i < s.len() && l.word(s[*i].0) && (word.is_empty() || !column(*i)) {
                if l.any_case { word.extend(s[*i].0.to_lowercase()) } else { word.push(s[*i].0) }
                *i += 1;
            }
            if let Some((start, end)) = &l.asm {
                if *(if self.asm { end } else { start }) == *word {
                    self.asm = !self.asm;
                    return Kind::Word;
                }
            }
            let key = l.keys.is_some() && s[*i..].iter().map(|c| c.0).find(|c| *c != ' ') == l.keys;
            let alone = |c: Option<&(char, u64)>| c.is_none_or(|c| matches!(c.0, ' ' | '\t' | ':'));
            let command = !l.commands || c == '$' || (alone(s[..start].last()) && alone(s.get(*i)));
            if key || (command && l.words.contains(word.as_str())) {
                kind = Kind::Word;
            }
        } else if let Some((q, esc)) = l.quote.filter(|q| q.0 == c) {
            let close = if next(*i + 1) == esc { (3..13).find(|k| next(*i + k) == q) } else { (next(*i + 2) == q).then_some(2) };
            *i += close.map_or(1, |k| k + 1);
            if close.is_some() {
                return Kind::Str;
            }
        } else if l.tags && c == '<' && self.tag(s, *i) {
            *i += 1;
            while s.get(*i).is_some_and(|c| c.0.is_alphanumeric() || "/._-".contains(c.0)) {
                *i += 1;
            }
            kind = Kind::Word;
        } else {
            *i += 1;
        }
        if self.asm { Kind::Asm } else { kind }
    }

    fn markup(&mut self, s: &[(char, u64)], i: &mut usize, word: &mut String) -> Kind {
        let l = &self.all[self.lang];
        let c = s[*i].0;
        let name = |c: char| c.is_alphanumeric() || "_-:.".contains(c);
        if let Mode::Tag(then) = self.mode {
            *i += 1;
            if c != '>' {
                return if c == '/' { Kind::Word } else { Kind::Text };
            }
            self.mode = Mode::Code;
            if let Some(n) = then.filter(|_| *i < 2 || s[*i - 2].0 != '/') {
                self.enter(n);
            }
            return Kind::Word;
        }
        if c == '<' && s.get(*i + 1).is_some_and(|c| c.0.is_alphabetic() || c.0 == '/') {
            *i += 1;
            let close = s[*i].0 == '/';
            *i += close as usize;
            word.clear();
            while *i < s.len() && name(s[*i].0) {
                word.extend(s[*i].0.to_lowercase());
                *i += 1;
            }
            let n = l.inside.iter().position(|x| x.tag && !close && x.open.iter().copied().eq(word.chars()));
            self.mode = Mode::Tag(n);
            return Kind::Word;
        }
        *i += 1;
        if c == '&' {
            let len = s[*i..].iter().take(10).position(|c| c.0 == ';');
            if let Some(n) = len.filter(|n| s[*i..*i + n].iter().all(|c| c.0.is_alphanumeric() || c.0 == '#')) {
                *i += n + 1;
                return Kind::Number;
            }
        }
        Kind::Str
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours of a text, a letter for each character: . text, W word, C comment, S string, N number,
    /// D directive, A assembler.
    fn paint(file: &str, text: &str) -> Vec<String> {
        let mut scan = find(file, text).unwrap();
        let mut all = vec![];
        for l in text.lines() {
            let s: Vec<(char, u64)> = l.chars().enumerate().map(|(i, c)| (c, i as u64)).collect();
            let mut out = vec![];
            scan.line(&s, true, &mut out);
            assert!(out.windows(2).all(|w| w[0].0 < w[1].0), "{l}: {out:?}");
            let kind = |i: u64| out.iter().rev().find(|o| o.0 <= i).unwrap().1;
            let letter = |k: Kind| ".WCSNDA".as_bytes()[k as usize] as char;
            all.push(s.iter().map(|(c, i)| if *c == ' ' { ' ' } else { letter(kind(*i)) }).collect());
        }
        all
    }

    /// Lines of source, each followed by its colours.
    fn check(file: &str, text: &str) {
        let (code, want): (Vec<_>, Vec<_>) = text.lines().enumerate().partition(|l| l.0 % 2 == 0);
        let code: Vec<&str> = code.into_iter().map(|l| l.1).collect();
        let got = paint(file, &code.join("\n"));
        let mut bad = String::new();
        for ((c, g), w) in code.iter().zip(&got).zip(want) {
            if g != w.1 {
                bad += &format!("{c}\n{g}\n{} (wanted)\n", w.1);
            }
        }
        assert!(bad.is_empty(), "{file}\n{bad}");
    }

    #[test]
    fn built_in_languages() {
        let mut known: Vec<Language> = vec![];
        for t in BUILT_IN {
            let l = Language::parse(t, &known).unwrap_or_else(|e| panic!("{e}\n{t}"));
            assert!(named(&known, &l.name).is_none() && !l.files.is_empty(), "{}", l.name);
            for f in &l.files {
                assert!(!known.iter().any(|k| k.files.contains(f)), "{f} twice");
            }
            known.push(l);
        }
        for i in known.iter().flat_map(|l| &l.inside) {
            assert!(named(&known, &i.name).is_some(), "{}", i.name);
        }
        let name = |f: &str, h: &str| find(f, h).map(|s| s.name());
        assert_eq!(name("HELLO.PAS", ""), Some("Pascal"));
        assert_eq!(name("Makefile", ""), Some("Makefile"));
        assert_eq!(name("run", "#!/usr/bin/env python3\n"), Some("Python"));
        assert_eq!(name("run", "#!/bin/sh -e\n"), Some("Shell"));
        assert_eq!(name("letter.txt", "dear"), None);
    }

    #[test]
    fn own_languages() {
        let all = load(vec!["name = My Pascal\nlike = Pascal\nfiles = *.pas\nwords = turtle".into(), "name = Bad\nnonsense = 1".into()]);
        assert_eq!(pick(&all, "a.pas", ""), Some(all.len() - 1));
        let l = all.last().unwrap();
        assert!(l.name == "My Pascal" && l.words.contains("turtle") && l.words.contains("begin"));
        let e = |t| Language::parse(t, &[]).err().unwrap();
        assert_eq!(e("name = X\nlike = Y"), "line 2: this language is not known");
        assert_eq!(e("files = *.x"), "the name is missing");
        assert_eq!(e("name = X\ncomment ="), "line 2: the value is missing");
    }

    #[test]
    fn borland() {
        check(
            "hello.pas",
            r#"{$M 1024,0,0} Program Hi;
DDD DDDDDDDDD WWWWWWW ...
{ two
C CCC
  lines } Uses Crt;
  CCCCC C WWWW ....
X := $FF + 1.5e-3; (* a *)
. .. NNN . NNNNNN. CC C CC
For I := 1..10 Do Write('it''s'#13);
WWW . .. N..NN WW ......SSSSSSSNNN..
asm mov ax, 13h { x } end;
WWW AAA AAA AAA C C C WWW.
"#,
        );
        check(
            "a.c",
            r#"#include <stdio.h> /* x
DDDDDDDD DDDDDDDDD CC C
*/ define
CC ......
#define A \
DDDDDDD D D
  12 // no
  DD CC CC
void far f(char *s) { s = "a\"b"; }
WWWW WWW ..WWWW ... . . . SSSSSS. .
c = '\''; x = 0x1F; ab = 'open
. . SSSS. . . NNNN. .. . SSSSS
return 1;
WWWWWW N.
"#,
        );
    }

    #[test]
    fn columns() {
        check(
            "bank.cbl",
            "000100* A COMMENT 'X
CCCCCCC C CCCCCCC CC
000200 01  WS-COUNT PIC 9(5) VALUE 'A B'.
CCCCCC NN  ........ WWW N.N. WWWWW SS SS.
       1000-MAIN. MOVE A TO B.                                          NOTE
       .......... WWWW . WW ..                                          CCCC
PERFORM X. *> free
WWWWWWW .. CC CCCC
",
        );
        check(
            "a.jcl",
            "//*  NOTE
CCC  CCCC
//S1 EXEC PGM=IEFBR14
DD.. WWWW WWW........
//A DD DSN='X'
DD. WW WWW.SSS
",
        );
        check(
            "a.rpg",
            "     C* NOTE
     .C CCCC
     C     MOVE X
     .     WWWW .
",
        );
        check(
            "a.tal",
            "?SOURCE A
DDDDDDD D
INT ! one ! X := %17; ! rest
WWW C CCC C . .. NNN. C CCCC
PROC X;
WWWW ..
",
        );
        check(
            "a.nsp",
            "* NOTE
C CCCC
MOVE #A TO #B /* X
WWWW .. WW .. CC C
",
        );
        check(
            "a.mumps",
            "A ; note
. C CCCC
 S X=$O(^Y(1)) Q
 W ..WW....N.. W
",
        );
    }

    #[test]
    fn today() {
        check(
            "a.rs",
            r##"fn a<'a>(x: &'a str) -> char { '\n' }
WW ........ ... WWW. .. WWWW . SSSS .
/* a /* b */ c */ let s = r#"a"b"#;
CC C CC C CC C CC WWW . . SSSSSSSS.
let c = '"'; // x
WWW . . SSS. CC C
"##,
        );
        check(
            "a.jsx",
            r#"return a<b ? <div id="x">{n}</div> : `t
WWWWWW ... . WWWW ...SSS....WWWWW. . SS
  ${x}` + 1;
  SSSSS . N.
"#,
        );
        check(
            "a.html",
            r#"<!-- a
CCCC C
--><p class="a>b">T &amp; x</p>
CCCWW ......SSSSSWS NNNNN SWWWW
<script>var a = '<b>';</script><i>
WWWWWWWWWWW . . SSSSS.WWWWWWWWWWWW
<?php echo 1; ?>x
DDDDD WWWW N. DDS
"#,
        );
        check(
            "a.yml",
            "key-a: b#c # d
WWWWW. ... C C
",
        );
        check(
            "a.css",
            "a { font-size: 10px; } /* x
. . WWWWWWWWW. NNNN. . CC C
*/ b
CC .
",
        );
        check(
            "a.py",
            "x = '''a
. . SSSS
b''' # c
SSSS C C
",
        );
        check(
            "a.sh",
            "echo ${#x} # c
WWWW ..... C C
",
        );
    }

    /// Whatever stands in a file, every language gets through it.
    #[test]
    fn any_text() {
        let pieces: Vec<&str> = "< </script> ' \" /* */ \\ { } (* ` r#\" asm end <script> <?php ?> é 1. $ # > a % & ; ! // rem _".split(' ').chain([" "]).collect();
        let mut seed = 7u64;
        for n in 0..languages().len() {
            let mut scan = Scan::new(languages(), n);
            for round in 0..400 {
                let mut s = String::new();
                for _ in 0..round % 40 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    s += pieces[(seed >> 33) as usize % pieces.len()];
                }
                let s: Vec<(char, u64)> = s.chars().enumerate().map(|(i, c)| (c, i as u64)).collect();
                let mut out = vec![];
                scan.line(&s, round % 7 > 0, &mut out);
                assert!(out.windows(2).all(|w| w[0].0 < w[1].0), "{}: {s:?} {out:?}", scan.name());
            }
        }
    }

    /// The colours differ from the background with every theme.
    #[test]
    fn readable() {
        let kinds = [Kind::Text, Kind::Word, Kind::Comment, Kind::Str, Kind::Number, Kind::Directive, Kind::Asm];
        for (name, p) in &crate::theme::THEMES {
            for k in kinds {
                let (c, b) = (p[k.color(p) as usize], p[1]);
                let far = (c.0 as i32 - b.0 as i32).abs() * 3 + (c.1 as i32 - b.1 as i32).abs() * 6 + (c.2 as i32 - b.2 as i32).abs();
                assert!(far >= 500, "{name}: {k:?}");
            }
        }
    }
}
