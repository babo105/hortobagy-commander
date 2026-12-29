//! Pictures: reading them in the background, and drawing the visible part in any size.
//! The window version and some terminals show real pixels, other terminals up to four in each character cell.
use crate::cell::*;
use crate::document::{Document, Drawn};
use crate::key::{Key, K};
use crate::platform::TempDir;
use resvg::{tiny_skia, usvg};
use std::io::{self, BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

const NAMES: &str = "*.svg;*.svgz;*.png;*.jpg;*.jpeg;*.jpe;*.ico;*.cur;*.gif;*.bmp;*.webp";
const MAX_FILE: u64 = 1 << 30;

/// Does F3 show a file with this name as a picture?
pub fn shows(name: &str) -> bool {
    crate::panel::wild(NAMES, name)
}

/// Pixels with premultiplied alpha.
struct Bitmap {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>,
}

impl Bitmap {
    fn new(d: image::DynamicImage) -> Bitmap {
        let d = d.into_rgba8();
        let (w, h) = (d.width() as usize, d.height() as usize);
        let mul = |c: u8, a: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
        let px = d.pixels().map(|p| p.0).map(|[r, g, b, a]| [mul(r, a), mul(g, a), mul(b, a), a]).collect();
        Bitmap { w, h, px }
    }

    /// The same picture in half size.
    fn half(&self) -> Bitmap {
        let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let (r0, r1) = (2 * y * self.w, (2 * y + 1).min(self.h - 1) * self.w);
            for x in 0..w {
                let (a, b) = (2 * x, (2 * x + 1).min(self.w - 1));
                let p = [self.px[r0 + a], self.px[r0 + b], self.px[r1 + a], self.px[r1 + b]];
                px.push(std::array::from_fn(|i| ((p[0][i] as u32 + p[1][i] as u32 + p[2][i] as u32 + p[3][i] as u32 + 2) / 4) as u8));
            }
        }
        Bitmap { w, h, px }
    }

    fn at(&self, x: isize, y: isize) -> [u8; 4] {
        self.px[y.clamp(0, self.h as isize - 1) as usize * self.w + x.clamp(0, self.w as isize - 1) as usize]
    }

    fn smooth(&self, x: f64, y: f64) -> [u8; 4] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (ix, iy) = (x.floor(), y.floor());
        let (fx, fy) = (((x - ix) * 256.0) as u32, ((y - iy) * 256.0) as u32);
        let (ix, iy) = (ix as isize, iy as isize);
        let p = [self.at(ix, iy), self.at(ix + 1, iy), self.at(ix, iy + 1), self.at(ix + 1, iy + 1)];
        std::array::from_fn(|i| {
            let top = p[0][i] as u32 * (256 - fx) + p[1][i] as u32 * fx;
            let low = p[2][i] as u32 * (256 - fx) + p[3][i] as u32 * fx;
            ((top * (256 - fy) + low * fy + 32768) >> 16) as u8
        })
    }
}

enum Frame {
    /// The picture and its halves, down to a few pixels.
    Pixels(Vec<Bitmap>),
    Drawing(Box<usvg::Tree>),
}

impl Frame {
    fn pixels(d: image::DynamicImage) -> Frame {
        let mut v = vec![Bitmap::new(d)];
        while v[v.len() - 1].w.max(v[v.len() - 1].h) > 16 {
            v.push(v[v.len() - 1].half());
        }
        Frame::Pixels(v)
    }

    fn size(&self) -> (f64, f64) {
        match self {
            Frame::Pixels(v) => (v[0].w as f64, v[0].h as f64),
            Frame::Drawing(t) => (t.size().width() as f64, t.size().height() as f64),
        }
    }
}

type Rendered = (View, usize, usize, Arc<Vec<u32>>);

/// A picture that has been read. An icon file has a frame for every size.
pub struct Image {
    kind: &'static str,
    frames: Vec<Frame>,
    /// The last result, as most redraws change nothing in the picture.
    last: Mutex<Option<Rendered>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    frame: usize,
    /// Screen pixels for one pixel of the picture; a character cell has the size that the window told.
    scale: f64,
    /// The point of the picture in the middle of the window, from 0 to 1.
    at: (f64, f64),
    /// Quarter turns to the right.
    turn: u8,
    back: u8,
}

