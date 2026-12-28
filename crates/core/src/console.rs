//! The "DOS screen" behind the panels: runs commands in a pseudo terminal and keeps their output.
use crate::cell::{Buf, Cell, Color};
use crate::key::{Key, K};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// Answers the queries programs send to a terminal; ConPTY waits for the first one at start.
struct Replies(SharedWriter);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(&mut self, s: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, p: &[&[u16]], c: char) {
        let arg = p.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let reply = match (i1, c, arg) {
            (None, 'n', 6) => {
                let (r, c) = s.cursor_position();
                format!("\x1b[{};{}R", r + 1, c + 1)
            }
            (None, 'n', 5) => "\x1b[0n".into(),
            (None, 'c', 0) => "\x1b[?1;2c".into(),
            _ => return,
        };
        send(&self.0, reply.as_bytes());
    }
}

fn send(w: &SharedWriter, b: &[u8]) {
    let mut w = w.lock().unwrap();
    let _ = w.write_all(b).and_then(|()| w.flush());
}

struct Run {
    parser: Arc<Mutex<vt100::Parser<Replies>>>,
    writer: SharedWriter,
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    reader: std::thread::JoinHandle<()>,
    ended: Option<Instant>,
    size: (i32, i32),
}

#[derive(Default)]
pub struct Console {
    /// Finished output, oldest first.
    pub log: Vec<Vec<Cell>>,
    pub scroll: usize,
    run: Option<Run>,
}

const KEEP: usize = 5000;

fn color(c: vt100::Color, default: Color) -> Color {
    const ANSI: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
        vt100::Color::Idx(i @ 0..=15) => Color::Idx(ANSI[(i & 7) as usize] | (i & 8)),
        vt100::Color::Idx(i @ 16..=231) => {
            let i = i - 16;
            let v = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            Color::Rgb(v(i / 36), v(i / 6 % 6), v(i % 6))
        }
        vt100::Color::Idx(i) => {
            let v = 8 + 10 * (i - 232);
            Color::Rgb(v, v, v)
        }
    }
}

fn convert(c: &vt100::Cell) -> Cell {
    let mut fg = color(c.fgcolor(), Color::Idx(7));
    let mut bg = color(c.bgcolor(), Color::Idx(0));
    if c.bold() {
        if let Color::Idx(i @ 0..=7) = fg {
            fg = Color::Idx(i | 8);
        }
    }
    if c.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    let ch = if c.is_wide_continuation() { '\0' } else { c.contents().chars().next().unwrap_or(' ') };
    Cell { ch, fg, bg }
}

fn screen_row(s: &vt100::Screen, r: u16) -> Vec<Cell> {
    (0..s.size().1).filter_map(|c| s.cell(r, c).map(convert)).collect()
}

/// Replaces `%NAME%` the way the DOS command line does; unknown names stay as they are.
#[cfg(any(windows, test))]
fn expand_env(s: &str, cwd: &Path) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        let tail = &rest[i + 1..];
        let found = tail.find('%').and_then(|j| {
            let name = &tail[..j];
            let v = if name.eq_ignore_ascii_case("cd") {
                Some(cwd.to_string_lossy().into_owned())
            } else if name.is_empty() || name.contains(['=', '\0']) {
                None
            } else {
                std::env::var(name).ok()
            };
            v.map(|v| (v, j))
        });
        out.push_str(&rest[..i]);
        match found {
            Some((v, j)) => {
                out.push_str(&v);
                rest = &tail[j + 1..];
            }
            None => {
                out.push('%');
                rest = tail;
            }
        }
    }
    out + rest
}

#[cfg(windows)]
fn command(line: &str, cwd: &Path) -> CommandBuilder {
    // The line travels in a variable, because arguments would be quoted by C rules, not by cmd's.
    let mut c = CommandBuilder::new(std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()));
    c.args(["/D", "/S", "/C", "%NC2_LINE%"]);
    c.env("NC2_LINE", expand_env(line, cwd));
    c
}

#[cfg(not(windows))]
fn command(line: &str, _cwd: &Path) -> CommandBuilder {
    let mut c = CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
    if cfg!(target_os = "macos") {
        // A windowed program gets a bare PATH on macOS; the login shell sets the real one.
        c.arg("-l");
    }
    c.args(["-c", line]);
    c.env("TERM", "xterm-256color");
    c
}

