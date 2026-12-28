//! Comparing two directory trees and making them the same. A part of the job worker.
use super::{Kind, Res, Stop, Worker};
use crate::vfs::{self, Meta};
use crate::{panel, remote};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Which side is right about a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    /// The right side becomes like the left one, even if that means deleting.
    Right,
    Left,
    /// Nothing happens.
    Stay,
}

#[derive(Clone, Debug)]
pub struct Row {
    /// The path from the two directories, with `/`.
    pub name: String,
    pub path: [PathBuf; 2],
    pub meta: [Option<Meta>; 2],
    pub way: Way,
    pub same: bool,
    /// A file on one side and a directory on the other: nothing can be done here.
    pub clash: bool,
}

impl Row {
    /// Does the work of this row delete something?
    pub fn deletes(&self) -> bool {
        match self.way {
            Way::Right => self.meta[0].is_none(),
            Way::Left => self.meta[1].is_none(),
            Way::Stay => false,
        }
    }
}

#[derive(Clone)]
pub struct Rules {
    pub deep: bool,
    pub content: bool,
    pub mask: String,
}

pub type Rows = Arc<Mutex<Option<Vec<Row>>>>;

/// FAT keeps time in steps of two seconds, SFTP in whole seconds.
fn newer(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.duration_since(b).is_ok_and(|d| d > Duration::from_secs(2)))
}

/// Do two readers give the same? `go` is asked after each piece.
fn equal(mut a: Box<dyn Read + Send>, mut b: Box<dyn Read + Send>, go: &mut dyn FnMut(u64) -> bool) -> std::io::Result<Option<bool>> {
    let (mut x, mut y) = (Vec::new(), Vec::new());
    loop {
        x.clear();
        y.clear();
        (&mut a).take(1 << 20).read_to_end(&mut x)?;
        (&mut b).take(1 << 20).read_to_end(&mut y)?;
        if x != y {
            return Ok(Some(false));
        }
        if x.is_empty() {
            return Ok(Some(true));
        }
        if !go(x.len() as u64) {
            return Ok(None);
        }
    }
}

impl Worker {
    pub(super) fn compare(&mut self, sides: [PathBuf; 2], rules: &Rules, out: &Rows) -> Res {
        if !self.reach(&[&sides[0], &sides[1]])? {
            return Ok(false);
        }
        let mut rows = vec![];
        if !self.compare_dir([Some(sides[0].clone()), Some(sides[1].clone())], sides, "", rules, &mut rows)? {
            return Ok(false);
        }
        *out.lock().unwrap() = Some(rows);
        Ok(true)
    }

    /// `here`: the directories that exist. False: one of them cannot be read, so nothing can be said.
    fn compare_dir(&mut self, here: [Option<PathBuf>; 2], would: [PathBuf; 2], name: &str, rules: &Rules, rows: &mut Vec<Row>) -> Res {
        self.progress.lock().unwrap().from = name.into();
        let fold = |n: &OsString| {
            let n = n.to_string_lossy();
            if cfg!(any(windows, target_os = "macos")) { n.to_lowercase() } else { n.into_owned() }
        };
        let mut all: BTreeMap<String, [Option<(OsString, Meta)>; 2]> = BTreeMap::new();
        let mut empty = true;
        for (i, d) in here.iter().enumerate() {
            let Some(d) = d else { continue };
            // A directory that cannot be read must not look like an empty one.
            let Some(list) = self.retry(d, |_| vfs::read_dir(d))? else { return Ok(false) };
            for (n, m) in list {
                empty = false;
                // Links and devices are left alone.
                if m.link || !(m.dir || m.file) {
                    continue;
                }
                let mut k = fold(&n);
                // Two names on a server that would be one here.
                while all.get(&k).is_some_and(|e| e[i].is_some()) {
                    k.push('\0');
                }
                all.entry(k).or_default()[i] = Some((n, m));
            }
        }
        for e in all.into_values() {
            self.check()?;
            let Some(os) = e.iter().flatten().next().map(|x| x.0.clone()) else { continue };
            let path = [0, 1].map(|i| match &e[i] {
                Some((n, _)) => vfs::join(&would[i], n),
                None if remote::is(&would[i]) => vfs::join(&would[i], &os),
                None => would[i].join(super::local_name(&os)),
            });
            let sep = if name.is_empty() { "" } else { "/" };
            let name = format!("{name}{sep}{}", os.to_string_lossy());
            let meta = [0, 1].map(|i| e[i].as_ref().map(|x| x.1));
            let dirs = meta.iter().flatten().filter(|m| m.dir).count();
            let files = meta.iter().flatten().count() - dirs;
            if dirs > 0 && files > 0 {
                rows.push(Row { name, path, meta, way: Way::Stay, same: false, clash: true });
            } else if dirs > 0 {
                if rules.deep {
                    let here = [0, 1].map(|i| meta[i].map(|_| path[i].clone()));
                    if !self.compare_dir(here, path, &name, rules, rows)? {
                        return Ok(false);
                    }
                }
            } else if panel::wild(&rules.mask, &os.to_string_lossy()) {
                rows.push(self.compare_file(name, path, meta, rules)?);
            }
        }
        // An empty directory is worth a line only if the other side lacks it.
        if let (true, [Some(_), None] | [None, Some(_)]) = (empty && rules.mask == "*", &here) {
            let meta = [0, 1].map(|i| here[i].as_ref().map(|_| Meta { dir: true, ..Meta::default() }));
            let way = if meta[0].is_some() { Way::Right } else { Way::Left };
            rows.push(Row { name: name.into(), path: would, meta, way, same: false, clash: false });
        }
        Ok(true)
    }