/// Part of the screen that shows a picture. Cells that hold `PICTURE` belong to it; others lie above it.
#[derive(Clone)]
pub struct Pic {
    pub area: Rect,
    pub view: View,
    pub image: Arc<Image>,
}

impl PartialEq for Pic {
    fn eq(&self, o: &Pic) -> bool {
        self.area == o.area && self.view == o.view && Arc::ptr_eq(&self.image, &o.image)
    }
}

impl Pic {
    /// The visible part as `w` x `h` pixels.
    pub fn render(&self, w: usize, h: usize) -> Arc<Vec<u32>> {
        let v = self.view;
        let mut last = self.image.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, _, px)) = last.as_ref().filter(|l| (l.0, l.1, l.2) == (v, w, h)) {
            return px.clone();
        }
        let px = Arc::new(draw(&self.image.frames[v.frame], v, w, h));
        *last = Some((v, w, h, px.clone()));
        px
    }
}

/// Stands for the background of the cell, where there is no picture.
pub const OUTSIDE: u32 = 1 << 24;

fn draw(f: &Frame, v: View, w: usize, h: usize) -> Vec<u32> {
    let (fw, fh) = f.size();
    // The turned picture, and the place of its upper left corner on the screen.
    let (tw, th) = if v.turn % 2 == 1 { (fh, fw) } else { (fw, fh) };
    let corner = |win: usize, size: f64, at: f64| {
        let c = win as f64 / 2.0 - at * size * v.scale;
        // Whole pixels stay sharp.
        c.round()
    };
    let (ox, oy) = (corner(w, tw, v.at.0), corner(h, th, v.at.1));
    let mut out = vec![OUTSIDE; w * h];
    let clip = |o: f64, size: f64, win: usize| (o.clamp(0.0, win as f64) as usize, ((o + size * v.scale + 0.01).floor().clamp(0.0, win as f64)) as usize);
    let ((x0, x1), (y0, y1)) = (clip(ox, tw, w), clip(oy, th, h));
    let mut put = |x: usize, y: usize, p: [u8; 4]| {
        let back = match v.back {
            0 if (x / 8 + y / 8).is_multiple_of(2) => 0x99,
            0 => 0x66,
            1 => 0,
            _ => 0xFF,
        };
        let mix = |c: u8| (c as u32 + back * (255 - p[3] as u32) / 255).min(255);
        out[y * w + x] = mix(p[0]) << 16 | mix(p[1]) << 8 | mix(p[2]);
    };
    match f {
        Frame::Pixels(levels) => {
            let mut k = 0;
            while k + 1 < levels.len() && v.scale * f64::from(1u32 << (k + 1)) <= 1.0 {
                k += 1;
            }
            let b = &levels[k];
            // From a turned point to one in this level.
            let (sx, sy) = (b.w as f64 / fw, b.h as f64 / fh);
            for y in y0..y1 {
                let ty = (y as f64 + 0.5 - oy) / v.scale;
                for x in x0..x1 {
                    let tx = (x as f64 + 0.5 - ox) / v.scale;
                    let (px, py) = match v.turn {
                        0 => (tx, ty),
                        1 => (ty, fh - tx),
                        2 => (fw - tx, fh - ty),
                        _ => (fw - ty, tx),
                    };
                    let (px, py) = (px * sx, py * sy);
                    let p = if v.scale >= 2.0 || v.scale == 1.0 { b.at(px.floor() as isize, py.floor() as isize) } else { b.smooth(px, py) };
                    put(x, y, p);
                }
            }
        }
        Frame::Drawing(tree) => {
            let Some(mut m) = tiny_skia::Pixmap::new(w as u32, h as u32) else { return out };
            let s = v.scale as f32;
            let (dx, dy) = match v.turn {
                0 => (0.0, 0.0),
                1 => (fh, 0.0),
                2 => (fw, fh),
                _ => (0.0, fw),
            };
            let t = tiny_skia::Transform::from_rotate(v.turn as f32 * 90.0)
                .post_translate(dx as f32, dy as f32)
                .post_scale(s, s)
                .post_translate(ox as f32, oy as f32);
            resvg::render(tree, t, &mut m.as_mut());
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = m.pixels()[y * w + x];
                    put(x, y, [p.red(), p.green(), p.blue(), p.alpha()]);
                }
            }
        }
    }
    out
}

