//! Plays sound files. One thread reads and decodes a file and holds the sound device; the device takes what is ready.
use crate::cell::*;
use crate::key::{Key, K};
use crate::platform::TempDir;
use crate::vfs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

const NAMES: &str = "*.mp3;*.mp2;*.flac;*.ogg;*.oga;*.wav;*.m4a;*.m4b;*.aac;*.aif;*.aiff";
/// Samples for one picture of the spectrum.
const WINDOW: usize = 1024;

/// Does F3 play a file with this name?
pub fn plays(name: &str) -> bool {
    crate::panel::wild(NAMES, name)
}

/// What the file says about itself.
#[derive(Clone, Default, Debug, PartialEq)]
struct About {
    title: String,
    artist: String,
    album: String,
    year: String,
    rate: u32,
    channels: u16,
    /// In seconds; 0 if it is not known.
    length: f64,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    /// From 0 to 100.
    volume: AtomicU32,
    /// Bits of the wanted place in seconds.
    seek: Mutex<Option<f64>>,
    /// Grows with every jump, so that sound decoded before it is thrown away.
    epoch: AtomicU32,
    /// Milliseconds.
    at: AtomicU64,
    ended: AtomicBool,
    about: Mutex<Option<About>>,
    error: Mutex<Option<String>>,
    /// The sound of the last moment, mixed to one channel.
    heard: Mutex<Vec<f32>>,
}

struct Chunk {
    epoch: u32,
    /// Seconds from the start of the file.
    at: f64,
    data: Vec<f32>,
}

/// The side of the sound device.
struct Feed {
    s: Arc<Shared>,
    rx: Receiver<Chunk>,
    now: Chunk,
    pos: usize,
    rate: u32,
    channels: u16,
    gain: f32,
}

impl Feed {
    /// Puts the next piece in place. `Some(false)`: nothing is ready.
    fn load(&mut self) -> Option<bool> {
        loop {
            match self.rx.try_recv() {
                Ok(c) if c.epoch != self.s.epoch.load(Relaxed) => {}
                Ok(c) => {
                    self.s.at.store((c.at * 1000.0) as u64, Relaxed);
                    if let Ok(mut h) = self.s.heard.try_lock() {
                        let mono = c.data.chunks_exact(self.channels as usize).map(|f| f.iter().sum::<f32>() / f.len() as f32);
                        h.extend(mono);
                        let n = h.len().saturating_sub(WINDOW);
                        h.drain(..n);
                    }
                    self.gain = (self.s.volume.load(Relaxed) as f32 / 100.0).powi(2);
                    (self.now, self.pos) = (c, 0);
                    return Some(true);
                }
                Err(TryRecvError::Empty) => return Some(false),
                Err(TryRecvError::Disconnected) => {
                    self.s.ended.store(true, Relaxed);
                    return None;
                }
            }
        }
    }
}

impl Iterator for Feed {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.pos.is_multiple_of(self.channels as usize) {
            if self.s.stop.load(Relaxed) {
                return None;
            }
            if self.s.paused.load(Relaxed) {
                return Some(0.0);
            }
        }
        if self.pos == self.now.data.len() && !self.load()? {
            return Some(0.0);
        }
        let v = self.now.data.get(self.pos).copied().unwrap_or(0.0);
        self.pos = (self.pos + 1).min(self.now.data.len());
        Some(v * self.gain)
    }
}

