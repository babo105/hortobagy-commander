//! One file panel: directory contents, cursor, selection and drawing.
use crate::cell::*;
use crate::ops::Listing;
use crate::platform;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct Entry {
    pub os: OsString,
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub hidden: bool,
    pub exec: bool,
    pub size: u64,
    pub time: Option<SystemTime>,
    /// Rights of a file on a server.
    pub mode: Option<u32>,
    pub sel: bool,
}

impl Entry {
    pub fn up(&self) -> bool {
        self.name == ".."
    }
    /// Base name and extension as shown and sorted. Names like `.bashrc` have no extension.
    pub fn split(&self) -> (&str, &str) {
        if self.dir {
            return (&self.name, "");
        }
        match self.name.rfind('.') {
            Some(i) if i > 0 => (&self.name[..i], &self.name[i + 1..]),
            _ => (&self.name, ""),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Brief,
    Full,
    Info,
    Tree,
    Quick,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    Ext,
    Time,
    Size,
    None,
}

pub fn read_dir(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut v = Vec::new();
    if dir.parent().is_some() {
        v.push(Entry {
            os: "..".into(),
            name: "..".into(),
            dir: true,
            link: false,
            hidden: false,
            exec: false,
            size: 0,
            time: std::fs::metadata(dir).and_then(|m| m.modified()).ok(),
            mode: None,
            sel: false,
        });
    }
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if let Ok(lm) = e.metadata() {
            v.push(entry(&e.path(), e.file_name(), lm));
        }
    }
    Ok(v)
}

/// `os` is the name in the panel's directory, or a path below it.
fn entry(p: &Path, os: OsString, lm: std::fs::Metadata) -> Entry {
    let name = p.file_name().unwrap_or(&os).to_string_lossy().into_owned();
    let link = lm.file_type().is_symlink();
    let m = if link { std::fs::metadata(p).unwrap_or_else(|_| lm.clone()) } else { lm.clone() };
    Entry {
        dir: m.is_dir(),
        link,
        hidden: platform::is_hidden(&lm, &name),
        exec: !m.is_dir() && platform::is_exec(p, &m),
        size: if m.is_dir() { 0 } else { m.len() },
        time: m.modified().ok(),
        mode: None,
        sel: false,
        name,
        os,
    }
}

impl FoundView {
    fn entries(&self, dir: &Path) -> Vec<Entry> {
        let up = Entry { os: "..".into(), name: "..".into(), dir: true, link: false, hidden: false, exec: false, size: 0, time: None, mode: None, sel: false };
        // Files deleted since then are left out.
        let one = |r: &PathBuf| {
            let p = dir.join(r);
            let m = std::fs::symlink_metadata(&p).ok()?;
            Some(Entry { hidden: false, ..entry(&p, r.clone().into(), m) })
        };
        std::iter::once(up).chain(self.paths.iter().filter_map(one)).collect()
    }
}

/// Matches DOS wildcards without regard to case. `*.*` matches every name, as in DOS.
pub fn wild(mask: &str, name: &str) -> bool {
    fn go(m: &[char], n: &[char]) -> bool {
        // Greedy matching with one backtracking point: linear in practice, never exponential.
        let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
        while j < n.len() {
            if i < m.len() && m[i] == '*' {
                star = Some(i);
                mark = j;
                i += 1;
            } else if i < m.len() && (m[i] == '?' || m[i] == n[j]) {
                i += 1;
                j += 1;
            } else if let Some(s) = star {
                i = s + 1;
                mark += 1;
                j = mark;
            } else {
                return false;
            }
        }
        m[i..].iter().all(|c| *c == '*')
    }
    let n: Vec<char> = name.to_lowercase().chars().collect();
    mask.split([';', ',']).map(str::trim).filter(|m| !m.is_empty()).any(|m| {
        let m = m.to_lowercase();
        if m == "*.*" {
            return true;
        }
        if let Some(base) = m.strip_suffix(".") {
            // `*.` selects names without an extension.
            return !name.contains('.') && go(&base.chars().collect::<Vec<_>>(), &n);
        }
        go(&m.chars().collect::<Vec<_>>(), &n)
    })
}

#[derive(Clone, Copy)]
pub struct Look {
    pub hidden: bool,
    pub align_ext: bool,
}

/// An archive shown as if it were a directory.
pub struct ArcView {
    pub path: PathBuf,
    /// Directory in the archive, with `/` between the parts; empty at its top.
    pub inner: String,
    list: Listing,
    stamp: Option<Stamp>,
}

/// A directory on a server.
pub struct RemoteView {
    pub dir: PathBuf,
    list: Vec<Entry>,
}

/// Files from many directories in one list: what a search has found.
pub struct FoundView {
    pub title: String,
    /// Paths relative to the directory of the panel.
    pub paths: Vec<PathBuf>,
}

pub type Stamp = (u64, Option<SystemTime>);

/// Tells whether a file has changed.
pub fn stamp(p: &Path) -> Option<Stamp> {
    std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()))
}