fn svg(data: &[u8]) -> Result<Frame, String> {
    // The system fonts are read once, and only if a drawing has text.
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let image_href = usvg::ImageHrefResolver {
        // A drawing must not make the program open other files, least of all on foreign servers.
        resolve_string: Box::new(|_, _, _| None),
        ..Default::default()
    };
    let r = usvg::Resolvers { image_href, font: &*FONTS };
    let t = usvg::Tree::from_data(data, &usvg::Options::default(), &r).map_err(|e| e.to_string())?;
    Ok(Frame::Drawing(Box::new(t)))
}

fn decode<R: io::BufRead + Seek>(r: image::ImageReader<R>) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder;
    let mut d = r.into_decoder()?;
    // Cameras write which way up they were held.
    let up = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut i = image::DynamicImage::from_decoder(d)?;
    i.apply_orientation(up);
    Ok(i)
}

/// All sizes in an icon file, the largest first.
fn icons(data: &[u8]) -> Vec<Frame> {
    let count = data.get(4..6).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let one = |e: &[u8; 16]| {
        let n = |i: usize| u32::from_le_bytes([e[i], e[i + 1], e[i + 2], e[i + 3]]) as usize;
        let body = data.get(n(12)..n(12).checked_add(n(8))?)?;
        // A file with this one alone: the library reads only the best of many.
        let mut f = vec![0, 0, 1, 0, 1, 0];
        f.extend(&e[..12]);
        f.extend(22u32.to_le_bytes());
        f.extend(body);
        decode(image::ImageReader::with_format(Cursor::new(f), image::ImageFormat::Ico)).ok()
    };
    let mut v: Vec<_> = data.get(6..).unwrap_or(&[]).as_chunks::<16>().0.iter().take(count).filter_map(one).collect();
    v.sort_by_key(|i| std::cmp::Reverse(i.width() * i.height()));
    v.into_iter().map(Frame::pixels).collect()
}

fn read(p: &Path) -> Result<Image, String> {
    let e = |e: io::Error| e.to_string();
    let (mut f, len) = crate::vfs::source(p).map_err(e)?;
    if len > MAX_FILE {
        return Err("The file is not a picture".into());
    }
    let name = p.to_string_lossy().to_lowercase();
    let (kind, frames) = if name.ends_with(".svg") || name.ends_with(".svgz") {
        let mut b = vec![];
        f.read_to_end(&mut b).map_err(e)?;
        ("SVG", vec![svg(&b)?])
    } else {
        let r = image::ImageReader::new(BufReader::new(f)).with_guessed_format().map_err(e)?;
        use image::ImageFormat::*;
        let kind = match r.format() {
            Some(Png) => "PNG",
            Some(Jpeg) => "JPEG",
            Some(Gif) => "GIF",
            Some(Bmp) => "BMP",
            Some(WebP) => "WebP",
            Some(Ico) => "ICO",
            // Windows cursors differ from icons in one byte.
            None if name.ends_with(".cur") => "CUR",
            _ => return Err("This kind of picture is not known".into()),
        };
        if matches!(kind, "ICO" | "CUR") {
            let mut b = vec![];
            crate::vfs::source(p).and_then(|(mut f, _)| f.read_to_end(&mut b)).map_err(e)?;
            let v = icons(&b);
            if v.is_empty() {
                return Err("The icon file is damaged".into());
            }
            (kind, v)
        } else {
            (kind, vec![Frame::pixels(decode(r).map_err(|e| e.to_string())?)])
        }
    };
    let fine = |f: &Frame| f.size().0 >= 1e-3 && f.size().1 >= 1e-3;
    if !frames.iter().all(fine) {
        return Err("The picture is empty".into());
    }
    Ok(Image { kind, frames, last: Mutex::new(None) })
}