impl rodio::Source for Feed {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        rodio::ChannelCount::new(self.channels).unwrap_or(rodio::ChannelCount::MIN)
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        rodio::SampleRate::new(self.rate).unwrap_or(rodio::SampleRate::MIN)
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

struct Song {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    about: About,
}

fn tags(a: &mut About, r: &MetadataRevision) {
    for t in r.tags() {
        let to = match t.std_key {
            Some(StandardTagKey::TrackTitle) => &mut a.title,
            Some(StandardTagKey::Artist) => &mut a.artist,
            Some(StandardTagKey::Album) => &mut a.album,
            Some(StandardTagKey::Date | StandardTagKey::ReleaseDate) => &mut a.year,
            _ => continue,
        };
        *to = t.value.to_string().trim_matches(['\0', ' ']).chars().filter(|c| !c.is_control()).take(200).collect();
    }
}

/// For the decoder.
struct Sound {
    file: vfs::Source,
    len: u64,
}

impl Read for Sound {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.file.read(b)
    }
}
impl Seek for Sound {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}
impl symphonia::core::io::MediaSource for Sound {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

fn open(p: &Path) -> Result<Song, String> {
    let text = |e: Error| match e {
        Error::Unsupported(_) => "This kind of sound is not known".to_string(),
        e => e.to_string(),
    };
    let (file, len) = vfs::source(p).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(Sound { file, len }), MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(e) = p.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&e.to_lowercase());
    }
    let o = FormatOptions { enable_gapless: true, ..Default::default() };
    let mut probed = symphonia::default::get_probe().format(&hint, mss, &o, &MetadataOptions::default()).map_err(text)?;
    let mut about = About::default();
    if let Some(m) = probed.metadata.get().as_mut().and_then(|m| m.skip_to_latest()) {
        tags(&mut about, m);
    }
    if let Some(m) = probed.format.metadata().skip_to_latest() {
        tags(&mut about, m);
    }
    let format = probed.format;
    let t = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("There is no sound in the file")?;
    let p = &t.codec_params;
    let decoder = symphonia::default::get_codecs().make(p, &DecoderOptions::default()).map_err(text)?;
    if let (Some(n), Some(b)) = (p.n_frames, p.time_base) {
        let l = b.calc_time(n);
        about.length = l.seconds as f64 + l.frac;
    }
    let track = t.id;
    Ok(Song { format, decoder, track, about })
}

/// The quick view of a file.
pub fn describe(p: &Path) -> Result<String, String> {
    let mut s = open(p)?;
    s.next()?;
    let a = s.about;
    let mut t = String::from("Sound\n\n");
    let length = if a.length > 0.0 { clock(a.length) } else { String::new() };
    let rate = format!("{} Hz, {} channels", a.rate, a.channels);
    for (n, v) in [("Title", &a.title), ("Artist", &a.artist), ("Album", &a.album), ("Year", &a.year), ("Length", &length), ("Quality", &rate)] {
        if !v.is_empty() {
            t += &format!("{n:<9}{v}\n");
        }
    }
    Ok(t)
}

