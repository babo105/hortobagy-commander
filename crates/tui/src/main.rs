//! Hortobágy Commander for the terminal: shows the core's character screen and passes keys on.
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
    EnableMouseCapture, KeyCode, KeyEventKind, KeyEventState, KeyModifiers, KeyboardEnhancementFlags, MouseButton,
    MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{self, BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{cursor, execute, queue, style};
use hc_core::app::{App, Request};
use hc_core::{NAME, VERSION};
use hc_core::cell::{Buf, Color, Palette, PICTURE};
use hc_core::key::{Event, Key, Mouse, K};
use std::io::{self, Write};
use std::time::{Duration, Instant};

mod graphics;
use graphics::{Graphics, Way};

fn key(k: event::KeyEvent) -> Option<Key> {
    let (c, a, s) = (
        k.modifiers.contains(KeyModifiers::CONTROL),
        k.modifiers.contains(KeyModifiers::ALT),
        k.modifiers.contains(KeyModifiers::SHIFT),
    );
    let pad = k.state.contains(KeyEventState::KEYPAD);
    let code = match k.code {
        KeyCode::Char('+') if pad => K::GreyPlus,
        KeyCode::Char('-') if pad => K::GreyMinus,
        KeyCode::Char('*') if pad => K::GreyStar,
        // The shift of a character is already in the character.
        KeyCode::Char(ch) => {
            let shift = s && c && ch.is_ascii_alphabetic();
            return Some(Key::new(K::Char(ch), c, a, shift));
        }
        KeyCode::F(n) => K::F(n),
        KeyCode::Enter => K::Enter,
        KeyCode::Esc => K::Esc,
        KeyCode::Tab => K::Tab,
        KeyCode::BackTab => return Some(Key::new(K::Tab, c, a, true)),
        KeyCode::Backspace => K::Backspace,
        KeyCode::Delete => K::Del,
        KeyCode::Insert => K::Ins,
        KeyCode::Home => K::Home,
        KeyCode::End => K::End,
        KeyCode::PageUp => K::PgUp,
        KeyCode::PageDown => K::PgDn,
        KeyCode::Up => K::Up,
        KeyCode::Down => K::Down,
        KeyCode::Left => K::Left,
        KeyCode::Right => K::Right,
        _ => return None,
    };
    Some(Key::new(code, c, a, s))
}

/// State of Ctrl, Alt and Shift. Terminals do not report these keys alone, so the system is asked.
#[cfg(windows)]
fn modifiers() -> (bool, bool, bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
    let down = |k: u16| unsafe { GetAsyncKeyState(k as i32) } < 0;
    (down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT))
}
#[cfg(target_os = "macos")]
fn modifiers() -> (bool, bool, bool) {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }
    // 0: kCGEventSourceStateCombinedSessionState
    let f = unsafe { CGEventSourceFlagsState(0) };
    (f & 0x40000 != 0, f & 0x80000 != 0, f & 0x20000 != 0)
}
#[cfg(not(any(windows, target_os = "macos")))]
fn modifiers() -> (bool, bool, bool) {
    (false, false, false)
}

fn convert(e: event::Event) -> Option<Event> {
    Some(match e {
        event::Event::Key(k) if k.kind != KeyEventKind::Release => Event::Key(key(k)?),
        event::Event::Mouse(m) => {
            let kind = match m.kind {
                MouseEventKind::Down(MouseButton::Left) => Mouse::Left,
                MouseEventKind::Down(MouseButton::Right) => Mouse::Right,
                MouseEventKind::Drag(_) => Mouse::Drag,
                MouseEventKind::Up(_) => Mouse::Up,
                MouseEventKind::ScrollUp => Mouse::WheelUp,
                MouseEventKind::ScrollDown => Mouse::WheelDown,
                _ => return None,
            };
            Event::Mouse(kind, m.column as i32, m.row as i32)
        }
        event::Event::Resize(w, h) => Event::Resize(w as i32, h as i32),
        event::Event::Paste(s) => Event::Paste(s),
        event::Event::FocusGained => Event::Focus,
        _ => return None,
    })
}