/// A page of a document: a drawing or any kind of picture. What is transparent becomes paper.
pub fn page(data: &[u8]) -> Result<Image, String> {
    let start = data.trim_ascii_start();
    let frame = if start.starts_with(b"<") {
        svg(data)?
    } else {
        let r = image::ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
        Frame::pixels(decode(r).map_err(|e| e.to_string())?)
    };
    if frame.size().0 < 1e-3 || frame.size().1 < 1e-3 {
        return Err("The page is empty".into());
    }
    Ok(Image { kind: "Page", frames: vec![frame], last: Mutex::new(None) })
}

enum State {
    Reading,
    Ready(Arc<Image>),
    Failed(String),
}

pub struct Picture {
    pub path: PathBuf,
    state: State,
    /// What is being read. A document shows the old page until the new one is there.
    coming: Option<Receiver<Drawn>>,
    doc: Option<Document>,
    /// The end of the page that is coming that is to be shown first, from 0 to 1.
    enter: f64,
    /// A document: the whole page instead of its whole width.
    whole: bool,
    /// Nobody waits for the picture any more.
    gone: Arc<AtomicBool>,
    /// `None`: as large as fits, but not enlarged.
    scale: Option<f64>,
    view: View,
    /// Only the picture, without the lines around it.
    clean: bool,
    /// Other pictures of the directory, and the place of this one.
    files: Vec<PathBuf>,
    pub temp: Option<TempDir>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

impl Picture {
    /// `rest`: how long to wait first, so that passing over a file does not read it.
    pub fn open(path: &Path, rest: Duration) -> Picture {
        let (tx, rx) = channel();
        let gone = Arc::new(AtomicBool::new(false));
        let (p, g) = (path.to_path_buf(), gone.clone());
        std::thread::spawn(move || {
            std::thread::sleep(rest);
            if !g.load(Ordering::Relaxed) {
                // A damaged file must not take the program with it.
                let r = std::panic::catch_unwind(|| read(&p).map(Arc::new)).unwrap_or_else(|_| Err("The picture is damaged".into()));
                let _ = tx.send(r);
            }
        });
        Picture::new(path, rx, gone, None)
    }

    fn new(path: &Path, rx: Receiver<Drawn>, gone: Arc<AtomicBool>, doc: Option<Document>) -> Picture {
        let view = View { frame: 0, scale: 1.0, at: (0.5, 0.5), turn: 0, back: if doc.is_some() { 2 } else { 0 } };
        Picture {
            path: path.into(),
            state: State::Reading,
            coming: Some(rx),
            doc,
            enter: 0.0,
            whole: false,
            gone,
            scale: None,
            view,
            clean: false,
            files: vec![],
            temp: None,
        }
    }

    /// The pages of a document.
    pub fn document(path: &Path, d: Document) -> Picture {
        Picture::new(path, d.get(), Arc::default(), Some(d))
    }

    pub fn doc(&self) -> Option<&Document> {
        self.doc.as_ref()
    }

    /// Goes to a page of the document, counted from 0. `enter`: 1 shows its lower end first.
    pub fn turn_to(&mut self, page: usize, enter: f64) {
        let Some(d) = &mut self.doc else { return };
        let page = page.min(d.pages().saturating_sub(1));
        if page != d.page {
            d.page = page;
            self.enter = enter;
            self.coming = Some(d.get());
        }
    }

    fn turn_by(&mut self, d: isize, enter: f64) {
        if let Some(p) = self.doc.as_ref().and_then(|p| p.page.checked_add_signed(d)) {
            self.turn_to(p, enter);
        }
    }

    pub fn among(mut self, files: Vec<PathBuf>) -> Picture {
        self.files = files;
        self
    }

    pub fn reading(&self) -> bool {
        self.coming.is_some()
    }

    pub fn poll(&mut self) {
        if let Some(r) = &self.coming {
            self.state = match r.try_recv() {
                Ok(Ok(i)) => State::Ready(i),
                Ok(Err(e)) => State::Failed(e),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => State::Failed("The picture cannot be read".into()),
            };
            self.coming = None;
            if self.doc.is_some() {
                self.view.at = (0.0, self.enter);
            }
        }
    }