impl Song {
    /// The next piece of sound: its time in seconds, and its samples. `None`: the end.
    fn next(&mut self) -> Result<Option<(f64, Vec<f32>)>, String> {
        let mut bad = 0;
        loop {
            let p = match self.format.next_packet() {
                Ok(p) if p.track_id() != self.track => continue,
                Ok(p) => p,
                // A file that was cut off ends here, too.
                Err(Error::IoError(_) | Error::ResetRequired) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            match self.decoder.decode(&p) {
                Ok(b) => {
                    let spec = *b.spec();
                    (self.about.rate, self.about.channels) = (spec.rate, spec.channels.count() as u16);
                    let mut s = SampleBuffer::<f32>::new(b.capacity() as u64, spec);
                    s.copy_interleaved_ref(b);
                    let base = self.decoder.codec_params().time_base;
                    let at = base.map_or(0.0, |b| {
                        let t = b.calc_time(p.ts());
                        t.seconds as f64 + t.frac
                    });
                    if !s.samples().is_empty() {
                        return Ok(Some((at, s.samples().to_vec())));
                    }
                }
                // Damaged pieces are jumped over, but a file full of them is not music.
                Err(Error::DecodeError(e)) => {
                    bad += 1;
                    if bad > 200 {
                        return Err(e.into());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    fn seek(&mut self, to: f64) {
        let time = Time::new(to.max(0.0) as u64, to.max(0.0).fract());
        let _ = self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) });
        self.decoder.reset();
    }
}

/// Decodes until the end. `start` gets the reading side as soon as the kind of the sound is known.
fn run<T>(path: &Path, s: &Arc<Shared>, start: impl FnOnce(Feed) -> Result<T, String>) -> Result<(), String> {
    let mut song = open(path)?;
    let Some(mut piece) = song.next()? else { return Err("There is no sound in the file".into()) };
    let (rate, channels) = (song.about.rate, song.about.channels);
    if rate == 0 || channels == 0 {
        return Err("There is no sound in the file".into());
    }
    *s.about.lock().unwrap() = Some(song.about.clone());
    let (tx, rx): (SyncSender<Chunk>, _) = sync_channel(8);
    let now = Chunk { epoch: 0, at: 0.0, data: vec![] };
    let _device = start(Feed { s: s.clone(), rx, now, pos: 0, rate, channels, gain: 1.0 })?;
    let mut epoch = 0;
    'songs: loop {
        // A change in the middle of a file cannot be played with the same settings.
        if (song.about.rate, song.about.channels) == (rate, channels) {
            let mut c = Chunk { epoch, at: piece.0, data: std::mem::take(&mut piece.1) };
            loop {
                if s.stop.load(Relaxed) {
                    return Ok(());
                }
                let to = s.seek.lock().unwrap().take();
                if let Some(to) = to {
                    song.seek(to);
                    epoch += 1;
                    s.epoch.store(epoch, Relaxed);
                    break;
                }
                match tx.try_send(c) {
                    Ok(()) => break,
                    Err(TrySendError::Full(b)) => c = b,
                    Err(TrySendError::Disconnected(_)) => return Ok(()),
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        match song.next()? {
            Some(p) => piece = p,
            None => break 'songs,
        }
    }
    drop(tx);
    // The device still has to play the rest.
    while !s.ended.load(Relaxed) && !s.stop.load(Relaxed) {
        if s.seek.lock().unwrap().is_some() {
            // Back from the very end: the window starts the file again.
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(if s.stop.load(Relaxed) { 0 } else { 150 }));
    Ok(())
}

fn device(f: Feed) -> Result<rodio::MixerDeviceSink, String> {
    let mut d = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| format!("The sound device cannot be used: {e}"))?;
    d.log_on_drop(false);
    d.mixer().add(f);
    Ok(d)
}

/// Strength of the sound in `n` bands from low to high, each from 0 to 1.
fn spectrum(heard: &[f32], n: usize) -> Vec<f32> {
    if heard.len() < WINDOW || n == 0 {
        return vec![0.0; n];
    }
    let mut re: Vec<f32> = (0..WINDOW)
        .map(|i| heard[i] * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()))
        .collect();
    let mut im = vec![0f32; WINDOW];
    let bits = WINDOW.trailing_zeros();
    for i in 0..WINDOW {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= WINDOW {
        for k in 0..len / 2 {
            let (s, c) = (-std::f32::consts::TAU * k as f32 / len as f32).sin_cos();
            for a in (k..WINDOW).step_by(len) {
                let b = a + len / 2;
                let (r, i) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - r, im[a] - i);
                (re[a], im[a]) = (re[a] + r, im[a] + i);
            }
        }
        len *= 2;
    }
    let edge = |i: usize| (400f32.powf(i as f32 / n as f32) as usize).max(i + 1);
    (0..n)
        .map(|i| {
            let (a, b) = (edge(i), edge(i + 1).max(edge(i) + 1).min(WINDOW / 2));
            let top = (a..b).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).fold(0f32, f32::max) / (WINDOW as f32 / 4.0);
            // 60 decibels from the bottom to the top.
            ((20.0 * top.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
        })
        .collect()
}

pub enum MusicOut {
    Open,
    /// Goes on without the window.
    Hide,
    Stop,
}

pub struct Music {
    pub path: PathBuf,
    s: Arc<Shared>,
    volume: u32,
    files: Vec<PathBuf>,
    /// The bars fall slowly.
    bars: Vec<f32>,
    /// Holds a file unpacked for playing.
    pub temp: Option<Arc<TempDir>>,
    pub shown: PathBuf,
}

impl Drop for Music {
    fn drop(&mut self) {
        self.s.stop.store(true, Relaxed);
    }
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

impl Music {
    pub fn play(path: &Path, files: Vec<PathBuf>, volume: u32) -> Music {
        let s = Arc::new(Shared::default());
        s.volume.store(volume, Relaxed);
        let (p, t) = (path.to_path_buf(), s.clone());
        std::thread::spawn(move || {
            let start = |f| if cfg!(test) { Err("silent".into()) } else { device(f) };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&p, &t, start)));
            if let Err(e) = r.unwrap_or_else(|_| Err("The file is damaged".into())) {
                *t.error.lock().unwrap() = Some(e);
            }
            t.ended.store(true, Relaxed);
        });
        Music { path: path.into(), s, volume, files, bars: vec![], temp: None, shown: path.into() }
    }

    pub fn volume(&self) -> u32 {
        self.volume
    }

    /// Time and length, for a place without the window.
    pub fn time(&self) -> String {
        let end = self.s.about.lock().unwrap().as_ref().map_or(0.0, |a| a.length);
        if end > 0.0 { format!("{} / {}", clock(self.at()), clock(end)) } else { clock(self.at()) }
    }

    fn at(&self) -> f64 {
        self.s.at.load(Relaxed) as f64 / 1000.0
    }

    pub fn moving(&self) -> bool {
        !self.s.paused.load(Relaxed) && !self.s.ended.load(Relaxed)
    }

    /// Goes on with the next file at the end of one. `false`: there is nothing more to play.
    pub fn tick(&mut self) -> bool {
        if !self.s.ended.load(Relaxed) {
            return true;
        }
        self.s.error.lock().unwrap().is_none() && self.go(1)
    }

    pub fn failed(&self) -> bool {
        self.s.error.lock().unwrap().is_some()
    }

    fn go(&mut self, d: isize) -> bool {
        let i = self.files.iter().position(|p| *p == self.path);
        let Some(p) = i.and_then(|i| self.files.get(i.checked_add_signed(d)?)).cloned() else { return false };
        self.start(&p);
        true
    }

    fn start(&mut self, p: &Path) {
        let (files, temp, shown) = (std::mem::take(&mut self.files), self.temp.take(), self.shown.clone());
        let same = *p == *self.path;
        let bars = std::mem::take(&mut self.bars);
        *self = Music::play(p, files, self.volume);
        (self.bars, self.temp) = (bars, temp);
        if same {
            self.shown = shown;
        }
    }

    fn jump(&mut self, by: f64) {
        let end = self.s.about.lock().unwrap().as_ref().map_or(0.0, |a| a.length);
        // Several quick presses add up.
        let mut g = self.s.seek.lock().unwrap();
        let to = (g.unwrap_or(self.at()) + by).max(0.0);
        if end > 0.0 && to >= end {
            return;
        }
        *g = Some(to);
        self.s.at.store((to * 1000.0) as u64, Relaxed);
    }

    pub fn key(&mut self, k: Key) -> MusicOut {
        match k.k {
            K::Esc | K::F(10) | K::F(3) => return MusicOut::Stop,
            K::Tab | K::F(6) => return MusicOut::Hide,
            K::Char(' ') | K::Enter => {
                if self.s.ended.load(Relaxed) {
                    let p = self.path.clone();
                    self.start(&p);
                } else {
                    self.s.paused.fetch_xor(true, Relaxed);
                }
            }
            K::Left => self.jump(-5.0),
            K::Right => self.jump(5.0),
            K::PgUp | K::F(7) => {
                // A song that has been going on for a while starts again first.
                if self.at() > 3.0 || !self.go(-1) {
                    let p = self.path.clone();
                    self.start(&p);
                }
            }
            K::PgDn | K::F(8) => drop(self.go(1)),
            K::Up | K::Char('+' | '=') | K::GreyPlus => self.louder(5),
            K::Down | K::Char('-') | K::GreyMinus => self.louder(-5),
            _ => {}
        }
        MusicOut::Open
    }

    pub fn louder(&mut self, by: i32) {
        self.volume = self.volume.saturating_add_signed(by).min(100);
        self.s.volume.store(self.volume, Relaxed);
    }

    /// A click on the line of time.
    pub fn click(&mut self, x: i32, y: i32, screen: (i32, i32)) {
        let r = Music::area(screen.0, screen.1);
        let end = self.s.about.lock().unwrap().as_ref().map_or(0.0, |a| a.length);
        if y == r.y + r.h - 3 && x > r.x + 1 && x < r.x + r.w - 2 {
            let to = (x - r.x - 2) as f64 / (r.w - 4) as f64 * end;
            self.jump(to - self.at());
        }
    }

    fn area(w: i32, h: i32) -> Rect {
        Rect::centered(64.min(w), 17.min(h - 1), w, h - 1)
    }

    pub fn draw(&mut self, b: &mut Buf) {
        let r = Music::area(b.w, b.h);
        b.shadow(r);
        b.fill(r, ' ', 0x1B);
        b.frame(r, true, 0x1B);
        b.text(r.x + r.w / 2 - 4, r.y, r.w, " Music ", 0x1B);
        let (x, w) = (r.x + 2, r.w - 4);
        let about = self.s.about.lock().unwrap().clone().unwrap_or_default();
        let name = self.shown.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let title = if about.title.is_empty() { name.clone() } else { about.title.clone() };
        b.text(x, r.y + 1, w, &cut(&title, w), 0x1E);
        let by: Vec<_> = [&about.artist, &about.album, &about.year].into_iter().filter(|s| !s.is_empty()).cloned().collect();
        b.text(x, r.y + 2, w, &cut(&by.join(" · "), w), 0x1B);
        if let Some(e) = &*self.s.error.lock().unwrap() {
            for (i, l) in crate::app::wrap(e, w.max(1)).iter().take(5).enumerate() {
                b.text(x, r.y + 4 + i as i32, w, l, 0x1C);
            }
        } else {
            let n = (w / 2).max(0) as usize;
            let new = if self.moving() { spectrum(&self.s.heard.lock().unwrap(), n) } else { vec![0.0; n] };
            self.bars.resize(n, 0.0);
            let high = (r.h - 9).max(0);
            for (i, (old, new)) in self.bars.iter_mut().zip(new).enumerate() {
                *old = new.max(*old - 0.06);
                let half = (*old * 2.0 * high as f32).round() as i32;
                for k in 0..high {
                    let c = if half >= 2 * k + 2 { '█' } else if half == 2 * k + 1 { '▄' } else { ' ' };
                    let color = if k * 4 >= high * 3 { 0x1C } else if k * 2 >= high { 0x1E } else { 0x1A };
                    b.put(x + 2 * i as i32, r.y + 3 + high - k, c, color);
                }
            }
        }
        let y = r.y + r.h - 5;
        let kind = self.path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
        let place = self.files.iter().position(|p| *p == self.path).map(|i| format!("{}/{}  ", i + 1, self.files.len()));
        let ch = match about.channels {
            0 => String::new(),
            1 => "mono".into(),
            2 => "stereo".into(),
            n => format!("{n} channels"),
        };
        let left = format!("{}{kind}  {} Hz  {ch}", place.unwrap_or_default(), about.rate);
        b.text(x, y, w, &left, 0x1B);
        let v = format!("Volume {}%", self.volume);
        b.text(x + w - width(&v), y, w, &v, 0x1B);
        let y = y + 2;
        let done = if about.length > 0.0 { (self.at() / about.length).clamp(0.0, 1.0) } else { 0.0 };
        let full = (done * w as f64) as i32;
        for i in 0..w {
            b.put(x + i, y, if i < full { '█' } else { '░' }, 0x1B);
        }
        let state = if self.s.ended.load(Relaxed) { "Stopped" } else if self.s.paused.load(Relaxed) { "Paused" } else { "" };
        b.text(x, y + 1, w, &clock(self.at()), 0x1B);
        b.text(x + (w - width(state)) / 2, y + 1, w, state, 0x1E);
        let end = if about.length > 0.0 { clock(about.length) } else { String::new() };
        b.text(x + w - width(&end), y + 1, w, &end, 0x1B);
        crate::app::key_bar(b, &["Help", "", "Quit", "", "", "Hide", "Prev", "Next", "", "Quit"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone of 440 Hz in 16 bits, stereo.
    pub fn wav(seconds: f32) -> Vec<u8> {
        let n = (8000.0 * seconds) as u32;
        let mut b = b"RIFF".to_vec();
        b.extend((36 + n * 4).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        b.extend(8000u32.to_le_bytes());
        b.extend(32000u32.to_le_bytes());
        b.extend(b"\x04\0\x10\0data");
        b.extend((n * 4).to_le_bytes());
        for i in 0..n {
            let v = ((i as f32 * 440.0 / 8000.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            b.extend(v.to_le_bytes());
            b.extend(v.to_le_bytes());
        }
        b
    }

    #[test]
    fn plays_pauses_and_jumps() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.wav");
        std::fs::write(&p, wav(3.0)).unwrap();
        let s = Arc::new(Shared::default());
        s.volume.store(100, Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let (q, t) = (p.clone(), s.clone());
        let h = std::thread::spawn(move || run(&q, &t, |f| tx.send(f).map_err(|e| e.to_string())));
        let mut f = rx.recv().unwrap();
        assert_eq!((f.rate, f.channels), (8000, 2));
        assert_eq!(s.about.lock().unwrap().as_ref().unwrap().length, 3.0);
        // Silence stands for sound that is not ready, so only the loud samples count.
        let some = |f: &mut Feed, n: usize| {
            let mut loud = 0;
            while loud < n {
                match f.next() {
                    Some(v) if v.abs() > 0.05 => loud += 1,
                    Some(_) => {}
                    None => return false,
                }
            }
            true
        };
        assert!(some(&mut f, 9000));
        let heard = s.heard.lock().unwrap().clone();
        let bars = spectrum(&heard, 32);
        let top = (0..32).max_by(|a, b| bars[*a].total_cmp(&bars[*b])).unwrap();
        // 440 Hz is line 56 of 512.
        assert!((400f32.powf(top as f32 / 32.0)..400f32.powf((top + 1) as f32 / 32.0) + 1.0).contains(&56.3), "{top}");
        s.paused.store(true, Relaxed);
        while f.pos % 2 != 0 {
            f.next();
        }
        assert!((0..1000).all(|_| f.next() == Some(0.0)));
        s.paused.store(false, Relaxed);
        *s.seek.lock().unwrap() = Some(2.5);
        while s.epoch.load(Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        f.pos = f.now.data.len();
        assert!(some(&mut f, 10));
        assert!((2400..2600).contains(&s.at.load(Relaxed)), "{:?}", s.at);
        // Half a second is left.
        assert!(!some(&mut f, 9000));
        h.join().unwrap().unwrap();
    }

    #[test]
    fn not_music() {
        let d = tempfile::tempdir().unwrap();
        for (n, b) in [("a.mp3", &b"no sound at all"[..]), ("b.flac", b""), ("c.wav", &wav(0.0))] {
            std::fs::write(d.path().join(n), b).unwrap();
            assert!(run(&d.path().join(n), &Arc::default(), Ok).is_err(), "{n}");
        }
    }
}
