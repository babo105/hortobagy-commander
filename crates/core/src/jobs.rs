//! Jobs that go on in the background, and the window that lists them.
use crate::cell::*;
use crate::key::{Key, Mouse, K};
use crate::ops::{Ask, Job, Kind};
use std::time::{Duration, Instant};

/// How fast the work goes on. Pauses do not count.
#[derive(Default)]
pub struct Pace {
    /// Time and bytes at the last look, and the bytes for a second.
    last: Option<(Instant, u64)>,
    speed: f64,
}

impl Pace {
    fn look(&mut self, j: &Job) {
        let done = j.bytes().0;
        match self.last {
            Some((t, d)) if !j.held() && done >= d => {
                let s = t.elapsed().as_secs_f64();
                if s < 0.5 {
                    return;
                }
                let v = (done - d) as f64 / s;
                self.speed = if self.speed == 0.0 { v } else { self.speed * 0.8 + v * 0.2 };
            }
            _ => {}
        }
        self.last = Some((Instant::now(), done));
    }

    /// Like `12.5 MB/s  0:42 left`.
    pub fn text(&mut self, j: &Job) -> String {
        self.look(j);
        if j.held() {
            return "Paused".into();
        }
        let (done, total) = j.bytes();
        if self.speed < 1.0 || total <= done {
            return String::new();
        }
        let left = ((total - done) as f64 / self.speed) as u64;
        let left = if left >= 3600 { format!("{}:{:02}:{:02}", left / 3600, left / 60 % 60, left % 60) } else { format!("{}:{:02}", left / 60, left % 60) };
        let (v, unit) = [("GB", 1e9), ("MB", 1e6), ("kB", 1e3)].into_iter().find(|u| self.speed >= u.1).map_or((self.speed, "B"), |u| (self.speed / u.1, u.0));
        format!("{v:.1} {unit}/s  {left} left")
    }
}

/// A job with its window, or in the list.
pub struct Work {
    pub job: Job,
    pub since: Instant,
    pub pace: Pace,
    /// The question that waits for the user.
    pub ask: Option<Ask>,
    /// Starts when those before it have ended.
    pub queued: bool,
}

impl Work {
    pub fn new(job: Job) -> Work {
        Work { job, since: Instant::now(), pace: Pace::default(), ask: None, queued: false }
    }
    /// Time to show the window: very short work is not shown.
    pub fn late(&self) -> bool {
        self.since.elapsed() >= Duration::from_millis(200)
    }
}

pub fn title(k: Kind) -> &'static str {
    match k {
        Kind::Copy | Kind::Extract => "Copy",
        Kind::Move => "Rename/Move",
        Kind::Delete | Kind::Trash => "Delete",
        Kind::Pack => "Compress",
        Kind::Unpack => "Decompress",
        Kind::Change => "Update archive",
        Kind::Visit => "SFTP",
        Kind::Safe => "Encrypted container",
        Kind::Render => "View",
        Kind::Compare => "Compare",
        Kind::Sync => "Synchronize",
        Kind::Attrs => "Attributes",
        Kind::Split => "Split",
        Kind::Join => "Join",
        Kind::Sums | Kind::Verify => "Checksums",
    }
}

pub enum JobsOut {
    Open,
    Close,
    /// This one gets a window again.
    Front(Box<Work>),
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Work>,
    cur: usize,
    at: Rect,
}

impl Jobs {
    /// Something moves on the screen.
    pub fn busy(&self) -> bool {
        self.list.iter().any(|w| w.ask.is_none() && !w.job.held())
    }

    pub fn add(&mut self, mut w: Work, queued: bool) {
        w.queued = queued && !self.list.is_empty();
        if w.queued {
            w.job.hold(true);
        }
        self.list.push(w);
    }

    /// Takes the questions and starts the waiting jobs. Returns those that have ended.
    pub fn tick(&mut self) -> Vec<Work> {
        let mut ended = vec![];
        let mut i = 0;
        while i < self.list.len() {
            let w = &mut self.list[i];
            if w.ask.is_none() {
                w.ask = w.job.asks.try_recv().ok();
            }
            if w.job.finished() {
                ended.push(self.list.remove(i));
                if self.cur > i {
                    self.cur -= 1;
                }
                continue;
            }
            if i == 0 && w.queued {
                w.queued = false;
                w.job.hold(false);
            }
            i += 1;
        }
        ended
    }

