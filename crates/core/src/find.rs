//! File search on a worker thread.
use crate::panel::wild;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

pub struct Find {
    pub hits: Receiver<PathBuf>,
    pub now: Arc<Mutex<String>>,
    pub stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Drop for Find {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Is `needle` in the file? ASCII letters match in any case; other letters exactly, in UTF-8 or Windows-1250.
fn contains(p: &Path, needles: &[Vec<u8>], stop: &AtomicBool) -> bool {
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let keep = needles.iter().map(Vec::len).max().unwrap_or(1) - 1;
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 18);
    let mut chunk = vec![0u8; 1 << 18];
    while !stop.load(Ordering::Relaxed) {
        let n = match f.read(&mut chunk) {
            Ok(n) if n > 0 => n,
            _ => return false,
        };
        buf.extend(chunk[..n].iter().map(u8::to_ascii_lowercase));
        if needles.iter().any(|x| buf.windows(x.len()).any(|w| w == &x[..])) {
            return true;
        }
        buf.drain(..buf.len().saturating_sub(keep));
    }
    false
}

impl Find {
    pub fn start(dir: PathBuf, mask: String, text: String) -> Find {
        let (tx, hits) = channel();
        let now = Arc::new(Mutex::new(String::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (n2, s2) = (now.clone(), stop.clone());
        let mask = if mask.trim().is_empty() { "*".to_string() } else { mask };
        // Without wildcards the mask is a part of the name.
        let mask = if mask.contains(['*', '?']) { mask } else { format!("*{mask}*") };
        let thread = std::thread::spawn(move || {
            let mut needles = vec![];
            if !text.is_empty() {
                needles.push(text.to_ascii_lowercase().into_bytes());
                if !text.is_ascii() {
                    needles.extend(crate::text::Enc::Cp1250.encode(&text.to_ascii_lowercase()));
                }
            }
            let mut stack = vec![dir];
            while let Some(d) = stack.pop() {
                *n2.lock().unwrap() = d.to_string_lossy().into_owned();
                let mut list: Vec<_> = std::fs::read_dir(&d).into_iter().flatten().flatten().collect();
                list.sort_by_key(|e| e.file_name());
                let mut dirs = vec![];
                for e in list {
                    if s2.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(t) = e.file_type() else { continue };
                    let ok = wild(&mask, &e.file_name().to_string_lossy())
                        && (needles.is_empty() || (t.is_file() && contains(&e.path(), &needles, &s2)));
                    if ok && tx.send(e.path()).is_err() {
                        return;
                    }
                    if t.is_dir() {
                        dirs.push(e.path());
                    }
                }
                stack.extend(dirs.into_iter().rev());
            }
        });
        Find { hits, now, stop, thread }
    }
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_and_text() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/a.txt"), [vec![b' '; (1 << 18) - 2], b"HeLLo".to_vec()].concat()).unwrap();
        std::fs::write(d.path().join("b.txt"), b"\xf5r").unwrap();
        let run = |m: &str, t: &str| {
            Find::start(d.path().into(), m.into(), t.into())
                .hits
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(run("*.txt", ""), ["b.txt", "a.txt"]);
        assert_eq!(run("*", "hello"), ["a.txt"]);
        assert_eq!(run("", "őr"), ["b.txt"]);
        assert_eq!(run("SUB", ""), ["sub"]);
    }
}
