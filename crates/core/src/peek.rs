//! The quick view panel: shows the file under the cursor of the other panel without any key.
use crate::brake::Brake;
use crate::cell::*;
use crate::key::{Key, K};
use crate::ops::{self, Job};
use crate::picture::{self, Picture};
use crate::platform::TempDir;
use crate::viewer::Viewer;
use crate::{document, music, plugin};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Passing over a file with the cursor must not start slow work.
const REST: Duration = Duration::from_millis(100);
/// Larger files are not taken out of an archive or from a server unasked.
const LIMIT: u64 = 32 << 20;

pub enum Source {
    /// A file or directory of this computer.
    Here(PathBuf),
    /// Name in an archive, and size.
    Inside(PathBuf, String, u64),
    Far(PathBuf, u64),
    /// A file in an encrypted container. Nothing of it may get on the disk.
    Safe(PathBuf),
    Note(&'static str),
}

enum State {
    Rest(Instant, Source),
    /// A thread writes a text about the file.
    Text(Receiver<Result<String, String>>),
    /// The file is on its way to the temporary directory, under this name.
    Fetch(Job, TempDir, String),
    View(Box<Viewer>),
    Picture(Box<Picture>),
    Note(String),
}

/// A sound file that can be played from here.
#[derive(Clone)]
pub struct Song {
    pub file: PathBuf,
    /// Where the file is, if it was taken out of an archive or came from a server.
    pub temp: Option<Arc<TempDir>>,
}

pub struct Peek {
    pub path: Option<PathBuf>,
    pub song: Option<Song>,
    /// The time of the music, while this song is playing.
    pub playing: Option<String>,
    /// The place of the button that starts and stops the song.
    button: Rect,
    /// The size of the panel as if it were a screen with the lines of the viewer, and of a character.
    size: (i32, i32),
    cell: (i32, i32),
    state: State,
    cancel: Arc<Brake>,
}

impl Drop for Peek {
    fn drop(&mut self) {
        self.cancel.stop();
        if let State::Fetch(j, ..) = &self.state {
            j.cancel.stop();
        }
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Adds up a directory tree. Links are not followed.
fn about_dir(p: &Path, stop: &Brake) -> Result<String, String> {
    let (mut files, mut dirs, mut bytes, mut bad) = (0u64, 0u64, 0u64, 0u64);
    let mut large: Vec<(u64, PathBuf)> = vec![];
    let mut todo = vec![p.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(list) = std::fs::read_dir(&d) else {
            bad += 1;
            continue;
        };
        for e in list.flatten() {
            if stop.stopped() {
                return Err(String::new());
            }
            let Ok(m) = e.metadata() else {
                bad += 1;
                continue;
            };
            if m.is_dir() {
                dirs += 1;
                todo.push(e.path());
            } else {
                files += 1;
                bytes += m.len();
                if large.len() < 10 || large[9].0 < m.len() {
                    let at = large.partition_point(|x| x.0 >= m.len());
                    large.insert(at, (m.len(), e.path()));
                    large.truncate(10);
                }
            }
        }
    }
    let mut s = format!("Directory\n\n{:>16} files\n{:>16} directories\n{:>16} bytes\n", commas(files), commas(dirs), commas(bytes));
    if bad > 0 {
        s += &format!("{:>16} could not be read\n", commas(bad));
    }
    if !large.is_empty() {
        s += "\nThe largest files:\n\n";
        for (n, f) in large {
            s += &format!("{:>16} {}\n", commas(n), f.strip_prefix(p).unwrap_or(&f).display());
        }
    }
    Ok(s)
}

/// What a container tells without a key. Its bytes are of no use to anybody.
fn about_container(p: &Path) -> String {
    let mut s = String::from("Encrypted container\nof Hortobágy Commander\n\n");
    let mut line = |name: &str, v: String| s += &format!("{name:<12}{v}\n");
    if let Ok(m) = p.metadata() {
        line("Size", format!("{} bytes", commas(m.len())));
        if let Ok(t) = m.modified() {
            line("Changed", chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string());
        }
    }
    let how = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("hcv")) { "Enter" } else { "Ctrl-PgDn" };
    let end = match hc_vault::Vault::kinds(p) {
        Ok(kinds) => {
            line("Format", format!("HCVAULT, version {}", hc_vault::VERSION));
            line("Cipher", "AES-256-GCM".into());
            for (i, k) in kinds.iter().enumerate() {
                line(if i == 0 { "Opens with" } else { "" }, k.to_string());
            }
            format!("{how} opens it. The names, sizes and\nnumber of its files are not visible\nfrom outside.")
        }
        Err(hc_vault::Error::Busy) => "It is open now, here or in another program.".into(),
        Err(e @ hc_vault::Error::Newer(..)) => format!("{e}"),
        Err(e) => format!("It cannot be opened: {e}"),
    };
    s + "\n" + &end + "\n"
}

fn about_archive(p: &Path, stop: &Arc<Brake>) -> Result<String, String> {
    let l = ops::list(p, stop).map_err(|e| e.to_string())?;
    let files = l.items.iter().filter(|i| !i.dir);
    let (n, bytes) = files.fold((0, 0), |a, i| (a.0 + 1, a.1 + i.size));
    let mut s = format!("Archive\n\n{:>16} files\n{:>16} bytes unpacked\n\n", commas(n), commas(bytes));
    for i in l.items.iter().take(5000) {
        let size = if i.dir { "SUB-DIR".into() } else { commas(i.size) };
        s += &format!("{size:>16} {}\n", i.name);
    }
    if l.items.len() > 5000 {
        s += "...\n";
    }
    Ok(s)
}

impl Peek {
    pub fn new(path: Option<PathBuf>, source: Source) -> Peek {
        let song = match &source {
            Source::Here(f) | Source::Safe(f) if music::plays(&name_of(f)) && plugin::viewer(&name_of(f)).is_none() => {
                Some(Song { file: f.clone(), temp: None })
            }
            _ => None,
        };
        let state = State::Rest(Instant::now(), source);
        let mut p = Peek { path, song, playing: None, button: Rect::default(), size: (1, 3), cell: (8, 16), state, cancel: Arc::default() };
        // Plain files open at once, so that they appear without a flicker.
        if let State::Rest(_, Source::Here(f)) = &p.state {
            let n = name_of(f);
            if f.is_file() && !by_plugin(&n) && !picture::shows(&n) && !music::plays(&n) && !ops::Format::opens(&n) {
                p.state = if hc_vault::is_vault(f) {
                    let f = f.clone();
                    p.text(move |_| Ok(about_container(&f)))
                } else {
                    view(f, None)
                };
            }
        } else if let State::Rest(_, Source::Safe(f)) = &p.state {
            let n = name_of(f);
            if music::plays(&n) {
                p.state = State::Note("Sound".into());
            } else if !picture::shows(&n) && document::plugin(&n).is_none() {
                p.state = view(f, None);
            }
        } else if let State::Rest(_, Source::Note(n)) = &p.state {
            p.state = State::Note(n.to_string());
        }
        p
    }