    fn size(&self) -> Option<(f64, f64)> {
        let State::Ready(i) = &self.state else { return None };
        let (w, h) = i.frames[self.view.frame].size();
        Some(if self.view.turn % 2 == 1 { (h, w) } else { (w, h) })
    }

    /// Draws the picture alone. `cell`: pixels of a character.
    pub fn draw_in(&mut self, b: &mut Buf, r: Rect, cell: (i32, i32), attr: u8) {
        self.poll();
        if r.w < 1 || r.h < 1 {
            return;
        }
        match &self.state {
            State::Reading => {
                let what = if self.doc.is_some() { "Reading the document..." } else { "Reading the picture..." };
                b.text(r.x + 1, r.y + 1, r.w - 2, what, attr);
            }
            State::Failed(e) => {
                for (i, l) in crate::app::wrap(e, (r.w - 2).max(1)).iter().take(r.h as usize - 1).enumerate() {
                    b.text(r.x + 1, r.y + 1 + i as i32, r.w - 2, l, attr);
                }
            }
            State::Ready(i) => {
                let (w, h) = self.size().unwrap_or((1.0, 1.0));
                let (ww, wh) = ((r.w * cell.0) as f64, (r.h * cell.1) as f64);
                let fit = (ww / w).min(wh / h);
                let drawing = matches!(i.frames[self.view.frame], Frame::Drawing(_));
                self.view.scale = self.scale.unwrap_or(match &self.doc {
                    Some(_) if self.whole => fit,
                    // The letters of a page are about 11 units high. A page that is much wider than the window, like
                    // a large table, begins at its upper left corner instead of becoming too small to read.
                    Some(_) => (ww / w).clamp(cell.1 as f64 / 34.0, cell.1 as f64 / 6.0),
                    None if drawing => fit,
                    None => fit.min(1.0),
                });
                // The picture does not leave the window, and stands in the middle if it is smaller.
                let keep = |at: f64, win: f64, size: f64| {
                    let half = win / 2.0 / (size * self.view.scale);
                    if half >= 0.5 { 0.5 } else { at.clamp(half, 1.0 - half) }
                };
                self.view.at = (keep(self.view.at.0, ww, w), keep(self.view.at.1, wh, h));
                b.fill(r, PICTURE, attr);
                b.pics.push(Pic { area: r, view: self.view, image: i.clone() });
            }
        }
    }

    /// Draws the whole screen of the viewer.
    pub fn draw(&mut self, b: &mut Buf, cell: (i32, i32)) {
        let (w, h) = (b.w, b.h);
        if self.clean {
            b.fill(Rect::new(0, 0, w, h), ' ', 7);
            return self.draw_in(b, Rect::new(0, 0, w, h), cell, 7);
        }
        b.fill(Rect::new(0, 0, w, h), ' ', 7);
        self.draw_in(b, Rect::new(0, 1, w, h - 2), cell, 7);
        b.fill(Rect::new(0, 0, w, 1), ' ', 0x30);
        let about = match (&self.state, self.size()) {
            (State::Ready(_), Some(_)) if let Some(d) = &self.doc => {
                let title = d.titles.get().and_then(|t| t.get(d.page)).map_or("", |t| t);
                let gap = if title.is_empty() { "" } else { "  " };
                format!("{title}{gap}Page {}/{}  {:.0}%", d.page + 1, d.pages(), self.view.scale * 100.0)
            }
            (State::Ready(i), Some((pw, ph))) => {
                let part = if i.frames.len() > 1 { format!("{}/{}  ", self.view.frame + 1, i.frames.len()) } else { String::new() };
                format!("{}  {part}{} x {}  {:.0}%", i.kind, pw.round(), ph.round(), self.view.scale * 100.0)
            }
            _ => String::new(),
        };
        let aw = width(&about).min(w - 2);
        b.text(w - 1 - aw, 0, aw, &about, 0x30);
        b.text(1, 0, w - aw - 4, &cut_left(&self.path.to_string_lossy(), w - aw - 4), 0x30);
        let zoom = if self.scale == Some(1.0) { "Fit" } else { "1:1" };
        if self.doc.is_some() {
            let size = if self.whole { "Width" } else { "Whole" };
            return crate::app::key_bar(b, &["Help", size, "Quit", "Text", "Turn", "Page", "Prev", "Next", "", "Quit"]);
        }
        let many = matches!(&self.state, State::Ready(i) if i.frames.len() > 1);
        crate::app::key_bar(b, &["Help", zoom, "Quit", "Text", "Turn", if many { "Size" } else { "" }, "Prev", "Next", "Back", "Quit"]);
    }