impl ArcView {
    /// Name of an entry of the shown directory in the whole archive.
    pub fn key(&self, name: &str) -> String {
        if self.inner.is_empty() { name.into() } else { format!("{}/{name}", self.inner) }
    }

    pub fn has_file(&self, key: &str) -> bool {
        self.list.items.iter().any(|i| !i.dir && i.name == key)
    }

    pub fn changed(&self) -> bool {
        stamp(&self.path) != self.stamp
    }

    fn has_dir(&self, dir: &str) -> bool {
        dir.is_empty()
            || self.list.items.iter().any(|i| match i.name.strip_prefix(dir) {
                Some("") => i.dir,
                Some(rest) => rest.starts_with('/'),
                None => false,
            })
    }

    fn entries(&self) -> Vec<Entry> {
        let new = |name: &str, dir, link, size, time| Entry {
            os: name.into(),
            name: name.into(),
            dir,
            link,
            hidden: !cfg!(windows) && name.starts_with('.') && name != "..",
            exec: false,
            size,
            time,
            mode: None,
            sel: false,
        };
        let mut v = vec![new("..", true, false, 0, self.stamp.and_then(|s| s.1))];
        let mut at: HashMap<&str, usize> = HashMap::new();
        let prefix = self.key("");
        for i in &self.list.items {
            let Some(rest) = i.name.strip_prefix(&prefix) else { continue };
            // Many archives do not list their directories, only the files in them.
            let (name, e) = match rest.split_once('/') {
                Some((d, _)) => (d, new(d, true, false, 0, None)),
                None => (rest, new(rest, i.dir, i.link, i.size, i.time)),
            };
            match at.get(name) {
                // A repeated name replaces the earlier one, as unpacking does.
                Some(&k) if rest == name && (i.dir || !v[k].dir) => v[k] = e,
                Some(&k) if rest != name && !v[k].dir => v[k] = e,
                Some(_) => {}
                None => {
                    at.insert(name, v.len());
                    v.push(e);
                }
            }
        }
        v
    }
}

pub struct Panel {
    /// The real directory. With an archive open, the one that holds the archive.
    pub dir: PathBuf,
    pub arc: Option<ArcView>,
    /// With a server open, `dir` is the last local directory.
    pub remote: Option<RemoteView>,
    /// The entries have paths instead of names.
    pub found: Option<FoundView>,
    pub all: Vec<Entry>,
    pub cur: usize,
    pub top: usize,
    pub mode: Mode,
    /// Mode to return to from Info, Tree and Quick view.
    pub list_mode: Mode,
    pub sort: Sort,
    pub visible: bool,
    pub filter: String,
    pub error: Option<String>,
    rows: usize,
    cols: usize,
    area: Rect,
}

