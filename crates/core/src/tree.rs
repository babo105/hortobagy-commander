//! Directory tree for the tree panel and for the Alt-F10 dialog.
use crate::cell::*;
use crate::key::{Key, K};
use std::path::{Path, PathBuf};

struct Node {
    path: PathBuf,
    name: String,
    depth: usize,
    open: bool,
}

pub struct Tree {
    nodes: Vec<Node>,
    cur: usize,
    top: usize,
    rows: usize,
    pub search: String,
    hidden: bool,
    area: Rect,
}

fn subdirs(p: &Path, hidden: bool) -> Vec<(PathBuf, String)> {
    let mut v: Vec<(PathBuf, String)> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.path(), e.file_name().to_string_lossy().into_owned()))
        .filter(|(p, n)| hidden || !std::fs::symlink_metadata(p).is_ok_and(|m| crate::platform::is_hidden(&m, n)))
        .collect();
    v.sort_by_cached_key(|(_, n)| n.to_lowercase());
    v
}

impl Tree {
    /// The tree opens along the path of `dir`, with the cursor on it.
    pub fn new(dir: &Path, hidden: bool) -> Tree {
        let root = crate::platform::root(dir);
        let mut t = Tree {
            nodes: vec![Node { name: root.to_string_lossy().into_owned(), path: root, depth: 0, open: false }],
            cur: 0,
            top: 0,
            rows: 10,
            search: String::new(),
            hidden,
            area: Rect::default(),
        };
        t.open(0);
        let mut chain: Vec<&Path> = dir.ancestors().collect();
        chain.reverse();
        for p in chain.into_iter().skip(1) {
            let Some(i) = t.nodes.iter().position(|n| n.path == p) else { break };
            t.open(i);
            t.cur = i;
        }
        t
    }
    fn open(&mut self, i: usize) {
        if self.nodes[i].open {
            return;
        }
        self.nodes[i].open = true;
        let d = self.nodes[i].depth + 1;
        let kids = subdirs(&self.nodes[i].path, self.hidden)
            .into_iter()
            .map(|(path, name)| Node { path, name, depth: d, open: false })
            .collect::<Vec<_>>();
        self.nodes.splice(i + 1..i + 1, kids);
    }
    fn close(&mut self, i: usize) {
        let d = self.nodes[i].depth;
        let n = self.nodes[i + 1..].iter().take_while(|n| n.depth > d).count();
        self.nodes.drain(i + 1..i + 1 + n);
        self.nodes[i].open = false;
    }
    pub fn current(&self) -> &Path {
        &self.nodes[self.cur].path
    }
    fn parent(&self, i: usize) -> usize {
        (0..i).rev().find(|j| self.nodes[*j].depth < self.nodes[i].depth).unwrap_or(0)
    }
    fn find(&mut self, s: &str, from: usize) -> bool {
        let s = s.to_lowercase();
        let n = self.nodes.len();
        let hit = (0..n).map(|k| (from + k) % n).find(|i| self.nodes[*i].name.to_lowercase().starts_with(&s));
        if let Some(i) = hit {
            self.cur = i;
        }
        hit.is_some()
    }
    /// Handles movement and speed search. False: the key is not for the tree.
    pub fn key(&mut self, key: Key) -> bool {
        let last = self.nodes.len() - 1;
        let is_move = !matches!(key.k, K::Char(_) | K::Backspace);
        match key.k {
            K::Up => self.cur = self.cur.saturating_sub(1),
            K::Down => self.cur = (self.cur + 1).min(last),
            K::PgUp => self.cur = self.cur.saturating_sub(self.rows),
            K::PgDn => self.cur = (self.cur + self.rows).min(last),
            K::Home => self.cur = 0,
            K::End => self.cur = last,
            K::Right | K::GreyPlus => {
                if self.nodes[self.cur].open && key.k == K::Right {
                    self.cur = (self.cur + 1).min(last);
                } else {
                    self.open(self.cur);
                }
            }
            K::Left | K::GreyMinus => {
                if self.nodes[self.cur].open {
                    self.close(self.cur);
                } else if key.k == K::Left {
                    self.cur = self.parent(self.cur);
                }
            }
            K::Enter if key.ctrl => {
                let s = self.search.clone();
                if !s.is_empty() {
                    self.find(&s, self.cur + 1);
                }
                return true;
            }
            K::Backspace => {
                self.search.pop();
            }
            K::Char(c) if !key.ctrl => {
                let s = format!("{}{c}", self.search);
                if self.find(&s, self.cur) {
                    self.search = s;
                }
            }
            _ => return false,
        }
        if is_move {
            self.search.clear();
        }
        true
    }
    /// Moves the cursor to a clicked line; true if there was one.
    pub fn click(&mut self, x: i32, y: i32) -> bool {
        let i = self.top as i32 + y - self.area.y;
        if self.area.has(x, y) && (i as usize) < self.nodes.len() {
            self.cur = i as usize;
            return true;
        }
        false
    }
    pub fn draw(&mut self, b: &mut Buf, r: Rect, attr: u8, active: bool) {
        self.area = r;
        self.rows = r.h.max(1) as usize;
        self.top = self.top.clamp((self.cur + 1).saturating_sub(self.rows), self.cur);
        for y in 0..self.rows {
            let i = self.top + y;
            let Some(n) = self.nodes.get(i) else { break };
            // A level's line goes on while a later node of that level follows under the same parent.
            let more = |d: usize| {
                self.nodes[i + 1..].iter().find(|m| m.depth <= d).is_some_and(|m| m.depth == d)
            };
            let mut x = r.x + 1;
            for d in 1..=n.depth {
                let s = match (d == n.depth, more(d)) {
                    (true, true) => "├─",
                    (true, false) => "└─",
                    (false, true) => "│ ",
                    (false, false) => "  ",
                };
                b.text(x, r.y + y as i32, r.x + r.w - x, s, attr);
                x += 2;
            }
            let at = match (i == self.cur, active) {
                (true, true) => 0x30,
                (true, false) => (attr & 0xf0) | 0x0E,
                _ => attr,
            };
            b.text(x, r.y + y as i32, (r.x + r.w - x).max(0), &format!(" {} ", n.name), at);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn opens_along_path() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().canonicalize().unwrap();
        for p in ["alma/belso", "korte", "szilva"] {
            std::fs::create_dir_all(base.join(p)).unwrap();
        }
        let mut t = Tree::new(&base.join("alma"), true);
        assert_eq!(t.current(), base.join("alma"));
        "ko".chars().for_each(|c| { t.key(Key::plain(K::Char(c))); });
        assert_eq!(t.current(), base.join("korte"));
        t.key(Key::plain(K::Left));
        assert_eq!(t.current(), base);
        t.key(Key::plain(K::Left));
        let n = t.nodes.len();
        t.key(Key::plain(K::Right));
        assert_eq!(t.nodes.len(), n + 3);
    }
}
