//! Documents that a plugin draws page by page. The plugin works in its own thread, so that slow pages
//! do not hold up the keys.
use crate::brake::Brake;
use crate::picture::{self, Image};
use crate::plugin::{Plugin, Session};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// A terminal without real pixels: pages would be unreadable there, so documents are shown as text.
pub static ONLY_TEXT: AtomicBool = AtomicBool::new(false);

/// The plugin that draws a file with this name, if pages can be shown at all.
pub fn plugin(name: &str) -> Option<Arc<Plugin>> {
    if ONLY_TEXT.load(Ordering::Relaxed) { None } else { crate::plugin::pager(name) }
}

pub type Drawn = Result<Arc<Image>, String>;

/// Output of a plugin for one page.
const MAX_PAGE: u64 = 512 << 20;
/// Pages that are kept, so that turning back is immediate.
const KEPT: usize = 6;

pub struct Document {
    /// The file that the plugin reads.
    pub file: PathBuf,
    /// The names of the pages. They are known when the first page has come; most are empty.
    pub titles: Arc<OnceLock<Vec<String>>>,
    pub page: usize,
    ask: Sender<(usize, Sender<Drawn>)>,
    cancel: Arc<Brake>,
}

impl Drop for Document {
    fn drop(&mut self) {
        self.cancel.stop();
    }
}

impl Document {
    /// `rest`: how long to wait first, so that passing over a file does not read it.
    pub fn open(plugin: Arc<Plugin>, file: &Path, rest: Duration) -> Document {
        let (ask, asks) = channel();
        let (titles, cancel) = (Arc::new(OnceLock::new()), Arc::<Brake>::default());
        let (f, t, c) = (file.to_path_buf(), titles.clone(), cancel.clone());
        std::thread::spawn(move || {
            std::thread::sleep(rest);
            if !c.stopped() {
                work(&plugin, &f, &t, c, asks);
            }
        });
        Document { file: file.into(), titles, page: 0, ask, cancel }
    }

    pub fn pages(&self) -> usize {
        self.titles.get().map_or(1, |t| t.len())
    }

    /// The page comes when it is ready.
    pub fn get(&self) -> Receiver<Drawn> {
        let (tx, rx) = channel();
        let _ = self.ask.send((self.page, tx));
        rx
    }
}

fn all(s: &mut Session, call: &str, index: Option<u32>) -> Result<Vec<u8>, String> {
    let mut b = vec![];
    s.call(call, index)?.take(MAX_PAGE).read_to_end(&mut b).map_err(|e| e.to_string())?;
    if b.len() as u64 == MAX_PAGE { Err("The page is too large".into()) } else { Ok(b) }
}

fn work(plugin: &Plugin, file: &Path, titles: &OnceLock<Vec<String>>, cancel: Arc<Brake>, asks: Receiver<(usize, Sender<Drawn>)>) {
    let open = || -> Result<Session, String> {
        let mut s = plugin.open(file, cancel.clone())?;
        let t = String::from_utf8_lossy(&all(&mut s, "hc_pages", None)?).replace(|c: char| c.is_control() && c != '\n', " ");
        if t.is_empty() {
            return Err("The document is empty".into());
        }
        let _ = titles.set(t.lines().map(|l| l.trim().to_string()).collect());
        Ok(s)
    };
    let mut s = open();
    let mut kept: Vec<(usize, Drawn)> = vec![];
    let mut draw = |i: usize| -> Drawn {
        if let Some(k) = kept.iter().position(|k| k.0 == i) {
            let k = kept.remove(k);
            kept.push(k.clone());
            return k.1;
        }
        let r = s.as_mut().map_err(|e| e.clone()).and_then(|s| {
            let b = all(s, "hc_page", Some(i as u32))?;
            // A damaged page must not take the program with it.
            let r = std::panic::catch_unwind(|| picture::page(&b)).unwrap_or_else(|_| Err("The page is damaged".into()));
            r.map(Arc::new)
        });
        if kept.len() == KEPT {
            drop(kept.remove(0));
        }
        kept.push((i, r.clone()));
        r
    };
    while let Ok(mut a) = asks.recv() {
        // Whoever turns the pages quickly wants only the last one.
        while let Ok(newer) = asks.try_recv() {
            a = newer;
        }
        let _ = a.1.send(draw(a.0));
        // The next page is most probably wanted after this one.
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(newer) = asks.try_recv() {
            let _ = newer.1.send(draw(newer.0));
        } else if a.0 + 1 < titles.get().map_or(0, |t| t.len()) {
            let _ = draw(a.0 + 1);
        }
    }
}

/// The text of a document for the viewer, without a file on the disk.
pub fn text(plugin: &Plugin, file: &Path) -> Result<Vec<u8>, String> {
    all(&mut plugin.open(file, Arc::default())?, "hc_view", None)
}