fn time_parts(t: Option<SystemTime>) -> (String, String) {
    match t {
        Some(t) => {
            let d: chrono::DateTime<chrono::Local> = t.into();
            (d.format("%y-%m-%d").to_string(), d.format("%H:%M").to_string())
        }
        None => (String::new(), String::new()),
    }
}

/// Size in at most nine digits, then in K, M, G.
pub fn short_size(n: u64) -> String {
    let mut n = n;
    for unit in ["", "K", "M", "G", "T"] {
        let s = format!("{n}{unit}");
        if s.len() <= 9 {
            return s;
        }
        n /= 1024;
    }
    n.to_string()
}

fn size_text(e: &Entry) -> String {
    if e.up() {
        "►UP--DIR◄".into()
    } else if e.dir {
        if e.link { "►SYMLINK◄".into() } else { "►SUB-DIR◄".into() }
    } else {
        short_size(e.size)
    }
}

/// File name as NC shows it: the extension is lined up at the right edge of the column.
fn name_text(e: &Entry, w: i32, align: bool) -> String {
    let (base, ext) = e.split();
    let (bw, ew) = (width(base), width(ext));
    let mark = if e.hidden && !e.name.starts_with('.') { "░" } else { " " };
    let field = ew.max(3);
    if align && ew > 0 && ew <= 4 && bw + 1 + field <= w {
        let gap = " ".repeat((w - field - 1 - bw) as usize);
        return format!("{base}{gap}{mark}{ext}");
    }
    let full = width(&e.name);
    if full > w {
        // Keep a short extension visible when the name is cut.
        if ew > 0 && ew <= 4 && w > ew + 5 {
            return format!("{}{}", cut(base, w - ew - 1), &e.name[base.len()..]);
        }
        return cut(&e.name, w);
    }
    if mark == "░" && full < w {
        return format!("{}{}░", e.name, " ".repeat((w - 1 - full) as usize));
    }
    e.name.clone()
}

impl Panel {
    pub fn new(dir: PathBuf, mode: Mode, sort: Sort) -> Panel {
        Panel {
            dir,
            arc: None,
            remote: None,
            found: None,
            all: vec![],
            cur: 0,
            top: 0,
            mode,
            list_mode: if mode == Mode::Full { Mode::Full } else { Mode::Brief },
            sort,
            visible: true,
            filter: String::new(),
            error: None,
            rows: 18,
            cols: 3,
            area: Rect::default(),
        }
    }

    pub fn is_list(&self) -> bool {
        matches!(self.mode, Mode::Brief | Mode::Full)
    }

    pub fn current(&self) -> Option<&Entry> {
        self.all.get(self.cur)
    }

    /// What the title shows: the directory, or the place in the archive.
    pub fn location(&self) -> PathBuf {
        match &self.arc {
            Some(a) => a.inner.split('/').filter(|s| !s.is_empty()).fold(a.path.clone(), |p, s| p.join(s)),
            None => self.base(),
        }
    }

    /// The directory of the files: on a server or here, around the open archive.
    pub fn base(&self) -> PathBuf {
        self.remote.as_ref().map_or_else(|| self.dir.clone(), |r| r.dir.clone())
    }

    /// Shows a directory of a server.
    pub fn open_remote(&mut self, dir: PathBuf, list: Vec<Entry>, look: Look) {
        let from = self.location();
        self.arc = None;
        self.found = None;
        self.remote = Some(RemoteView { dir, list });
        self.arrive(&from, look);
    }

    /// Shows the same directory after changes.
    pub fn renew_remote(&mut self, dir: PathBuf, list: Vec<Entry>, look: Look) {
        self.remote = Some(RemoteView { dir, list });
        self.reload(look);
    }

    /// Shows the contents of an archive in the current directory.
    pub fn open_archive(&mut self, path: PathBuf, list: Listing, stamp: Option<Stamp>, look: Look) {
        self.found = None;
        self.arc = Some(ArcView { path, inner: String::new(), list, stamp });
        self.all.clear();
        self.cur = 0;
        self.top = 0;
        self.reload(look);
    }