impl Console {
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    pub fn print(&mut self, s: &str, attr: u8) {
        let mut b = Buf::new(crate::cell::width(s).max(1), 1);
        b.text(0, 0, i32::MAX, s, attr);
        self.push(b.cells);
    }

    fn push(&mut self, row: Vec<Cell>) {
        self.log.push(row);
        if self.log.len() > KEEP {
            self.log.drain(..self.log.len() - KEEP);
        }
        self.scroll = 0;
    }

    pub fn start(&mut self, line: &str, cwd: &Path, w: i32, h: i32) -> Result<(), String> {
        let size = PtySize { rows: h as u16, cols: w as u16, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
        let mut cmd = command(line, cwd);
        cmd.cwd(cwd);
        let mut out = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer: SharedWriter = Arc::new(Mutex::new(pair.master.take_writer().map_err(|e| e.to_string())?));
        let parser =
            vt100::Parser::new_with_callbacks(h as u16, w as u16, KEEP, Replies(writer.clone()));
        let parser = Arc::new(Mutex::new(parser));
        let p2 = parser.clone();
        let reader = std::thread::spawn(move || {
            let mut b = [0u8; 16384];
            while let Ok(n) = out.read(&mut b) {
                if n == 0 {
                    break;
                }
                p2.lock().unwrap().process(&b[..n]);
            }
        });
        let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        drop(pair.slave);
        self.run =
            Some(Run { parser, writer, master: Some(pair.master), child, reader, ended: None, size: (w, h) });
        Ok(())
    }

    /// Follows the running command. Returns true once, when it has finished.
    pub fn poll(&mut self) -> bool {
        let Some(r) = &mut self.run else { return false };
        if r.ended.is_none() && !matches!(r.child.try_wait(), Ok(None)) {
            r.ended = Some(Instant::now());
            if cfg!(windows) {
                // Closing the pseudo console flushes it and ends the reader.
                r.master = None;
            }
        }
        let Some(t) = r.ended else { return false };
        // A background process may hold the terminal open for ever.
        if !r.reader.is_finished() && t.elapsed() < Duration::from_millis(300) {
            return false;
        }
        let r = self.run.take().unwrap();
        let mut rows = vec![];
        {
            let mut p = r.parser.lock().unwrap();
            let s = p.screen_mut();
            s.set_scrollback(usize::MAX);
            for off in (1..=s.scrollback()).rev() {
                s.set_scrollback(off);
                rows.push(screen_row(s, 0));
            }
            s.set_scrollback(0);
            if !s.alternate_screen() {
                rows.extend((0..s.size().0).map(|i| screen_row(s, i)));
            }
        }
        while rows.last().is_some_and(|r| r.iter().all(|c| *c == Cell::new(' ', 7))) {
            rows.pop();
        }
        for r in rows {
            self.push(r);
        }
        true
    }

    /// Ends the running command, for leaving the program.
    pub fn kill(&mut self) {
        if let Some(r) = &mut self.run {
            let _ = r.child.kill();
        }
    }

    pub fn key(&self, key: Key) {
        if let Some(r) = &self.run {
            let app = r.parser.lock().unwrap().screen().application_cursor();
            send(&r.writer, &encode(key, app));
        }
    }

    pub fn paste(&self, s: &str) {
        if let Some(r) = &self.run {
            let bracket = r.parser.lock().unwrap().screen().bracketed_paste();
            let s = s.replace("\r\n", "\r").replace('\n', "\r").replace('\x1b', "");
            let s = if bracket { format!("\x1b[200~{s}\x1b[201~") } else { s };
            send(&r.writer, s.as_bytes());
        }
    }

    /// Draws the running command's screen over the whole buffer.
    pub fn draw_running(&mut self, b: &mut Buf) {
        let Some(r) = &mut self.run else { return };
        let mut p = r.parser.lock().unwrap();
        if r.size != (b.w, b.h) {
            r.size = (b.w, b.h);
            p.screen_mut().set_size(b.h as u16, b.w as u16);
            if let Some(m) = &r.master {
                let _ = m.resize(PtySize { rows: b.h as u16, cols: b.w as u16, pixel_width: 0, pixel_height: 0 });
            }
        }
        let s = p.screen();
        for y in 0..b.h {
            for (x, c) in screen_row(s, y as u16).into_iter().enumerate() {
                b.set(x as i32, y, c);
            }
        }
        let (cy, cx) = s.cursor_position();
        b.cursor = (!s.hide_cursor()).then_some((cx as i32, cy as i32));
    }

    /// Draws finished output so that its last line is at row `h - 1`.
    pub fn draw_log(&mut self, b: &mut Buf, h: i32) {
        self.scroll = self.scroll.min(self.log.len().saturating_sub(h.max(0) as usize));
        let end = self.log.len() - self.scroll;
        for y in 0..h {
            let from_end = (h - y) as usize;
            if from_end <= end {
                for (x, c) in self.log[end - from_end].iter().enumerate() {
                    b.set(x as i32, y, *c);
                }
            }
        }
    }
}

/// Translates a key to what an xterm would send.
fn encode(key: Key, app: bool) -> Vec<u8> {
    let m = 1 + key.shift as u8 + 2 * key.alt as u8 + 4 * key.ctrl as u8;
    let csi = |c: char| match m {
        1 if app => format!("\x1bO{c}"),
        1 => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{m}{c}"),
    };
    let tilde = |n: u8| if m == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{m}~") };
    let s = match key.k {
        K::Char(c) if key.ctrl => {
            let b = match c {
                ' ' | '@' => 0,
                'a'..='z' | '[' | '\\' | ']' | '^' | '_' => c as u8 & 31,
                _ => return c.to_string().into_bytes(),
            };
            let mut v = if key.alt { vec![27] } else { vec![] };
            v.push(b);
            return v;
        }
        K::Char(c) => c.to_string(),
        K::GreyPlus => "+".into(),
        K::GreyMinus => "-".into(),
        K::GreyStar => "*".into(),
        K::Enter => "\r".into(),
        K::Esc => "\x1b".into(),
        K::Tab if key.shift => return b"\x1b[Z".to_vec(),
        K::Tab => "\t".into(),
        K::Backspace => "\x7f".into(),
        K::Up => return csi('A').into_bytes(),
        K::Down => return csi('B').into_bytes(),
        K::Right => return csi('C').into_bytes(),
        K::Left => return csi('D').into_bytes(),
        K::Home => return csi('H').into_bytes(),
        K::End => return csi('F').into_bytes(),
        K::Ins => return tilde(2).into_bytes(),
        K::Del => return tilde(3).into_bytes(),
        K::PgUp => return tilde(5).into_bytes(),
        K::PgDn => return tilde(6).into_bytes(),
        K::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            return if m == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{m}{c}") }.into_bytes();
        }
        K::F(n) => return tilde([15, 17, 18, 19, 20, 21, 23, 24][(n.clamp(5, 12) - 5) as usize]).into_bytes(),
    };
    if key.alt { format!("\x1b{s}").into_bytes() } else { s.into_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_dos_variables() {
        std::env::set_var("NC2_T", "val");
        let e = |s: &str| expand_env(s, Path::new("/d"));
        assert_eq!(e("a %NC2_T% 100% %NOPE_X% %cd%"), "a val 100% %NOPE_X% /d");
        assert_eq!(e("for %i in (1) do echo %i %NC2_T%"), "for %i in (1) do echo %i val");
    }

    #[cfg(unix)]
    #[test]
    fn keeps_output() {
        let mut c = Console::default();
        c.start("seq 1 60; printf '\\033[31mred'", Path::new("/"), 40, 10).unwrap();
        let t = Instant::now();
        while !c.poll() {
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(c.log.len(), 61);
        assert_eq!(c.log[60][0], Cell { ch: 'r', fg: Color::Idx(4), bg: Color::Idx(0) });
        assert_eq!(c.log[0][0].ch, '1');
    }

    #[cfg(windows)]
    #[test]
    fn runs_cmd_with_quotes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a b.txt"), "tartalom").unwrap();
        let mut c = Console::default();
        std::env::set_var("NC2_Q", "ertek");
        c.start("type \"a b.txt\" & echo. & echo %NC2_Q%", d.path(), 60, 10).unwrap();
        let t = Instant::now();
        while !c.poll() {
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        let text: Vec<String> = c.log.iter().map(|r| r.iter().map(|c| c.ch).collect::<String>().trim_end().into()).collect();
        assert_eq!(text, ["tartalom", "ertek"]);
    }
}