    pub fn busy(&self) -> bool {
        match &self.state {
            State::Rest(..) | State::Text(_) | State::Fetch(..) => true,
            State::Picture(p) => p.reading(),
            _ => false,
        }
    }

    fn text(&self, f: impl FnOnce(&Arc<Brake>) -> Result<String, String> + Send + 'static) -> State {
        let (tx, rx) = channel();
        let c = self.cancel.clone();
        std::thread::spawn(move || drop(tx.send(f(&c))));
        State::Text(rx)
    }

    fn fetch(&self, name: &str, job: impl FnOnce(PathBuf) -> Job) -> State {
        let name: String = ops::local_name(name.as_ref()).to_string_lossy().into_owned();
        match TempDir::new() {
            Ok(d) => State::Fetch(job(d.path().join(&name)), d, name),
            Err(e) => State::Note(e.to_string()),
        }
    }

    fn start(&self, s: &Source) -> State {
        match s {
            Source::Note(n) => State::Note(n.to_string()),
            Source::Inside(_, _, n) | Source::Far(_, n) if *n > LIMIT => State::Note("A large file: press F3 to view".into()),
            Source::Inside(a, key, _) => {
                let (a, k) = (a.clone(), key.clone());
                self.fetch(key.rsplit('/').next().unwrap_or(key), |to| Job::extract(a, vec![(k, to)], false, false))
            }
            Source::Safe(p) if document::plugin(&name_of(p)).is_some() => pages(p, None).unwrap_or(State::Note(String::new())),
            Source::Safe(p) => State::Picture(Box::new(Picture::open(p, Duration::ZERO))),
            Source::Far(p, _) => self.fetch(&name_of(p), |to| Job::fetch(p.clone(), to)),
            Source::Here(p) => {
                let (n, f) = (name_of(p), p.clone());
                if p.is_dir() {
                    self.text(move |c| about_dir(&f, c))
                } else if let Some(s) = pages(p, None) {
                    s
                } else if plugin::viewer(&n).is_some() {
                    self.fetch(RENDERED, |to| Job::render(f, to))
                } else if music::plays(&n) {
                    self.text(move |_| music::describe(&f))
                } else if picture::shows(&n) {
                    State::Picture(Box::new(Picture::open(p, Duration::ZERO)))
                } else if ops::Format::opens(&n) {
                    self.text(move |c| about_archive(&f, c))
                } else {
                    view(p, None)
                }
            }
        }
    }