    /// Shows files from anywhere below `dir`.
    pub fn show_found(&mut self, dir: PathBuf, found: FoundView, look: Look) {
        (self.arc, self.remote) = (None, None);
        self.dir = dir;
        self.found = Some(found);
        self.all.clear();
        self.cur = 0;
        self.top = 0;
        self.reload(look);
    }

    /// Shows the new contents of the open archive; stays in the same directory if it still exists.
    pub fn renew_archive(&mut self, list: Listing, stamp: Option<Stamp>, look: Look) {
        let Some(a) = &mut self.arc else { return };
        (a.list, a.stamp) = (list, stamp);
        while !a.has_dir(&a.inner) {
            a.inner.truncate(a.inner.rfind('/').unwrap_or(0));
        }
        self.reload(look);
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.current().filter(|e| !e.up()).map(|e| crate::vfs::join(&self.base(), &e.os))
    }

    /// Selected entries, or the one under the cursor.
    pub fn targets(&self) -> Vec<&Entry> {
        let v: Vec<&Entry> = self.all.iter().filter(|e| e.sel).collect();
        if v.is_empty() {
            self.current().filter(|e| !e.up()).into_iter().collect()
        } else {
            v
        }
    }

    /// Reads the directory again; keeps the cursor and the selection by name.
    pub fn reload(&mut self, look: Look) {
        // A directory deleted by someone else: go up to the first one that still exists.
        while !self.dir.is_dir() && self.dir.pop() {}
        let mut cur = self.current().map(|e| e.os.clone());
        // An archive that was changed or deleted is left: its list is no longer true.
        if let Some(a) = self.arc.take_if(|a| a.changed()) {
            cur = a.path.file_name().map(OsString::from);
            self.all.clear();
        }
        let sel: std::collections::HashSet<OsString> =
            self.all.iter().filter(|e| e.sel).map(|e| e.os.clone()).collect();
        let list = match (&self.arc, &self.remote) {
            (Some(a), _) => Ok(a.entries()),
            (None, Some(r)) => Ok(r.list.clone()),
            (None, None) => match &self.found {
                Some(f) => Ok(f.entries(&self.dir)),
                None => read_dir(&self.dir),
            },
        };
        match list {
            Ok(v) => {
                self.error = None;
                self.all = v;
            }
            Err(e) => {
                self.error = Some(e.to_string());
                self.all.retain(|e| e.up());
            }
        }
        let filter = self.filter.clone();
        self.all.retain(|e| {
            e.up() || ((look.hidden || !e.hidden) && (e.dir || filter.is_empty() || wild(&filter, &e.name)))
        });
        for e in &mut self.all {
            e.sel = sel.contains(&e.os);
        }
        self.resort();
        if let Some(c) = cur {
            self.goto(&c);
        }
        self.clamp();
    }

    pub fn resort(&mut self) {
        let sort = self.sort;
        if sort == Sort::None {
            self.all.sort_by_key(|e| !e.up());
            return;
        }
        self.all.sort_by_cached_key(|e| {
            let name = e.name.to_lowercase();
            let (time, size, ext) = match sort {
                // Newest and largest first.
                Sort::Time => (Some(std::cmp::Reverse(e.time)), 0, String::new()),
                Sort::Size => (None, u64::MAX - e.size, String::new()),
                Sort::Ext => (None, 0, e.split().1.to_lowercase()),
                _ => (None, 0, String::new()),
            };
            (!e.up(), !e.dir, time, size, ext, name)
        });
    }

    pub fn set_sort(&mut self, s: Sort, look: Look) {
        self.sort = s;
        if s == Sort::None {
            self.reload(look);
        } else {
            let cur = self.current().map(|e| e.os.clone());
            self.resort();
            if let Some(c) = cur {
                self.goto(&c);
            }
        }
    }

    pub fn goto(&mut self, name: &OsString) -> bool {
        match self.all.iter().position(|e| e.os == *name) {
            Some(i) => {
                self.cur = i;
                true
            }
            None => false,
        }
    }

