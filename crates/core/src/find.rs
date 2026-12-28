//! Search for names and texts. One thread walks the directories, all processors read the files.
use crate::brake::Brake;
use crate::ops;
use crate::panel::wild;
use crate::pool::{cores, Pool};
use crate::text::Enc;
use regex::bytes::{Regex, RegexBuilder};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

const BLOCK: usize = 256 * 1024;
/// A line longer than this is searched in pieces.
const LINE: usize = 1 << 20;
/// Pieces of a long line overlap by this much.
const KEEP: usize = 4096;

#[derive(Clone, Default)]
pub struct Query {
    /// Masks with `;` between them.
    pub mask: String,
    pub text: String,
    pub case: bool,
    pub words: bool,
    pub regex: bool,
    /// Archives are searched, too.
    pub inside: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    /// Name in the archive `path`.
    pub inside: Option<String>,
    /// The first line with the text, and its number.
    pub line: Option<(u64, String)>,
}

impl Hit {
    /// One line of the result list.
    pub fn text(&self, root: &Path) -> String {
        let p = self.path.strip_prefix(root).unwrap_or(&self.path).to_string_lossy();
        let p = match &self.inside {
            Some(i) => format!("{p}/{i}"),
            None => p.into_owned(),
        };
        match &self.line {
            Some((n, s)) => format!("{p}:{n}: {s}"),
            None => p,
        }
    }
}

pub struct Find {
    pub hits: Receiver<Hit>,
    pub now: Arc<Mutex<String>>,
    /// Files and archives that could not be read.
    pub unread: Arc<AtomicU64>,
    stop: Arc<Brake>,
    thread: std::thread::JoinHandle<()>,
}

impl Drop for Find {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

impl Query {
    /// The text in UTF-8, or in the old Hungarian code page.
    fn finder(&self) -> Result<Option<Regex>, String> {
        if self.text.is_empty() {
            return Ok(None);
        }
        let edge = |s: String, b: &str| if self.words { format!("{b}(?:{s}){b}") } else { s };
        let s = if self.regex {
            edge(self.text.clone(), r"\b")
        } else {
            let mut s = edge(regex::escape(&self.text), r"\b");
            if !self.text.is_ascii() {
                let letter = |c: char| -> Option<String> {
                    let forms = [c.to_string(), c.to_lowercase().to_string(), c.to_uppercase().to_string()];
                    let forms = if self.case { &forms[..1] } else { &forms[..] };
                    let v: Option<Vec<u8>> = forms.iter().map(|f| Enc::Cp1250.encode(f).filter(|b| b.len() == 1).map(|b| b[0])).collect();
                    Some(format!("[{}]", v?.iter().map(|b| format!("\\x{b:02X}")).collect::<String>()))
                };
                if let Some(old) = self.text.chars().map(letter).collect::<Option<String>>() {
                    s = format!("{s}|(?-u:{old})");
                }
            }
            s
        };
        let r = RegexBuilder::new(&s).case_insensitive(!self.case).multi_line(true).build();
        r.map(Some).map_err(|e| e.to_string().lines().last().unwrap_or("The regular expression is wrong").to_string())
    }
}

/// The first line that fits, with its number.
fn first(f: &mut dyn Read, r: &Regex, stop: &Brake) -> std::io::Result<Option<(u64, String)>> {
    let mut b: Vec<u8> = Vec::with_capacity(2 * BLOCK);
    let mut line = 1;
    f.take(2).read_to_end(&mut b)?;
    // Files of Windows in UTF-16 are turned into UTF-8 first.
    let wide = match b[..] {
        [0xFF, 0xFE] => Some(Enc::Utf16Le),
        [0xFE, 0xFF] => Some(Enc::Utf16Be),
        _ => None,
    };
    let mut raw = vec![];
    if wide.is_some() {
        b.clear();
    }
    loop {
        if stop.stopped() {
            return Err(std::io::Error::other("Stopped"));
        }
        let into = if wide.is_some() { &mut raw } else { &mut b };
        let end = f.take(BLOCK as u64).read_to_end(into)? == 0;
        if let Some(e) = wide {
            let mut s = String::new();
            let mut i = 0;
            while i + 4 <= raw.len() || end && i < raw.len() {
                let (c, n) = e.decode(&raw[i..]);
                s.push(c);
                i += n;
            }
            raw.drain(..i);
            b.extend(s.as_bytes());
        }
        // Only whole lines are searched, or else `$` would fit anywhere.
        let last = memchr::memrchr(b'\n', &b).map(|i| i + 1);
        let whole = match last {
            _ if end => b.len(),
            None if b.len() >= LINE => b.len(),
            None => continue,
            Some(i) if b.len() - i >= LINE => b.len(),
            Some(i) => i,
        };
        if let Some(m) = r.find(&b[..whole]) {
            let from = memchr::memrchr(b'\n', &b[..m.start()]).map_or(0, |i| i + 1);
            let to = memchr::memchr(b'\n', &b[m.start()..whole]).map_or(whole, |i| m.start() + i);
            line += memchr::memchr_iter(b'\n', &b[..m.start()]).count() as u64;
            // Of a long line the part around the text.
            let from = from.max(m.start().saturating_sub(60));
            let part = &b[from..to.min(from + 300)];
            let s = std::str::from_utf8(part).map(String::from).unwrap_or_else(|e| {
                let cut = e.valid_up_to() + 4 >= part.len() && part.len() >= 300;
                if cut { String::from_utf8_lossy(&part[..e.valid_up_to()]).into() } else { part.iter().map(|c| Enc::Cp1250.decode(&[*c]).0).collect() }
            });
            return Ok(Some((line, s.trim().to_string())));
        }
        if end {
            return Ok(None);
        }
        let keep = if Some(whole) == last { whole } else { whole - KEEP };
        line += memchr::memchr_iter(b'\n', &b[..keep]).count() as u64;
        b.drain(..keep);
    }
}

struct Task {
    path: PathBuf,
    /// The name fits, so the content is searched.
    own: bool,
    archive: bool,
}

struct Finder {
    masks: Vec<String>,
    text: Option<Regex>,
    stop: Arc<Brake>,
    unread: Arc<AtomicU64>,
}

impl Finder {
    fn name(&self, n: &str) -> bool {
        self.masks.iter().any(|m| wild(m, n))
    }