struct Screen {
    out: io::BufWriter<io::Stdout>,
    old: Option<Buf>,
    truecolor: bool,
    enhanced: bool,
    graphics: Graphics,
    /// When the screen was written last.
    written: Instant,
}

/// Nearest colour of the 6x6x6 cube or the grey ramp, for terminals without 24 bit colour.
fn ansi256((r, g, b): (u8, u8, u8)) -> u8 {
    if r == g && g == b && r > 4 && r < 247 {
        return 232 + ((r as u16 - 5) / 10).min(23) as u8;
    }
    let q = |v: u8| if v < 48 { 0 } else if v < 115 { 1 } else { (v - 35) / 40 };
    16 + 36 * q(r) + 6 * q(g) + q(b)
}

impl Screen {
    fn new() -> io::Result<Screen> {
        // Exact VGA colours, not the terminal's own theme.
        let truecolor = cfg!(windows)
            || std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit");
        terminal::enable_raw_mode()?;
        let mut out = io::BufWriter::with_capacity(1 << 16, io::stdout());
        execute!(out, EnterAlternateScreen)?;
        let graphics = Graphics::new(&mut out);
        let mut s = Screen { out, old: None, truecolor, enhanced: false, graphics, written: Instant::now() };
        execute!(s.out, EnableMouseCapture, EnableBracketedPaste, EnableFocusChange)?;
        // Lets Ctrl-Enter and similar keys through where the terminal can do it.
        if !cfg!(windows) && terminal::supports_keyboard_enhancement().unwrap_or(false) {
            execute!(s.out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
            s.enhanced = true;
        }
        Ok(s)
    }

    fn color(&self, c: Color, colors: &Palette) -> style::Color {
        let (r, g, b) = c.rgb(colors);
        if self.truecolor { style::Color::Rgb { r, g, b } } else { style::Color::AnsiValue(ansi256((r, g, b))) }
    }

    fn show(&mut self, mut b: Buf) -> io::Result<()> {
        if self.old.is_none() {
            self.graphics.forget();
        }
        let pictures = self.graphics.prepare(&mut b);
        if !pictures && self.old.as_ref() == Some(&b) {
            return Ok(());
        }
        let old = self.old.take().filter(|o| (o.w, o.h, o.colors) == (b.w, b.h, b.colors));
        queue!(self.out, BeginSynchronizedUpdate, cursor::Hide)?;
        self.write(&b, old.as_ref(), |_, _| false)?;
        if pictures {
            self.graphics.send(&mut self.out, &b)?;
            // What lies above a picture.
            let cells = (0..b.w * b.h).map(|i| (i % b.w, i / b.w));
            let above: Vec<bool> = cells.map(|(x, y)| b.get(x, y).ch != PICTURE && self.graphics.covers(x, y)).collect();
            self.write(&b, Some(&b), |x, y| above[(y * b.w + x) as usize])?;
        }
        if let Some((x, y)) = b.cursor.filter(|(x, y)| *x >= 0 && *y >= 0 && *x < b.w && *y < b.h) {
            queue!(self.out, cursor::MoveTo(x as u16, y as u16), cursor::Show)?;
        }
        queue!(self.out, EndSynchronizedUpdate)?;
        self.out.flush()?;
        self.old = Some(b);
        self.written = Instant::now();
        Ok(())
    }

    /// Writes the cells that differ from `old`, and those that `again` tells.
    fn write(&mut self, b: &Buf, old: Option<&Buf>, again: impl Fn(i32, i32) -> bool) -> io::Result<()> {
        let mut at = None;
        let mut colors = None;
        for y in 0..b.h {
            for x in 0..b.w {
                let c = b.get(x, y);
                // Half of a wide character changes together with the other half.
                let same = |x: i32| x >= b.w || (old.is_some_and(|o| o.get(x, y) == b.get(x, y)) && !again(x, y));
                if c.ch == '\0' || (same(x) && same(x + 1)) {
                    continue;
                }
                if at != Some((x, y)) {
                    queue!(self.out, cursor::MoveTo(x as u16, y as u16))?;
                }
                // A Kitty picture is only seen below the default background.
                let clear = c.ch == PICTURE && self.graphics.way == Way::Kitty;
                if colors != Some((c.fg, c.bg, clear)) {
                    let fg = self.color(c.fg, &b.colors);
                    let bg = if clear { style::Color::Reset } else { self.color(c.bg, &b.colors) };
                    queue!(self.out, style::SetColors(style::Colors::new(fg, bg)))?;
                    colors = Some((c.fg, c.bg, clear));
                }
                let ch = if c.ch == PICTURE { ' ' } else { c.ch };
                write!(self.out, "{ch}")?;
                let w = if x + 1 < b.w && b.get(x + 1, y).ch == '\0' { 2 } else { 1 };
                // Not every terminal agrees on the width of unusual characters: position again after them.
                at = (ch.is_ascii() || ('\u{a0}'..='\u{17f}').contains(&ch) || ('\u{2500}'..='\u{259f}').contains(&ch))
                    .then_some((x + w, y))
                    .filter(|p| p.0 < b.w);
            }
        }
        Ok(())
    }
}

fn restore(enhanced: bool) {
    let mut out = io::stdout();
    if enhanced {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        style::ResetColor,
        DisableFocusChange,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    );
    let _ = terminal::disable_raw_mode();
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore(self.enhanced);
    }
}