    pub fn tick(&mut self) {
        let next = match &mut self.state {
            State::Rest(t, _) if t.elapsed() < REST => return,
            State::Rest(_, s) => {
                let s = std::mem::replace(s, Source::Note(""));
                self.start(&s)
            }
            State::Text(rx) => match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(s)) => match TempDir::new().and_then(|d| std::fs::write(d.path().join("text"), s).map(|_| d)) {
                    Ok(d) => view(&d.path().join("text"), Some(d)),
                    Err(e) => State::Note(e.to_string()),
                },
                Ok(Err(e)) => State::Note(e),
                Err(_) => State::Note("The file cannot be read".into()),
            },
            State::Fetch(j, ..) => {
                // A question, for example for a password, belongs to a key of the user.
                let asks = j.asks.try_recv().is_ok();
                if !asks && !j.finished() {
                    return;
                }
                let good = !asks && j.succeeded();
                j.cancel.stop();
                let State::Fetch(_, d, name) = std::mem::replace(&mut self.state, State::Note(String::new())) else { return };
                let f = d.path().join(&name);
                if !good || !f.is_file() {
                    State::Note("Press F3 to view".into())
                } else if document::plugin(&name).is_some() {
                    pages(&f, Some(d)).unwrap_or(State::Note(String::new()))
                } else if name != RENDERED && plugin::viewer(&name).is_some() {
                    State::Fetch(Job::render(f, d.path().join(RENDERED)), d, RENDERED.into())
                } else if picture::shows(&name) {
                    let mut p = Picture::open(&f, Duration::ZERO);
                    p.temp = Some(d);
                    State::Picture(Box::new(p))
                } else if music::plays(&name) {
                    self.song = Some(Song { file: f.clone(), temp: Some(Arc::new(d)) });
                    self.text(move |_| music::describe(&f))
                } else if hc_vault::is_vault(&f) {
                    self.text(move |_| {
                        let _keep = d;
                        Ok(about_container(&f))
                    })
                } else {
                    view(&f, Some(d))
                }
            }
            State::Picture(p) => return p.poll(),
            _ => return,
        };
        self.state = next;
    }

    pub fn key(&mut self, k: Key) -> bool {
        match &mut self.state {
            State::View(v) => v.key(k),
            State::Picture(p) if p.doc().is_some() => p.key(k, self.size, self.cell),
            _ => false,
        }
    }

    pub fn wheel(&mut self, up: bool) {
        match &mut self.state {
            State::View(v) => (0..3).for_each(|_| {
                v.key(Key::plain(if up { K::Up } else { K::Down }));
            }),
            State::Picture(p) if p.doc().is_some() => p.wheel(up, self.size, self.cell),
            _ => {}
        }
    }

    /// Is this place on the button of the music?
    pub fn hit(&self, x: i32, y: i32) -> bool {
        self.song.is_some() && self.button.has(x, y)
    }

    pub fn draw(&mut self, b: &mut Buf, mut r: Rect, cell: (i32, i32)) {
        if self.song.is_some() && r.h > 3 {
            r.h -= 2;
            let label = if self.playing.is_some() { " ■ Stop " } else { " ► Play " };
            self.button = Rect::new(r.x + 1, r.y + r.h, width(label).min(r.w - 1), 1);
            b.text(self.button.x, self.button.y, self.button.w, label, 0x30);
            let about = format!("Space  {}", self.playing.as_deref().unwrap_or_default());
            b.text(self.button.x + self.button.w + 2, self.button.y, r.w - self.button.w - 4, &about, 0x1E);
        }
        (self.size, self.cell) = ((r.w, r.h + 2), cell);
        match &mut self.state {
            State::Rest(t, _) if t.elapsed() < Duration::from_millis(300) => {}
            State::Rest(..) | State::Text(_) | State::Fetch(..) => drop(b.text(r.x + 1, r.y + 1, r.w - 2, "Reading...", 0x1B)),
            State::View(v) => v.draw(b, r, 0x1B),
            State::Picture(p) => p.draw_in(b, r, cell, 0x1B),
            State::Note(s) => {
                for (i, l) in crate::app::wrap(s, (r.w - 2).max(1)).iter().take(r.h.max(1) as usize - 1).enumerate() {
                    b.text(r.x + 1, r.y + 1 + i as i32, r.w - 2, l, 0x1E);
                }
            }
        }
    }
}

/// The name of the text that a plugin has made.
const RENDERED: &str = ".text";

fn by_plugin(name: &str) -> bool {
    document::plugin(name).is_some() || plugin::viewer(name).is_some()
}

/// `None`: no plugin draws this file.
fn pages(p: &Path, temp: Option<TempDir>) -> Option<State> {
    let d = document::Document::open(document::plugin(&name_of(p))?, p, Duration::ZERO);
    let mut p = Picture::document(p, d);
    p.temp = temp;
    Some(State::Picture(Box::new(p)))
}

fn view(p: &Path, temp: Option<TempDir>) -> State {
    match Viewer::open(p) {
        Ok(mut v) => {
            v.temp = temp;
            State::View(Box::new(v))
        }
        Err(e) => State::Note(e.to_string()),
    }
}