    /// Another picture of the directory. `false`: there is none.
    fn go(&mut self, d: isize) -> Option<PathBuf> {
        let i = self.files.iter().position(|p| *p == self.path)?;
        self.files.get(i.checked_add_signed(d)?).cloned()
    }

    fn next(&mut self, d: isize) {
        if let Some(p) = self.go(d) {
            let files = std::mem::take(&mut self.files);
            let (clean, back) = (self.clean, self.view.back);
            *self = Picture::open(&p, Duration::ZERO).among(files);
            (self.clean, self.view.back) = (clean, back);
        }
    }

    fn zoom(&mut self, by: f64) {
        self.scale = Some((self.view.scale * by).clamp(0.01, 64.0));
    }

    fn pan(&mut self, x: f64, y: f64, screen: (i32, i32), cell: (i32, i32)) {
        let Some((w, h)) = self.size() else { return };
        self.view.at.0 += x * (screen.0 * cell.0) as f64 / (w * self.view.scale);
        self.view.at.1 += y * (screen.1 * cell.1) as f64 / (h * self.view.scale);
    }

    /// Is a part of the picture outside of the window?
    fn larger(&self, screen: (i32, i32), cell: (i32, i32)) -> bool {
        let (w, h) = self.size().unwrap_or((0.0, 0.0));
        let lines = if self.clean { 0 } else { 2 };
        w * self.view.scale > (screen.0 * cell.0) as f64 + 0.5 || h * self.view.scale > ((screen.1 - lines) * cell.1) as f64 + 0.5
    }

    /// `false`: the key means nothing here.
    pub fn key(&mut self, k: Key, screen: (i32, i32), cell: (i32, i32)) -> bool {
        let larger = self.larger(screen, cell);
        if self.doc.is_some() {
            match k.k {
                K::Up => self.scroll(-0.125, screen, cell),
                K::Down => self.scroll(0.125, screen, cell),
                K::PgUp | K::Backspace => self.scroll(-0.9, screen, cell),
                K::PgDn | K::Char(' ') => self.scroll(0.9, screen, cell),
                K::F(7) => self.turn_by(-1, 0.0),
                K::F(8) => self.turn_by(1, 0.0),
                K::Left if !larger => self.turn_by(-1, 0.0),
                K::Right if !larger => self.turn_by(1, 0.0),
                K::Home => {
                    self.view.at.1 = 0.0;
                    self.turn_to(0, 0.0);
                }
                K::End => {
                    self.view.at.1 = 1.0;
                    self.turn_to(usize::MAX, 1.0);
                }
                K::F(2) => (self.whole, self.scale) = (!self.whole, None),
                K::F(6) | K::F(9) => return false,
                _ => return self.common_key(k, larger, screen, cell),
            }
            return true;
        }
        self.common_key(k, larger, screen, cell)
    }

    /// Moves up or down by a part of the window, and on to the next page at the end of this one.
    fn scroll(&mut self, by: f64, screen: (i32, i32), cell: (i32, i32)) {
        let Some((_, h)) = self.size() else { return };
        let lines = if self.clean { 0 } else { 2 };
        // Half of what can be seen of the page.
        let half = ((screen.1 - lines) * cell.1) as f64 / (h * self.view.scale) / 2.0;
        let (first, last) = if half >= 0.5 { (0.5, 0.5) } else { (half, 1.0 - half) };
        let at = self.view.at.1.clamp(first, last);
        if by > 0.0 && at > last - 1e-3 {
            self.turn_by(1, 0.0);
        } else if by < 0.0 && at < first + 1e-3 {
            self.turn_by(-1, 1.0);
        } else {
            self.view.at.1 = at + by * half * 2.0;
        }
    }