    /// Changes the directory. When going up, the cursor lands on the directory just left.
    pub fn chdir(&mut self, to: &Path, look: Look) -> std::io::Result<()> {
        let from = self.location();
        let mut rest = to.to_path_buf();
        if let Some(a) = self.arc.as_ref().filter(|_| !to.has_root() && !to.is_absolute()) {
            let mut inner: Vec<String> = a.inner.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
            let mut parts = to.components();
            let left = loop {
                match parts.next() {
                    Some(Component::ParentDir) if inner.pop().is_none() => break true,
                    Some(Component::Normal(n)) => inner.push(n.to_string_lossy().into_owned()),
                    // A drive letter.
                    Some(Component::Prefix(_)) => break true,
                    Some(_) => {}
                    None => break false,
                }
            };
            if !left {
                let inner = inner.join("/");
                if !a.has_dir(&inner) {
                    return Err(std::io::Error::other("There is no such directory in the archive"));
                }
                self.arc.as_mut().unwrap().inner = inner;
                self.arrive(&from, look);
                return Ok(());
            }
            // `..` from the top of the archive leads to its directory.
            if matches!(to.components().next(), Some(Component::ParentDir)) {
                rest = parts.as_path().to_path_buf();
            }
        }
        if self.found.is_some() && to == Path::new("..") {
            rest = PathBuf::from(".");
        }
        let to = platform::normalize(&self.dir.join(rest));
        std::fs::read_dir(&to)?;
        self.arc = None;
        self.remote = None;
        self.found = None;
        self.dir = to;
        self.arrive(&from, look);
        Ok(())
    }

    /// Reads the new place; the cursor lands on the way back to the old one.
    fn arrive(&mut self, from: &Path, look: Look) {
        self.all.clear();
        self.cur = 0;
        self.top = 0;
        self.reload(look);
        if let Ok(rest) = from.strip_prefix(self.location()) {
            if let Some(c) = rest.components().next() {
                self.goto(&c.as_os_str().to_os_string());
            }
        }
        self.clamp();
    }

    fn page(&self) -> usize {
        (self.rows * self.cols).max(1)
    }

    fn clamp(&mut self) {
        self.cur = self.cur.min(self.all.len().saturating_sub(1));
        let p = self.page();
        if self.cur < self.top {
            self.top = self.cur;
        }
        if self.cur >= self.top + p {
            self.top = self.cur + 1 - p;
        }
        if self.top > 0 && self.top + p > self.all.len() {
            self.top = self.all.len().saturating_sub(p);
        }
    }

    pub fn step(&mut self, d: isize) {
        self.cur = self.cur.saturating_add_signed(d);
        self.clamp();
    }
    pub fn left(&mut self) {
        self.step(-(if self.cols > 1 { self.rows } else { self.page() } as isize));
    }
    pub fn right(&mut self) {
        self.step(if self.cols > 1 { self.rows } else { self.page() } as isize);
    }
    pub fn page_up(&mut self) {
        let p = self.page();
        if self.cur == self.top {
            self.top = self.top.saturating_sub(p.saturating_sub(1).max(1));
        }
        self.cur = self.top;
        self.clamp();
    }
    pub fn page_down(&mut self) {
        let p = self.page();
        if self.cur + 1 == self.top + p {
            self.top += p.saturating_sub(1).max(1);
        }
        self.cur = self.top + p - 1;
        self.clamp();
    }
    pub fn home(&mut self) {
        self.cur = 0;
        self.clamp();
    }
    pub fn end(&mut self) {
        self.cur = usize::MAX;
        self.clamp();
    }

    pub fn toggle(&mut self, i: usize) {
        if let Some(e) = self.all.get_mut(i) {
            if !e.up() {
                e.sel = !e.sel;
            }
        }
    }

