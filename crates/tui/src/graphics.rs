//! Pictures as real pixels in a terminal: with Sixel or the Kitty protocol where the terminal knows
//! one of them, and painted straight into the window of the classic Windows console, which does not.
use hc_core::cell::{Buf, PICTURE};
use hc_core::picture::{Pic, OUTSIDE};
use std::collections::HashMap;
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// Characters only; with those for quarters of a cell, or without.
    Blocks(bool),
    Sixel,
    Kitty,
    /// The window of the classic console.
    #[cfg(windows)]
    Window,
}

/// A picture as it is on the screen.
#[derive(Clone, PartialEq)]
pub struct Shown {
    pic: Pic,
    /// The cells of its area that are not covered by something else, line by line.
    open: Vec<bool>,
    /// The size of a character in pixels.
    cell: (i32, i32),
}

impl Shown {
    pub fn new(pic: &Pic, b: &Buf, cell: (i32, i32)) -> Shown {
        let a = pic.area;
        let seen = |x: i32, y: i32| x < b.w && y < b.h && b.get(x, y).ch == PICTURE;
        let open = (a.y..a.y + a.h).flat_map(|y| (a.x..a.x + a.w).map(move |x| seen(x, y))).collect();
        Shown { pic: pic.clone(), open, cell }
    }

    /// The pixels, with the colour of the panel around the picture.
    fn pixels(&self, b: &Buf, lines: i32) -> (Vec<u32>, usize, usize) {
        let a = self.pic.area;
        let (w, h) = ((a.w * self.cell.0) as usize, (a.h * self.cell.1) as usize);
        let back = self.open.iter().position(|o| *o).map_or((0, 0, 0), |i| {
            b.get(a.x + i as i32 % a.w, a.y + i as i32 / a.w).bg.rgb(&b.colors)
        });
        let back = u32::from_be_bytes([0, back.0, back.1, back.2]);
        let h2 = (lines * self.cell.1) as usize;
        let px = self.pic.render(w, h);
        (px[..w * h2].iter().map(|p| if *p == OUTSIDE { back } else { *p }).collect(), w, h2)
    }
}

/// What the terminal says about itself.
#[derive(Default, Debug, PartialEq)]
struct Answer {
    sixel: bool,
    kitty: bool,
    cell: Option<(i32, i32)>,
}

/// Reads the answers to the questions of `ask`. `None`: the last one has not come yet.
fn understand(s: &[u8]) -> Option<Answer> {
    let s = String::from_utf8_lossy(s);
    let mut a = Answer { kitty: s.contains("\x1b_Gi=31;OK"), ..Answer::default() };
    let mut done = false;
    for part in s.split("\x1b[").skip(1) {
        let end = part.find(|c: char| c.is_ascii_alphabetic());
        match end.map(|i| (&part[..i], part.as_bytes()[i])) {
            Some((n, b'c')) if n.starts_with('?') => {
                // The first number is the kind of the terminal.
                a.sixel = n.split(';').skip(1).any(|x| x == "4");
                done = true;
            }
            Some((n, b't')) => {
                let n: Vec<i32> = n.split(';').filter_map(|x| x.parse().ok()).collect();
                if let [6, h, w] = n[..] {
                    a.cell = Some((w, h)).filter(|c| c.0 > 1 && c.1 > 1);
                }
            }
            _ => {}
        }
    }
    done.then_some(a)
}