    /// The mark in the corner of the screen; the flag tells that a question waits.
    pub fn mark(&self) -> Option<(String, bool)> {
        let asks = self.list.iter().any(|w| w.ask.is_some());
        let (d, t) = self.list.iter().map(|w| w.job.bytes()).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let n = self.list.len();
        let part = if t > 0 { format!(" {}%", (d.min(t) as u128 * 100 / t as u128) as u64) } else { String::new() };
        let jobs = if n == 1 { "1 job".into() } else { format!("{n} jobs") };
        (n > 0).then(|| (format!(" {jobs}{}{part} ", if asks { " asks" } else { "" }), asks))
    }

    pub fn stop_all(&mut self) {
        self.list.iter().for_each(|w| w.job.stop());
        let t = Instant::now();
        while self.list.iter().any(|w| !w.job.finished()) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn key(&mut self, key: Key) -> JobsOut {
        let last = self.list.len().saturating_sub(1);
        self.cur = self.cur.min(last);
        let Some(w) = self.list.get_mut(self.cur) else { return JobsOut::Close };
        match key.k {
            K::Esc | K::F(10) => return JobsOut::Close,
            K::Up => self.cur = self.cur.saturating_sub(1),
            K::Down => self.cur = (self.cur + 1).min(last),
            K::Home => self.cur = 0,
            K::End => self.cur = last,
            K::Char(' ' | 'p' | 'P') => {
                // A waiting job starts at once.
                w.queued = false;
                w.job.hold(!w.job.held());
            }
            K::Del | K::F(8) => w.job.stop(),
            K::Enter => {
                let mut w = self.list.remove(self.cur);
                w.since = Instant::now() - Duration::from_secs(1);
                if w.queued {
                    w.queued = false;
                    w.job.hold(false);
                }
                return JobsOut::Front(Box::new(w));
            }
            _ => {}
        }
        JobsOut::Open
    }

    pub fn mouse(&mut self, m: Mouse, x: i32, y: i32) -> JobsOut {
        match m {
            Mouse::WheelUp => self.key(Key::plain(K::Up)),
            Mouse::WheelDown => self.key(Key::plain(K::Down)),
            Mouse::Left if !self.at.has(x, y) => JobsOut::Close,
            Mouse::Left => {
                let i = (y - self.at.y - 2) / 3;
                if y >= self.at.y + 2 && (i as usize) < self.list.len() {
                    self.cur = i as usize;
                }
                JobsOut::Open
            }
            _ => JobsOut::Open,
        }
    }

    pub fn draw(&mut self, b: &mut Buf) {
        let fits = ((b.h - 8) / 3).max(1) as usize;
        let n = self.list.len().clamp(1, fits);
        let r = Rect::centered(70.min(b.w), n as i32 * 3 + 5, b.w, b.h - 2);
        self.at = r;
        b.shadow(r);
        b.fill(r, ' ', 0x70);
        b.frame(r, true, 0x70);
        b.text(r.x + r.w / 2 - 8, r.y, r.w, " Background jobs ", 0x70);
        b.cursor = None;
        let (x, w) = (r.x + 3, r.w - 6);
        if self.list.is_empty() {
            b.text(x, r.y + 2, w, "Nothing is running.", 0x70);
        }
        self.cur = self.cur.min(self.list.len().saturating_sub(1));
        let top = (self.cur + 1).saturating_sub(fits);
        for (i, k) in self.list.iter_mut().enumerate().skip(top).take(n) {
            let y = r.y + 2 + (i - top) as i32 * 3;
            let g = k.job.progress.lock().unwrap().clone();
            let a = if i == self.cur { 0x30 } else { 0x70 };
            b.fill(Rect::new(x - 1, y, w + 2, 2), ' ', a);
            let state = if k.ask.is_some() {
                "Asks: press Enter".into()
            } else if k.queued {
                "Waits for the one before".into()
            } else {
                k.pace.text(&k.job)
            };
            let head = title(k.job.kind);
            b.text(x, y, w, head, a);
            b.text(x + w - width(&state), y, width(&state), &state, a);
            let name = if g.from.is_empty() { &g.to } else { &g.from };
            let room = w - width(head) - width(&state) - 4;
            b.text(x + width(head) + 2, y, room, &cut_left(name, room), a);
            let (d, t) = k.job.bytes();
            b.text(x, y + 1, w, &bar(d, t, w), a);
        }
        b.text(x, r.y + r.h - 2, w, "Enter window   Space pause/go on   Del stop   Esc close", 0x70);
    }
}

pub fn bar(a: u64, t: u64, w: i32) -> String {
    let w = (w - 5).max(0);
    let part = if t == 0 { 0.0 } else { (a as f64 / t as f64).min(1.0) };
    let n = (w as f64 * part) as usize;
    format!("{}{} {:>3}%", "█".repeat(n), "░".repeat(w as usize - n), (part * 100.0) as u32)
}