fn run(app: &mut App) -> io::Result<()> {
    let mut screen = Screen::new()?;
    let mut size = terminal::size()?;
    app.cell = screen.graphics.cell;
    hc_core::document::ONLY_TEXT.store(matches!(screen.graphics.way, graphics::Way::Blocks(_)), std::sync::atomic::Ordering::Relaxed);
    let mut dirty = true;
    let mut mods = (false, false, false);
    let asks = cfg!(any(windows, target_os = "macos"));
    loop {
        if std::mem::take(&mut dirty) {
            screen.show(app.draw(size.0 as i32, size.1 as i32))?;
        }
        // The classic console paints its text a moment later, over the pictures.
        if screen.graphics.paints() {
            screen.graphics.paint();
            // Its font can change without any message.
            screen.graphics.measure();
            dirty = app.cell != screen.graphics.cell;
            app.cell = screen.graphics.cell;
        }
        let fresh = screen.graphics.paints() && screen.written.elapsed() < Duration::from_millis(200);
        let wait = if app.busy() || fresh { 15 } else if asks { 60 } else { 500 };
        if event::poll(Duration::from_millis(wait))? {
            // Take everything that is waiting, so that a held key never lags behind the drawing.
            loop {
                let e = event::read()?;
                if let event::Event::Resize(w, h) = e {
                    size = (w, h);
                    screen.old = None;
                    screen.graphics.measure();
                    app.cell = screen.graphics.cell;
                    execute!(screen.out, terminal::Clear(terminal::ClearType::All))?;
                }
                if let Some(e) = convert(e) {
                    app.event(e);
                    dirty = true;
                }
                if !app.requests.is_empty() || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        let now = modifiers();
        if now != mods {
            mods = now;
            app.event(Event::Mods(now.0, now.1, now.2));
            dirty = true;
        }
        dirty |= app.tick();
        if app.requests.drain(..).any(|r| r == Request::Quit) {
            return Ok(());
        }
    }
}

fn main() {
    let arg = std::env::args_os().nth(1);
    match arg.as_ref().and_then(|a| a.to_str()) {
        Some("--version" | "-V") => return println!("{NAME} {VERSION}\nCopyright (C) 2026 babo105 and contributors. License GPLv3+; no warranty."),
        Some("--help" | "-h") => return println!("hc [directory]\n\nA two panel file manager. Press F1 inside for the keys."),
        _ => {}
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        restore(false);
        hook(i);
    }));
    let mut app = App::new(arg.map(Into::into));
    if let Err(e) = run(&mut app) {
        eprintln!("hc: {e}");
        std::process::exit(1);
    }
}