/// Asks the terminal what it can do. Every terminal answers the last question, so the others need
/// no waiting.
fn ask(out: &mut impl Write) -> Answer {
    let kitty = !cfg!(windows) && !std::env::var("TERM_PROGRAM").is_ok_and(|t| t == "Apple_Terminal");
    let first = if kitty { "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\" } else { "" };
    if write!(out, "{first}\x1b[16t\x1b[c").and_then(|_| out.flush()).is_err() {
        return Answer::default();
    }
    let end = Instant::now() + Duration::from_millis(600);
    let mut got = vec![];
    loop {
        if let Some(a) = understand(&got) {
            return a;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || !system::read(&mut got, left) {
            return Answer::default();
        }
    }
}

pub struct Graphics {
    pub way: Way,
    /// The size of a character in pixels, if the terminal has told it.
    told: Option<(i32, i32)>,
    pub cell: (i32, i32),
    shown: Vec<Shown>,
    /// For the console window: the pixels to paint again and again.
    #[cfg(windows)]
    ready: Vec<(Vec<u32>, usize, usize)>,
}

impl Graphics {
    /// The terminal has to be in raw mode.
    pub fn new(out: &mut impl Write) -> Graphics {
        let a = ask(out);
        // The Linux console and the fonts of the classic Windows console lack the quarters.
        let plain = std::env::var("TERM").is_ok_and(|t| t == "linux") || (cfg!(windows) && std::env::var_os("WT_SESSION").is_none());
        let way = match std::env::var("HC_PICTURES").as_deref() {
            Ok("blocks") => Way::Blocks(!plain),
            Ok("sixel") => Way::Sixel,
            Ok("kitty") => Way::Kitty,
            _ if a.kitty => Way::Kitty,
            _ if a.sixel => Way::Sixel,
            #[cfg(windows)]
            _ if system::window().is_some() => Way::Window,
            _ => Way::Blocks(!plain),
        };
        let mut g = Graphics {
            way,
            told: a.cell,
            cell: (8, 16),
            shown: vec![],
            #[cfg(windows)]
            ready: vec![],
        };
        g.measure();
        g
    }

    /// The size of the window or of its font may have changed.
    pub fn measure(&mut self) {
        self.cell = match self.way {
            Way::Blocks(_) => (8, 16),
            #[cfg(windows)]
            Way::Window => system::cell().unwrap_or((8, 16)),
            // The Windows terminals scale a Sixel picture as if the characters had this size.
            _ => system::cell().or(self.told).unwrap_or((10, 20)),
        };
    }

    /// Everything has to be drawn again.
    pub fn forget(&mut self) {
        self.shown.clear();
    }

    /// The character screen as it has to be written, and whether the pictures have to be drawn.
    /// Cells of a picture that is drawn otherwise stay `PICTURE`.
    pub fn prepare(&mut self, b: &mut Buf) -> bool {
        let now: Vec<_> = b.pics.iter().map(|p| Shown::new(p, b, self.cell)).collect();
        let new = now != self.shown;
        self.shown = now;
        match self.way {
            Way::Blocks(q) => b.blocks(self.cell, q),
            #[cfg(windows)]
            Way::Window => {
                if new {
                    self.ready = self.shown.iter().map(|s| s.pixels(b, s.pic.area.h)).collect();
                    system::redraw();
                }
                // They are seen until the window has been painted.
                b.blocks(self.cell, false);
            }
            _ => b.pics.clear(),
        }
        new && matches!(self.way, Way::Sixel | Way::Kitty)
    }

    /// Sends the pictures. Afterwards the cells above a Sixel picture have to be written again.
    pub fn send(&self, out: &mut impl Write, b: &Buf) -> io::Result<()> {
        if self.way == Way::Kitty {
            write!(out, "\x1b_Ga=d,d=I,i={ID},q=2\x1b\\")?;
        }
        for s in &self.shown {
            let a = s.pic.area;
            write!(out, "\x1b[{};{}H", a.y + 1, a.x + 1)?;
            if self.way == Way::Kitty {
                let (px, w, h) = s.pixels(b, a.h);
                kitty(out, &px, w, h, (a.w, a.h))?;
            } else {
                // A picture in the last line would make some terminals scroll.
                let (px, w, h) = s.pixels(b, a.h.min(b.h - 1 - a.y));
                sixel(out, &px, w, h)?;
            }
        }
        Ok(())
    }

    /// Is this a cell above a picture that `send` has drawn over?
    pub fn covers(&self, x: i32, y: i32) -> bool {
        self.way == Way::Sixel && self.shown.iter().any(|s| s.pic.area.has(x, y))
    }

    /// Paints the pictures into the console window, which may have painted its text over them.
    pub fn paint(&self) {
        #[cfg(windows)]
        if self.way == Way::Window {
            for (s, (px, w, h)) in self.shown.iter().zip(&self.ready) {
                let a = s.pic.area;
                system::paint(px, *w, *h, (a.x, a.y, a.w), s.cell, &s.open);
            }
        }
    }

    pub fn paints(&self) -> bool {
        #[cfg(windows)]
        return self.way == Way::Window && !self.shown.is_empty();
        #[cfg(not(windows))]
        false
    }
}

/// The number of our picture in the terminal.
const ID: u32 = 1915;

fn kitty(out: &mut impl Write, px: &[u32], w: usize, h: usize, cells: (i32, i32)) -> io::Result<()> {
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    let rgb: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    z.write_all(&rgb)?;
    let data = data_encoding::BASE64.encode(&z.finish()?);
    let parts: Vec<_> = data.as_bytes().chunks(4096).collect();
    for (i, part) in parts.iter().enumerate() {
        let more = (i + 1 < parts.len()) as u8;
        if i == 0 {
            // Below the text, also below its background unless that is the default one.
            write!(out, "\x1b_Ga=T,q=2,f=24,o=z,i={ID},p=1,s={w},v={h},c={},r={},C=1,z=-1073741825,m={more};", cells.0, cells.1)?;
        } else {
            write!(out, "\x1b_Gm={more};")?;
        }
        out.write_all(part)?;
        out.write_all(b"\x1b\\")?;
    }
    Ok(())
}

fn rgb(p: u32) -> [i32; 3] {
    [(p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32]
}

/// The place of a colour in a table of 32 x 32 x 32.
fn slot(c: [i32; 3]) -> usize {
    (c[0] as usize >> 3) << 10 | (c[1] as usize >> 3) << 5 | c[2] as usize >> 3
}

/// Not more than 256 colours that stand for all in the picture: the group with the largest spread is
/// cut in two until there are enough.
fn colors(px: &[u32]) -> Vec<[i32; 3]> {
    let mut sum = vec![[0u64; 4]; 1 << 15];
    for p in px {
        let c = rgb(*p);
        let s = &mut sum[slot(c)];
        (0..3).for_each(|k| s[k] += c[k] as u64);
        s[3] += 1;
    }
    // Colour and count.
    let mean = |s: &[u64; 4]| ([0, 1, 2].map(|k| (s[k] / s[3]) as i32), s[3]);
    let all: Vec<_> = sum.iter().filter(|s| s[3] > 0).map(mean).collect();
    // The spread, and the axis with most of it.
    let spread = |g: &[([i32; 3], u64)]| {
        let n: u64 = g.iter().map(|c| c.1).sum();
        (0..3)
            .map(|k| {
                let m = g.iter().map(|c| c.0[k] as f64 * c.1 as f64).sum::<f64>() / n as f64;
                (g.iter().map(|c| (c.0[k] as f64 - m).powi(2) * c.1 as f64).sum::<f64>(), k, m)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap()
    };
    let mut groups = vec![];
    if !all.is_empty() {
        groups.push((spread(&all), all));
    }
    while groups.len() < 256 {
        let Some(i) = (0..groups.len()).max_by(|a, b| groups[*a].0 .0.total_cmp(&groups[*b].0 .0)) else { break };
        let ((far, k, m), _) = groups[i];
        if far <= 0.0 {
            break;
        }
        let (a, b): (Vec<_>, Vec<_>) = groups.swap_remove(i).1.into_iter().partition(|c| (c.0[k] as f64) <= m);
        groups.push((spread(&a), a));
        groups.push((spread(&b), b));
    }
    groups
        .iter()
        .map(|(_, g)| {
            let n: u64 = g.iter().map(|c| c.1).sum();
            [0, 1, 2].map(|k| (g.iter().map(|c| c.0[k] as u64 * c.1).sum::<u64>() / n) as i32)
        })
        .collect()
}

/// The number of a colour for every pixel. The error goes on to the neighbours (Floyd and Steinberg).
fn dither(px: &[u32], w: usize, table: &[[i32; 3]]) -> Vec<u8> {
    let mut near: Vec<u16> = vec![u16::MAX; 1 << 15];
    let mut out = Vec::with_capacity(px.len());
    let (mut line, mut next) = (vec![[0i32; 3]; w + 2], vec![[0i32; 3]; w + 2]);
    for row in px.chunks(w) {
        for (x, p) in row.iter().enumerate() {
            let c = rgb(*p);
            let c = [0, 1, 2].map(|k| (c[k] + line[x + 1][k] / 16).clamp(0, 255));
            let s = slot(c);
            if near[s] == u16::MAX {
                let far = |t: &[i32; 3]| (0..3).map(|k| (t[k] - c[k]).pow(2)).sum::<i32>();
                near[s] = (0..table.len()).min_by_key(|i| far(&table[*i])).unwrap_or(0) as u16;
            }
            let t = table[near[s] as usize];
            for k in 0..3 {
                let e = c[k] - t[k];
                line[x + 2][k] += e * 7;
                next[x][k] += e * 3;
                next[x + 1][k] += e * 5;
                next[x + 2][k] += e;
            }
            out.push(near[s] as u8);
        }
        std::mem::swap(&mut line, &mut next);
        next.fill([0; 3]);
    }
    out
}

fn sixel(out: &mut impl Write, px: &[u32], w: usize, h: usize) -> io::Result<()> {
    if w == 0 || h == 0 {
        return Ok(());
    }
    let table = colors(px);
    let dots = dither(px, w, &table);
    // Pixels below the last line keep their colour.
    write!(out, "\x1bP0;1;0q\"1;1;{w};{h}")?;
    for (i, c) in table.iter().enumerate() {
        let c = c.map(|v| (v * 100 + 127) / 255);
        write!(out, "#{i};2;{};{};{}", c[0], c[1], c[2])?;
    }
    // Six lines go together: for each colour in them the dots of this colour.
    for band in dots.chunks(w * 6) {
        let mut lines: HashMap<u8, Vec<u8>> = HashMap::new();
        for (i, c) in band.iter().enumerate() {
            lines.entry(*c).or_insert_with(|| vec![0; w])[i % w] |= 1 << (i / w);
        }
        for (n, (c, line)) in lines.iter().enumerate() {
            write!(out, "{}#{c}", if n > 0 { "$" } else { "" })?;
            let end = line.iter().rposition(|d| *d != 0).map_or(0, |i| i + 1);
            for run in line[..end].chunk_by(|a, b| a == b) {
                let d = (run[0] + b'?') as char;
                if run.len() > 3 {
                    write!(out, "!{}{d}", run.len())?;
                } else {
                    run.iter().try_for_each(|_| write!(out, "{d}"))?;
                }
            }
        }
        write!(out, "-")?;
    }
    write!(out, "\x1b\\")
}

#[cfg(unix)]
mod system {
    use std::time::Duration;

    /// Waits for input and takes what is there. `false`: nothing came.
    pub fn read(to: &mut Vec<u8>, wait: Duration) -> bool {
        let mut p = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let mut b = [0u8; 256];
        unsafe {
            if libc::isatty(0) != 1 || libc::poll(&mut p, 1, wait.as_millis() as i32) != 1 {
                return false;
            }
            let n = libc::read(0, b.as_mut_ptr().cast(), b.len());
            if n <= 0 {
                return false;
            }
            to.extend(&b[..n as usize]);
        }
        true
    }

    pub fn cell() -> Option<(i32, i32)> {
        let s = crossterm::terminal::window_size().ok()?;
        let (w, h) = (s.width.checked_div(s.columns)?, s.height.checked_div(s.rows)?);
        (w > 1 && h > 1).then_some((w as i32, h as i32))
    }
}

#[cfg(windows)]
mod system {
    use std::ptr::null;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HWND, RECT, WAIT_OBJECT_0};
    use windows_sys::Win32::Graphics::Gdi::{
        ExcludeClipRect, GetDC, InvalidateRect, ReleaseDC, RestoreDC, SaveDC, SetDIBitsToDevice, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::Console::{
        GetConsoleScreenBufferInfo, GetConsoleWindow, GetCurrentConsoleFont, GetStdHandle, ReadConsoleInputW,
        CONSOLE_FONT_INFO, CONSOLE_SCREEN_BUFFER_INFO, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetClientRect, IsIconic, IsWindowVisible};

    /// The answers of the console come as keys.
    pub fn read(to: &mut Vec<u8>, wait: Duration) -> bool {
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            if WaitForSingleObject(h, wait.as_millis() as u32) != WAIT_OBJECT_0 {
                return false;
            }
            let mut r: [INPUT_RECORD; 64] = std::mem::zeroed();
            let mut n = 0;
            if ReadConsoleInputW(h, r.as_mut_ptr(), r.len() as u32, &mut n) == 0 {
                return false;
            }
            for r in r.iter().take(n as usize).filter(|r| r.EventType == KEY_EVENT as u16) {
                let k = r.Event.KeyEvent;
                if k.bKeyDown != 0 && k.uChar.UnicodeChar != 0 {
                    to.push(k.uChar.UnicodeChar.min(255) as u8);
                }
            }
        }
        true
    }

    /// The window of the classic console. Under Windows Terminal there is only a hidden one of another kind.
    pub fn window() -> Option<HWND> {
        unsafe {
            let w = GetConsoleWindow();
            let mut name = [0u16; 32];
            let n = if w.is_null() { 0 } else { GetClassNameW(w, name.as_mut_ptr(), name.len() as i32) };
            let classic = String::from_utf16_lossy(&name[..n.max(0) as usize]) == "ConsoleWindowClass";
            (classic && IsWindowVisible(w) != 0).then_some(w)
        }
    }

    /// The size of a character in the console window.
    pub fn cell() -> Option<(i32, i32)> {
        let w = window()?;
        unsafe {
            // Real pixels, also where Windows enlarges programs that know nothing of large screens.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut r: RECT = std::mem::zeroed();
            let mut s: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetClientRect(w, &mut r) == 0 || GetConsoleScreenBufferInfo(h, &mut s) == 0 {
                return None;
            }
            let mut f: CONSOLE_FONT_INFO = std::mem::zeroed();
            let known = GetCurrentConsoleFont(h, 0, &mut f) != 0;
            let dpi = GetDpiForWindow(w).max(96) as i32;
            let one = |pixels: i32, count: i32, font: i16| super::fit(pixels, count, known.then_some(font as i32), dpi);
            let (cols, rows) = (s.srWindow.Right - s.srWindow.Left + 1, s.srWindow.Bottom - s.srWindow.Top + 1);
            Some((one(r.right, cols as i32, f.dwFontSize.X)?, one(r.bottom, rows as i32, f.dwFontSize.Y)?))
        }
    }

    pub fn redraw() {
        if let Some(w) = window() {
            unsafe { InvalidateRect(w, null(), 0) };
        }
    }

    /// `at`: column, line, and width in characters. Cells that are not `open` belong to something above the picture.
    pub fn paint(px: &[u32], w: usize, h: usize, at: (i32, i32, i32), cell: (i32, i32), open: &[bool]) {
        let Some(win) = window() else { return };
        unsafe {
            if IsIconic(win) != 0 {
                return;
            }
            let dc = GetDC(win);
            if dc.is_null() {
                return;
            }
            let old = SaveDC(dc);
            let (x, y) = (at.0 * cell.0, at.1 * cell.1);
            for (i, line) in open.chunks(at.2.max(1) as usize).enumerate() {
                let mut from = 0;
                for run in line.chunk_by(|a, b| a == b) {
                    let to = from + run.len() as i32;
                    if !run[0] {
                        let top = y + i as i32 * cell.1;
                        ExcludeClipRect(dc, x + from * cell.0, top, x + to * cell.0, top + cell.1);
                    }
                    from = to;
                }
            }
            let mut b: BITMAPINFO = std::mem::zeroed();
            b.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative: the first line is at the top.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            SetDIBitsToDevice(dc, x, y, w as u32, h as u32, 0, 0, 0, h as u32, px.as_ptr().cast(), &b, DIB_RGB_COLORS);
            RestoreDC(dc, old);
            ReleaseDC(win, dc);
        }
    }
}

/// The size of a character: `pixels` of the window for `count` of them, and a rest at the edge. The
/// size of the font decides if it fits, as it is or enlarged for the screen.
#[cfg(any(windows, test))]
fn fit(pixels: i32, count: i32, font: Option<i32>, dpi: i32) -> Option<i32> {
    if count < 1 || pixels < count {
        return None;
    }
    let sizes = font.map(|f| [(f * dpi + 48) / 96, f]);
    let good = |f: &i32| *f > 0 && pixels / f == count;
    Some(sizes.and_then(|s| s.into_iter().find(good)).unwrap_or(pixels / count))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws a Sixel picture as a terminal does.
    fn decode(s: &str) -> (Vec<[i32; 3]>, usize, usize) {
        let s = s.strip_prefix("\x1bP0;1;0q\"1;1;").unwrap().strip_suffix("\x1b\\").unwrap();
        let at = s.find('#').unwrap();
        let (w, h) = s[..at].split_once(';').unwrap();
        let (w, h): (usize, usize) = (w.parse().unwrap(), h.parse().unwrap());
        let mut px = vec![[-1; 3]; w * h];
        let mut table = HashMap::new();
        let (mut x, mut y, mut color, mut times) = (0, 0, 0, 1);
        let b = s.as_bytes();
        let mut i = at;
        while i < b.len() {
            let c = b[i];
            i += 1;
            let end = i + b[i..].iter().take_while(|c| c.is_ascii_digit() || **c == b';').count();
            match c {
                b'#' | b'!' => {
                    let n: Vec<i32> = s[i..end].split(';').map(|n| n.parse().unwrap()).collect();
                    i = end;
                    if c == b'!' {
                        times = n[0] as usize;
                    } else {
                        color = n[0];
                        if n.len() > 1 {
                            table.insert(color, [n[2], n[3], n[4]].map(|v| v * 255 / 100));
                        }
                    }
                }
                b'$' => x = 0,
                b'-' => (x, y) = (0, y + 6),
                _ => {
                    for _ in 0..std::mem::replace(&mut times, 1) {
                        for k in (0..6).filter(|k| (c - b'?') >> k & 1 == 1) {
                            px[(y + k) * w + x] = table[&color];
                        }
                        x += 1;
                    }
                }
            }
        }
        (px, w, h)
    }

    #[test]
    fn sixel_shows_the_picture() {
        let (w, h) = (131, 80);
        let px: Vec<u32> = (0..w * h).map(|i| ((i % w * 255 / w) << 16 | (i / w * 255 / h) << 8 | 77) as u32).collect();
        let mut s = vec![];
        sixel(&mut s, &px, w, h).unwrap();
        let (got, gw, gh) = decode(std::str::from_utf8(&s).unwrap());
        assert_eq!((gw, gh), (w, h));
        // The mean of a small square is right, although there are only 256 colours.
        for (x, y) in [(0, 0), (60, 40), (120, 70)] {
            let sum = |of: &dyn Fn(usize) -> [i32; 3]| {
                let mut n = [0; 3];
                for c in (0..64).map(|i| of((y + i / 8) * w + x + i % 8)) {
                    n.iter_mut().zip(c).for_each(|(n, c)| *n += c);
                }
                n
            };
            for (a, b) in sum(&|i| rgb(px[i])).into_iter().zip(sum(&|i| got[i])) {
                assert!((a - b).abs() < 7 * 64, "{x} {y}: {a} {b}");
            }
        }
        // Few colours stay as they are.
        let px = [0xFF0000, 0xFF, 0xFFFFFF, 0, 0xFF00, 0xFF00];
        let mut s = vec![];
        sixel(&mut s, &px, 3, 2).unwrap();
        let (got, ..) = decode(std::str::from_utf8(&s).unwrap());
        assert_eq!(got, px.map(rgb));
    }

    #[test]
    fn answers_of_terminals() {
        assert_eq!(understand(b"\x1b[6;20;10t"), None);
        let a = understand(b"\x1b[6;20;10t\x1b[?61;4;6;7;14;21;22;23;24;28;32;42c").unwrap();
        assert_eq!(a, Answer { sixel: true, kitty: false, cell: Some((10, 20)) });
        assert_eq!(understand(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;c"), Some(Answer { kitty: true, ..Answer::default() }));
        // 64 is the kind of the terminal, 14 something else.
        assert_eq!(understand(b"\x1b[?4;14;64c"), Some(Answer::default()));
    }

    #[test]
    fn size_of_a_character() {
        assert_eq!(fit(1488, 186, Some(8), 96), Some(8));
        // A maximized window has a rest that is larger than the number of lines.
        assert_eq!(fit(1039, 25, Some(40), 96), Some(40));
        // The font is told without the enlargement.
        assert_eq!(fit(1200, 100, Some(8), 144), Some(12));
        assert_eq!(fit(1000, 25, None, 96), Some(40));
        assert_eq!(fit(0, 25, None, 96), None);
    }
}