    fn common_key(&mut self, k: Key, larger: bool, screen: (i32, i32), cell: (i32, i32)) -> bool {
        match k.k {
            K::Char('+' | '=') | K::GreyPlus => self.zoom(1.25),
            K::Char('-') | K::GreyMinus => self.zoom(0.8),
            K::Char('*') | K::GreyStar | K::Char('0') => self.scale = None,
            K::F(2) | K::Char('1') => self.scale = if self.scale == Some(1.0) { None } else { Some(1.0) },
            K::F(5) => self.view.turn = (self.view.turn + if k.shift { 3 } else { 1 }) % 4,
            K::F(6) => {
                if let State::Ready(i) = &self.state {
                    self.view.frame = (self.view.frame + 1) % i.frames.len();
                }
            }
            K::F(9) => self.view.back = (self.view.back + 1) % 3,
            K::Enter => self.clean = !self.clean,
            K::Left if larger => self.pan(-0.125, 0.0, screen, cell),
            K::Right if larger => self.pan(0.125, 0.0, screen, cell),
            K::Up => self.pan(0.0, -0.125, screen, cell),
            K::Down => self.pan(0.0, 0.125, screen, cell),
            K::F(7) | K::PgUp | K::Left | K::Backspace => self.next(-1),
            K::F(8) | K::PgDn | K::Right | K::Char(' ') => self.next(1),
            K::Home => self.first(0),
            K::End => self.first(self.files.len().saturating_sub(1)),
            _ => return false,
        }
        true
    }

    fn first(&mut self, i: usize) {
        if let (Some(at), Some(_)) = (self.files.iter().position(|p| *p == self.path), self.files.get(i)) {
            if i != at {
                self.next(i as isize - at as isize);
            }
        }
    }