    /// Selects or deselects files by mask. Directories are left alone, as in NC.
    pub fn select(&mut self, mask: &str, on: bool) {
        for e in self.all.iter_mut().filter(|e| !e.dir && wild(mask, &e.name)) {
            e.sel = on;
        }
    }
    pub fn invert(&mut self) {
        for e in self.all.iter_mut().filter(|e| !e.dir) {
            e.sel = !e.sel;
        }
    }

    /// Entry index at a screen position. Points below the last file count as the last file.
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let a = self.area;
        let (cx, cy) = (x - a.x - 1, y - a.y - 2);
        if !self.is_list() || cx < 0 || cx >= a.w - 2 || cy < 0 || cy >= self.rows as i32 || self.all.is_empty() {
            return None;
        }
        let col = (0..self.cols).rev().find(|c| self.col_x(*c).0 <= cx).unwrap_or(0);
        Some((self.top + col * self.rows + cy as usize).min(self.all.len() - 1))
    }

    /// Offset and width of a brief view column.
    fn col_x(&self, c: usize) -> (i32, i32) {
        let inner = self.area.w - 2 - (self.cols as i32 - 1);
        let n = self.cols as i32;
        let c = c as i32;
        let start = inner * c / n;
        (start + c, inner * (c + 1) / n - start)
    }

    pub fn draw(&mut self, b: &mut Buf, a: Rect, active: bool, look: Look) {
        self.area = a;
        b.fill(a, ' ', 0x1B);
        b.frame(a, true, 0x1B);
        self.rows = (a.h - 5).max(1) as usize;
        let inner = a.w - 2;
        self.cols = if self.mode == Mode::Full { 1 } else { ((inner + 1) / 13).clamp(1, 3) as usize };
        self.clamp();

        let title = self.found.as_ref().map_or_else(|| self.location().to_string_lossy().into_owned(), |f| f.title.clone());
        let title = format!(" {} ", cut_left(&title, inner - 4));
        let tw = width(&title);
        b.text(a.x + (a.w - tw) / 2, a.y, inner, &title, if active { 0x30 } else { 0x1B });

        let sep = a.y + a.h - 3;
        for x in 0..inner {
            b.put(a.x + 1 + x, sep, '─', 0x1B);
        }
        b.put(a.x, sep, '╟', 0x1B);
        b.put(a.x + a.w - 1, sep, '╢', 0x1B);

        if self.mode == Mode::Full {
            self.draw_full(b, a, active, look);
        } else {
            self.draw_brief(b, a, active, look);
        }
        self.draw_status(b, a);
        if let Some(e) = &self.error {
            b.text(a.x + 2, a.y + 4, inner - 2, e, 0x1C);
        }
    }

    fn attr(&self, i: usize, active: bool) -> u8 {
        match (self.all[i].sel, active && i == self.cur) {
            (false, false) => 0x1B,
            (true, false) => 0x1E,
            (false, true) => 0x30,
            (true, true) => 0x3E,
        }
    }

    fn header(&self, b: &mut Buf, x: i32, y: i32, w: i32, s: &str) {
        let sw = width(s);
        if sw <= w {
            b.text(x + (w - sw) / 2, y, w, s, 0x1E);
        }
    }

    fn draw_brief(&self, b: &mut Buf, a: Rect, active: bool, look: Look) {
        let sep = a.y + a.h - 3;
        for c in 0..self.cols {
            let (cx, cw) = self.col_x(c);
            let x = a.x + 1 + cx;
            self.header(b, x, a.y + 1, cw, "Name");
            if c + 1 < self.cols {
                for y in a.y + 1..sep {
                    b.put(x + cw, y, '│', 0x1B);
                }
                b.put(x + cw, sep, '┴', 0x1B);
                b.put(x + cw, a.y, if b.get(x + cw, a.y).ch == '═' { '╤' } else { b.get(x + cw, a.y).ch }, {
                    let on_title = active && b.get(x + cw, a.y).bg == Color::Idx(3);
                    if on_title { 0x30 } else { 0x1B }
                });
            }
            for r in 0..self.rows {
                let i = self.top + c * self.rows + r;
                if i >= self.all.len() {
                    break;
                }
                let at = self.attr(i, active);
                let y = a.y + 2 + r as i32;
                b.fill(Rect::new(x, y, cw, 1), ' ', at);
                b.text(x, y, cw, &name_text(&self.all[i], cw, look.align_ext), at);
            }
        }
    }

    fn draw_full(&self, b: &mut Buf, a: Rect, active: bool, look: Look) {
        let sep = a.y + a.h - 3;
        let widths = [a.w - 2 - 9 - 8 - 6 - 3, 9, 8, 6];
        let heads = ["Name", "Size", "Date", "Time"];
        let mut x = a.x + 1;
        for (n, w) in widths.iter().enumerate() {
            self.header(b, x, a.y + 1, *w, heads[n]);
            for r in 0..self.rows {
                let i = self.top + r;
                if i >= self.all.len() {
                    break;
                }
                let e = &self.all[i];
                let at = self.attr(i, active);
                let y = a.y + 2 + r as i32;
                let (date, time) = time_parts(e.time);
                let s = match n {
                    0 => name_text(e, *w, look.align_ext),
                    1 => format!("{:>9}", size_text(e)),
                    2 => date,
                    _ => format!("{time:>6}"),
                };
                b.fill(Rect::new(x, y, *w + (n < 3) as i32, 1), ' ', at);
                b.text(x, y, *w, &s, at);
                if n < 3 {
                    b.put(x + w, y, '│', at);
                }
            }
            if n < 3 {
                for y in a.y + 1..sep {
                    if b.get(x + w, y).ch == ' ' {
                        b.put(x + w, y, '│', 0x1B);
                    }
                }
                b.put(x + w, sep, '┴', 0x1B);
            }
            x += w + 1;
        }
    }

    fn draw_status(&self, b: &mut Buf, a: Rect) {
        let (x, y, w) = (a.x + 1, a.y + a.h - 2, a.w - 2);
        let n = self.all.iter().filter(|e| e.sel).count();
        if n > 0 {
            let bytes: u64 = self.all.iter().filter(|e| e.sel).map(|e| e.size).sum();
            let s = format!("{} bytes in {} selected file{}", commas(bytes), n, if n == 1 { "" } else { "s" });
            self.header(b, x, y, w, &cut(&s, w));
        } else if let Some(e) = self.current() {
            let (d, t) = time_parts(e.time);
            let right = format!("{:>9} {d} {t:>6}", size_text(e));
            let nw = w - width(&right) - 1;
            b.text(x, y, nw, &if self.found.is_some() { cut_left(&e.os.to_string_lossy(), nw) } else { cut(&e.name, nw) }, 0x1B);
            b.text(x + nw + 1, y, w, &right, 0x1B);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards() {
        assert!(wild("*.*", "Makefile"));
        assert!(wild("*.TXT", "readme.txt"));
        assert!(wild("*.c;*.h", "a.h"));
        assert!(wild("a?c*", "abcdef"));
        assert!(!wild("*.txt", "a.txt.bak"));
        assert!(wild("*.", "Makefile"));
        assert!(!wild("*.", "a.txt"));
        assert!(!wild(&"*a".repeat(30), &"a".repeat(29)));
    }

    #[test]
    fn long_names_keep_extension() {
        let e = |n: &str| Entry {
            os: n.into(),
            name: n.into(),
            dir: false,
            link: false,
            hidden: false,
            exec: false,
            size: 0,
            mode: None, time: None,
            sel: false,
        };
        assert_eq!(name_text(&e("command.com"), 12, true), "command  com");
        assert_eq!(name_text(&e("averyveryverylongname.txt"), 12, true), "averyve….txt");
        assert_eq!(name_text(&e("árvíztűrő.txt"), 14, true), "árvíztűrő  txt");
    }
}