    fn miss(&self) {
        self.unread.fetch_add(1, Ordering::Relaxed);
    }

    fn look(&self, t: Task) -> Vec<Hit> {
        let mut v = vec![];
        if t.own {
            match &self.text {
                None => v.push(Hit { path: t.path.clone(), inside: None, line: None }),
                Some(r) => match std::fs::File::open(&t.path).and_then(|mut f| first(&mut f, r, &self.stop)) {
                    Ok(Some(l)) => v.push(Hit { path: t.path.clone(), inside: None, line: Some(l) }),
                    Ok(None) => {}
                    Err(_) => self.miss(),
                },
            }
        }
        if t.archive && self.archive(&t.path, &mut v).is_err() {
            self.miss();
        }
        v
    }

    fn archive(&self, path: &Path, v: &mut Vec<Hit>) -> Result<(), ()> {
        let mut hit = |n: &str, line| v.push(Hit { path: path.into(), inside: Some(n.into()), line });
        let last = |n: &str| self.name(n.rsplit('/').next().unwrap_or(n));
        let Some(r) = &self.text else {
            let l = ops::list(path, &self.stop).map_err(drop)?;
            l.items.iter().filter(|i| last(&i.name)).for_each(|i| hit(&i.name, None));
            return Ok(());
        };
        let mut bad = false;
        let done = ops::each_file(path, &self.stop, &mut |n: &str| last(n), &mut |n: &str, f: &mut dyn Read| {
            match first(f, r, &self.stop) {
                Ok(Some(l)) => hit(n, Some(l)),
                Ok(None) => {}
                Err(_) => bad = true,
            }
            !self.stop.stopped()
        });
        if done.is_err() || bad { Err(()) } else { Ok(()) }
    }
}

impl Find {
    pub fn start(dir: PathBuf, q: Query) -> Result<Find, String> {
        let (tx, hits) = channel();
        let now = Arc::new(Mutex::new(String::new()));
        let (stop, unread) = (Arc::new(Brake::default()), Arc::new(AtomicU64::new(0)));
        let masks: Vec<&str> = q.mask.split(';').map(str::trim).filter(|m| !m.is_empty()).collect();
        // Without wildcards a mask is a part of the name.
        let mut masks: Vec<String> = masks.iter().map(|m| if m.contains(['*', '?']) { m.to_string() } else { format!("*{m}*") }).collect();
        if masks.is_empty() {
            masks.push("*".into());
        }
        let finder = Arc::new(Finder { masks, text: q.finder()?, stop: stop.clone(), unread: unread.clone() });
        let (n2, s2) = (now.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let f = finder.clone();
            let work = move |t: Task| {
                // A damaged archive must not end the search.
                catch_unwind(AssertUnwindSafe(|| f.look(t))).unwrap_or_else(|_| {
                    f.miss();
                    vec![]
                })
            };
            let mut pool = Pool::new(cores(), work);
            let send = |v: Vec<Hit>| v.into_iter().all(|h| tx.send(h).is_ok());
            let mut stack = vec![dir];
            while let Some(d) = stack.pop() {
                *n2.lock().unwrap() = d.to_string_lossy().into_owned();
                let Ok(list) = std::fs::read_dir(&d) else {
                    finder.miss();
                    continue;
                };
                let mut list: Vec<_> = list.flatten().collect();
                list.sort_by_key(|e| e.file_name());
                let mut dirs = vec![];
                for e in list {
                    if s2.stopped() {
                        return;
                    }
                    let (Ok(t), name) = (e.file_type(), e.file_name()) else { continue };
                    let name = name.to_string_lossy();
                    let own = finder.name(&name) && (finder.text.is_none() || t.is_file());
                    let archive = q.inside && t.is_file() && ops::Format::opens(&name);
                    if own || archive {
                        while !pool.hungry() {
                            if !pool.pop().is_none_or(send) {
                                return;
                            }
                        }
                        pool.push(Task { path: e.path(), own, archive });
                    }
                    while let Some(v) = pool.ready() {
                        if !send(v) {
                            return;
                        }
                    }
                    if t.is_dir() && !(cfg!(target_os = "linux") && ["/proc", "/sys", "/dev"].iter().any(|p| e.path() == Path::new(p))) {
                        dirs.push(e.path());
                    }
                }
                stack.extend(dirs.into_iter().rev());
            }
            while let Some(v) = pool.pop() {
                if !send(v) {
                    return;
                }
            }
        });
        Ok(Find { hits, now, unread, stop, thread })
    }
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn finds_names_and_text() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        std::fs::create_dir(p("sub")).unwrap();
        std::fs::write(p("sub/a.txt"), [vec![b' '; (1 << 18) - 2], b"HeLLo".to_vec()].concat()).unwrap();
        std::fs::write(p("b.txt"), b"x\n\xf5R\n").unwrap();
        std::fs::write(p("c.txt"), [vec![b'a'; LINE + BLOCK - 3], b"needle\nlast line".to_vec()].concat()).unwrap();
        std::fs::write(p("w.ini"), [vec![0xFF, 0xFE], "egy\r\nszép".encode_utf16().flat_map(u16::to_le_bytes).collect()].concat()).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(p("z.zip")).unwrap());
        for (n, s) in [("in/deep.rs", "fn main() {\n    kulcs();\n}"), ("other.md", "kulcs")] {
            z.start_file(n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(s.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let mut t = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(p("t.tgz")).unwrap(), flate2::Compression::fast()));
        t.append_path_with_name(p("b.txt"), "t/b.txt").unwrap();
        t.into_inner().unwrap().finish().unwrap();
        let run = |q: Query| {
            let f = Find::start(d.path().into(), q).unwrap();
            let v: Vec<String> = f
                .hits
                .iter()
                .map(|h| {
                    let n = h.path.file_name().unwrap().to_string_lossy().into_owned();
                    let n = h.inside.map_or(n.clone(), |i| format!("{n}/{i}"));
                    h.line.map_or(n.clone(), |l| format!("{n}:{}:{}", l.0, crate::cell::cut(&l.1, 20)))
                })
                .collect();
            assert_eq!(f.unread.load(Ordering::Relaxed), 0);
            v
        };
        let q = |m: &str, t: &str| Query { mask: m.into(), text: t.into(), ..Query::default() };
        assert_eq!(run(q("*.txt", "")), ["b.txt", "c.txt", "a.txt"]);
        assert_eq!(run(q("*.md;*.INI", "")), ["w.ini"]);
        assert_eq!(run(q("*", "hello")), ["a.txt:1:HeLLo"]);
        assert_eq!(run(q("", "őr")), ["b.txt:2:őR"]);
        assert_eq!(run(q("", "SZÉP")), ["w.ini:2:szép"]);
        assert_eq!(run(q("SUB", "")), ["sub"]);
        assert_eq!(run(q("c", "needle")).len(), 1);
        assert_eq!(run(q("c", "last")), ["c.txt:2:last line"]);
        assert!(run(Query { case: true, ..q("", "hello") }).is_empty());
        assert!(run(Query { words: true, ..q("", "need") }).is_empty());
        assert_eq!(run(Query { regex: true, ..q("", "^last l.ne$") }), ["c.txt:2:last line"]);
        assert_eq!(run(Query { inside: true, ..q("", "kulcs") }), ["z.zip/in/deep.rs:2:kulcs();", "z.zip/other.md:1:kulcs"]);
        assert_eq!(run(Query { inside: true, ..q("b.txt", "őr") }), ["b.txt:2:őR", "t.tgz/t/b.txt:2:őR"]);
        assert_eq!(run(Query { inside: true, ..q("*.rs", "") }), ["z.zip/in/deep.rs"]);
        assert!(Find::start(d.path().into(), Query { regex: true, ..q("", "(") }).is_err());
    }
}