    pub fn wheel(&mut self, up: bool, screen: (i32, i32), cell: (i32, i32)) {
        if self.doc.is_some() {
            return self.scroll(if up { -0.2 } else { 0.2 }, screen, cell);
        }
        self.zoom(if up { 1.25 } else { 0.8 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(name: &str, data: &[u8]) -> (tempfile::TempDir, Picture) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(name);
        std::fs::write(&p, data).unwrap();
        let mut v = Picture::open(&p, Duration::ZERO);
        while v.reading() {
            v.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        (d, v)
    }

    /// Red, green / blue, half transparent white.
    fn sample(f: image::ImageFormat) -> Vec<u8> {
        let mut i = image::RgbaImage::new(2, 2);
        for (n, p) in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 128]].into_iter().enumerate() {
            i.put_pixel(n as u32 % 2, n as u32 / 2, image::Rgba(p));
        }
        let mut b = Cursor::new(vec![]);
        i.write_to(&mut b, f).unwrap();
        b.into_inner()
    }

    fn shown(v: &mut Picture, w: i32, h: i32) -> (Buf, Arc<Vec<u32>>) {
        let mut b = Buf::new(w, h);
        v.draw_in(&mut b, Rect::new(0, 0, w, h), (1, 1), 7);
        let px = b.pics[0].render(w as usize, h as usize);
        (b, px)
    }

    #[test]
    fn pixels_turns_and_backgrounds() {
        let (_d, mut v) = open("a.png", &sample(image::ImageFormat::Png));
        v.view.back = 1;
        assert_eq!(shown(&mut v, 2, 2).1[..], [0xFF0000, 0xFF00, 0xFF, 0x808080]);
        v.view.back = 2;
        assert_eq!(shown(&mut v, 2, 2).1[3], 0xFFFFFF);
        v.key(Key::plain(K::F(5)), (2, 4), (1, 1));
        assert_eq!(shown(&mut v, 2, 2).1[..], [0xFF, 0xFF0000, 0xFFFFFF, 0xFF00]);
        for _ in 0..3 {
            v.key(Key::plain(K::F(5)), (2, 4), (1, 1));
        }
        // Not enlarged unless asked: it stands in the middle.
        assert_eq!(shown(&mut v, 4, 2).1[..4], [OUTSIDE, 0xFF0000, 0xFF00, OUTSIDE]);
        v.scale = Some(2.0);
        assert_eq!(shown(&mut v, 4, 4).1[..5], [0xFF0000, 0xFF0000, 0xFF00, 0xFF00, 0xFF0000]);
        // As characters: the one that is nearest to the picture.
        let mut one = |back, scale, quarters| {
            (v.view.back, v.scale) = (back, Some(scale));
            let mut b = Buf::new(3, 1);
            v.draw_in(&mut b, Rect::new(0, 0, 3, 1), (4, 4), 7);
            b.blocks((4, 4), quarters);
            (b.get(0, 0), b.get(1, 0))
        };
        // Red and green above, blue and white below.
        let (out, c) = one(2, 2.0, false);
        assert_eq!((out.ch, out.bg), (' ', Color::Idx(0)));
        assert_eq!((c.ch, c.bg), ('▀', Color::Rgb(128, 128, 255)));
        // Red, green / blue, grey: only a quarter keeps one of them pure.
        let c = one(1, 2.0, true).1;
        assert!("▘▚▛▜▙".contains(c.ch), "{c:?}");
    }

    #[test]
    fn drawings_in_any_size() {
        let s = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 4 2">
            <rect width="2" height="2" fill="#f00"/><rect x="2" width="2" height="2" fill="#0000ff"/>
            <image xlink:href="/etc/hostname" width="1" height="1"/></svg>"##;
        let (_d, mut v) = open("a.SVG", s);
        let px = shown(&mut v, 400, 200).1;
        assert_eq!((px[0], px[199], px[200], px[200 * 400 - 1]), (0xFF0000, 0xFF0000, 0xFF, 0xFF));
        v.view.turn = 1;
        let px = shown(&mut v, 200, 400).1;
        assert_eq!((px[0], px[200 * 400 - 1]), (0xFF0000, 0xFF));
        v.view.turn = 3;
        let px = shown(&mut v, 200, 400).1;
        assert_eq!((px[0], px[200 * 400 - 1]), (0xFF, 0xFF0000));
    }

    #[test]
    fn every_size_of_an_icon() {
        let one = sample(image::ImageFormat::Ico);
        let mut f = vec![0, 0, 1, 0, 2, 0];
        let body = &one[22..];
        for i in 0..2u32 {
            f.extend(&one[6..18]);
            f.extend((38 + i * body.len() as u32).to_le_bytes());
        }
        f.extend(body);
        f.extend(body);
        let (_d, mut v) = open("a.ico", &f);
        let State::Ready(i) = &v.state else { panic!() };
        assert_eq!(i.frames.len(), 2);
        v.key(Key::plain(K::F(6)), (2, 4), (1, 1));
        assert_eq!(v.view.frame, 1);
        f[2] = 2;
        assert!(matches!(open("a.cur", &f).1.state, State::Ready(_)));
    }

    #[test]
    fn large_and_damaged() {
        let i = image::DynamicImage::from(image::RgbImage::from_fn(300, 200, |x, _| image::Rgb([if x % 2 == 0 { 0 } else { 254 }; 3])));
        let mut b = Cursor::new(vec![]);
        i.write_to(&mut b, image::ImageFormat::Png).unwrap();
        let (_d, mut v) = open("a.jpg", b.get_ref());
        // Fine lines become grey when it is made smaller.
        let px = shown(&mut v, 30, 20).1;
        assert!(px.iter().all(|p| (0x70..0x90).contains(&(p & 0xFF))), "{:x?}", &px[..30]);
        assert!(matches!(open("a.png", &b.get_ref()[..200]).1.state, State::Failed(_)));
        assert!(matches!(open("a.png", b"text").1.state, State::Failed(_)));
        assert!(matches!(open("a.svg", b"<svg").1.state, State::Failed(_)));
    }
}