    fn compare_file(&mut self, name: String, path: [PathBuf; 2], meta: [Option<Meta>; 2], rules: &Rules) -> Result<Row, Stop> {
        let (way, same) = match &meta {
            [Some(a), Some(b)] => {
                let way = if newer(a.time, b.time) {
                    Way::Right
                } else if newer(b.time, a.time) {
                    Way::Left
                } else {
                    Way::Stay
                };
                let same = if a.len != b.len {
                    false
                } else if rules.content {
                    self.progress.lock().unwrap().from = name.clone();
                    let cancel = self.cancel.clone();
                    let same = self.retry(&path[0], |_| {
                        equal(vfs::open(&path[0])?, vfs::open(&path[1])?, &mut |_| !cancel.load(std::sync::atomic::Ordering::Relaxed))
                    })?;
                    self.check()?;
                    // Skipped: the user decides.
                    same.flatten().unwrap_or(false)
                } else {
                    way == Way::Stay
                };
                (if same { Way::Stay } else { way }, same)
            }
            [Some(_), None] => (Way::Right, false),
            _ => (Way::Left, false),
        };
        Ok(Row { name, path, meta, way, same, clash: false })
    }

    /// Does what the rows say.
    pub(super) fn sync(&mut self, rows: Vec<Row>, trash: bool) -> Res {
        self.kind = Kind::Copy;
        let rows: Vec<Row> = rows.into_iter().filter(|r| r.way != Way::Stay && !r.clash).collect();
        let ends = |r: &Row| if r.way == Way::Right { (0, 1) } else { (1, 0) };
        {
            let mut g = self.progress.lock().unwrap();
            for r in &rows {
                let m = r.meta[ends(r).0].or(r.meta[ends(r).1]).unwrap_or_default();
                g.files_total += 1;
                g.total += m.len;
            }
        }
        if let Some(r) = rows.first() {
            if !self.reach(&[&r.path[0], &r.path[1]])? {
                return Ok(false);
            }
        }
        let mut all = true;
        let mut made = HashSet::new();
        let mut standing = None;
        for r in rows {
            let (i, o) = ends(&r);
            let (src, dst) = (&r.path[i], &r.path[o]);
            // The choice was made about the files as they were then.
            let same = |m: &Meta, p: &Path| vfs::lstat(p).is_ok_and(|n| (n.len, n.time) == (m.len, m.time) && n.dir == m.dir);
            let changed = match &r.meta[o] {
                // Such a directory was empty.
                Some(m) if m.dir => vfs::read_dir(dst).is_ok_and(|l| !l.is_empty()),
                Some(m) => !same(m, dst),
                None => false,
            };
            let Some(m) = r.meta[i] else {
                all &= if changed {
                    self.refuse(dst, "It has changed since the comparison")?
                } else if trash && !remote::is(dst) {
                    self.throw_away(std::slice::from_ref(dst))?
                } else {
                    self.delete(dst, true)?
                };
                continue;
            };
            let parent = if m.dir { Some(dst.clone()) } else { vfs::parent(dst) };
            if let Some(d) = parent.filter(|d| !made.contains(d)) {
                if self.retry(&d, |_| vfs::create_dir_all(&d))?.is_none() {
                    all = false;
                    continue;
                }
                made.insert(d);
            }
            if m.dir {
                self.passed(0);
                continue;
            }
            self.exists = if changed { standing } else { Some(true) };
            all &= self.transfer(src, dst, None, false)?;
            if changed {
                standing = self.exists;
            }
        }
        Ok(all)
    }
}
