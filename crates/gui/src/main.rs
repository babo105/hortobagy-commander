//! Hortobágy Commander in its own window: the same character screen as in the terminal, drawn with bitmap fonts.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod font;

use font::{Font, HEIGHTS};
use hc_core::app::{App, Request};
use hc_core::NAME;
use hc_core::cell::{Buf, PICTURE};
use hc_core::picture::OUTSIDE;
use hc_core::key::{Event, Key, Mouse, K};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

struct View {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
}

struct Gui {
    app: App,
    view: Option<View>,
    font: Font,
    font_i: usize,
    /// Font of the 25 line mode while more lines are shown.
    big: Option<usize>,
    mods: ModifiersState,
    mouse: PhysicalPosition<f64>,
    held: bool,
    wheel: f64,
    blink: Instant,
    shown: Option<(Buf, PhysicalSize<u32>)>,
}

fn pack((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// Paints the screen into a pixel buffer. The leftover border stays black.
fn paint(b: &Buf, f: &Font, px: &mut [u32], w: usize, h: usize, cursor: bool) {
    px.fill(0);
    let (ox, oy) = offset(b, f, w, h);
    let pics: Vec<_> = b
        .pics
        .iter()
        .map(|p| (p.area, p.render(p.area.w as usize * f.w, p.area.h as usize * f.h, 1.0)))
        .collect();
    for cy in 0..b.h as usize {
        for cx in 0..b.w as usize {
            let c = b.get(cx as i32, cy as i32);
            if c.ch == '\0' && cx > 0 {
                continue;
            }
            if let Some((a, pic)) = pics.iter().rfind(|p| c.ch == PICTURE && p.0.has(cx as i32, cy as i32)) {
                let back = pack(c.bg.rgb(&b.colors));
                let (from, row) = ((cx - a.x as usize) * f.w, a.w as usize * f.w);
                for y in 0..f.h.min(h.saturating_sub(oy + cy * f.h)) {
                    let (to, line) = (ox + cx * f.w, (cy - a.y as usize) * f.h + y);
                    let n = f.w.min(w.saturating_sub(to));
                    let part = &pic[line * row + from..][..n];
                    for (o, v) in px[(oy + cy * f.h + y) * w + to..][..n].iter_mut().zip(part) {
                        *o = if *v == OUTSIDE { back } else { *v };
                    }
                }
                continue;
            }
            let wide = cx + 1 < b.w as usize && b.get(cx as i32 + 1, cy as i32).ch == '\0';
            let (fg, bg) = (pack(c.fg.rgb(&b.colors)), pack(c.bg.rgb(&b.colors)));
            let g = f.glyph(c.ch);
            for y in 0..f.h {
                let py = oy + cy * f.h + y;
                if py >= h {
                    break;
                }
                for x in 0..f.w * (1 + wide as usize) {
                    let p = ox + cx * f.w + x;
                    if p < w {
                        // The font has no double width characters; a wide one shows as one box.
                        let on = c.ch != ' ' && if wide { g(x / 2, y) } else { g(x, y) };
                        px[py * w + p] = if on { fg } else { bg };
                    }
                }
            }
        }
    }
    if let Some((x, y)) = b.cursor.filter(|(x, y)| cursor && *x >= 0 && *y >= 0 && *x < b.w && *y < b.h) {
        let fg = pack(b.get(x, y).fg.rgb(&b.colors));
        for py in f.h - (f.h / 8).max(2)..f.h {
            for p in 0..f.w {
                let i = (oy + y as usize * f.h + py) * w + ox + x as usize * f.w + p;
                if let Some(v) = px.get_mut(i) {
                    *v = fg;
                }
            }
        }
    }
}

fn offset(b: &Buf, f: &Font, w: usize, h: usize) -> (usize, usize) {
    (w.saturating_sub(b.w as usize * f.w) / 2, h.saturating_sub(b.h as usize * f.h) / 2)
}

impl Gui {
    fn grid(&self, s: PhysicalSize<u32>) -> (i32, i32) {
        (((s.width as usize / self.font.w).max(1)) as i32, ((s.height as usize / self.font.h).max(1)) as i32)
    }

    fn redraw(&mut self) {
        let Some(v) = &self.view else { return };
        let size = v.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        let (gw, gh) = self.grid(size);
        let mut b = self.app.draw(gw, gh);
        if self.blink.elapsed().as_millis() / 400 % 2 == 1 {
            b.cursor = None;
        }
        // Nothing changed: no painting, so an idle window costs no power.
        if self.shown.as_ref().is_some_and(|s| s.0 == b && s.1 == size) {
            return;
        }
        let v = self.view.as_mut().unwrap();
        let ok = v.surface.resize(w, h).is_ok();
        if let (true, Ok(mut px)) = (ok, v.surface.buffer_mut()) {
            paint(&b, &self.font, &mut px, size.width as usize, size.height as usize, true);
            if px.present().is_ok() {
                self.shown = Some((b, size));
            }
        }
    }

    fn set_font(&mut self, i: usize) {
        self.font_i = i;
        self.font = Font::new(i);
        self.app.cell = (self.font.w as i32, self.font.h as i32);
        self.shown = None;
    }

    fn event(&mut self, e: Event) {
        self.blink = Instant::now();
        self.app.event(e);
        if let Some(v) = &self.view {
            v.window.request_redraw();
        }
    }

    fn requests(&mut self, el: &ActiveEventLoop) {
        for r in std::mem::take(&mut self.app.requests) {
            let Some(v) = &self.view else { return };
            match r {
                Request::Quit => el.exit(),
                Request::FullScreen => {
                    let full = v.window.fullscreen().is_some();
                    v.window.set_fullscreen((!full).then_some(Fullscreen::Borderless(None)));
                }
                Request::Lines => match self.big.take() {
                    Some(i) => self.set_font(i),
                    None => {
                        self.big = Some(self.font_i);
                        let half = HEIGHTS[self.font_i] / 2;
                        let i = HEIGHTS.iter().rposition(|h| *h <= half.max(12)).unwrap_or(0);
                        self.set_font(i);
                    }
                },
            }
            self.shown = None;
            if let Some(v) = &self.view {
                v.window.request_redraw();
            }
        }
    }

    fn key(&mut self, e: KeyEvent) {
        let (c, a, s) = (self.mods.control_key(), self.mods.alt_key(), self.mods.shift_key());
        // Command works as the usual editing key on a Mac: Cmd-C, Cmd-V, Cmd-X, Cmd-A, Cmd-Z.
        let c = c || (cfg!(target_os = "macos") && self.mods.super_key());
        let pad = e.location == KeyLocation::Numpad;
        let k = match &e.logical_key {
            WKey::Named(n) => match n {
                NamedKey::Enter => K::Enter,
                NamedKey::Escape => K::Esc,
                NamedKey::Tab => K::Tab,
                NamedKey::Backspace => K::Backspace,
                NamedKey::Delete => K::Del,
                NamedKey::Insert => K::Ins,
                NamedKey::Home => K::Home,
                NamedKey::End => K::End,
                NamedKey::PageUp => K::PgUp,
                NamedKey::PageDown => K::PgDn,
                NamedKey::ArrowUp => K::Up,
                NamedKey::ArrowDown => K::Down,
                NamedKey::ArrowLeft => K::Left,
                NamedKey::ArrowRight => K::Right,
                NamedKey::Space => K::Char(' '),
                NamedKey::F1 => K::F(1),
                NamedKey::F2 => K::F(2),
                NamedKey::F3 => K::F(3),
                NamedKey::F4 => K::F(4),
                NamedKey::F5 => K::F(5),
                NamedKey::F6 => K::F(6),
                NamedKey::F7 => K::F(7),
                NamedKey::F8 => K::F(8),
                NamedKey::F9 => K::F(9),
                NamedKey::F10 => K::F(10),
                NamedKey::F11 => K::F(11),
                NamedKey::F12 => K::F(12),
                _ => return,
            },
            WKey::Character(t) => match (&t[..], pad) {
                ("+", true) => K::GreyPlus,
                ("-", true) => K::GreyMinus,
                ("*", true) => K::GreyStar,
                (t, _) => match t.chars().next() {
                    Some(ch) => {
                        // Alt-letters and Ctrl-letters go by the letter; anything longer is typed as text.
                        if !c && !a && t.chars().count() > 1 {
                            return self.event(Event::Paste(t.to_string()));
                        }
                        // Ctrl-\ also by its place, for layouts where `\` needs AltGr.
                        let back = c && !a && e.physical_key == PhysicalKey::Code(KeyCode::Backslash);
                        K::Char(if back && !ch.is_ascii_alphanumeric() { '\\' } else { ch })
                    }
                    None => return,
                },
            },
            WKey::Dead(Some(ch)) if c || a => K::Char(*ch),
            _ => return,
        };
        // Text typed with AltGr or Option arrives as a finished character.
        let shift = s && (!matches!(k, K::Char(_)) || c);
        self.event(Event::Key(Key::new(k, c, a, shift)));
    }

    fn mouse_event(&mut self, m: Mouse) {
        let Some(v) = &self.view else { return };
        let size = v.window.inner_size();
        let (gw, gh) = self.grid(size);
        let (ox, oy) = (
            (size.width as i32 - gw * self.font.w as i32).max(0) / 2,
            (size.height as i32 - gh * self.font.h as i32).max(0) / 2,
        );
        let x = (self.mouse.x as i32 - ox).div_euclid(self.font.w as i32).clamp(0, gw - 1);
        let y = (self.mouse.y as i32 - oy).div_euclid(self.font.h as i32).clamp(0, gh - 1);
        self.event(Event::Mouse(m, x, y));
    }
}

impl ApplicationHandler for Gui {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        // The largest font with which 80x25 characters fill about two thirds of the monitor.
        let mon = el.primary_monitor().or_else(|| el.available_monitors().next()).map(|m| m.size());
        let mon = mon.filter(|m| m.width > 0).unwrap_or(PhysicalSize::new(1280, 800));
        let fits = |i: &usize| {
            let f = Font::new(*i);
            f.w * 80 * 3 <= mon.width as usize * 2 && f.h * 25 * 3 <= mon.height as usize * 2
        };
        let i = (0..HEIGHTS.len()).rev().find(fits).unwrap_or(0);
        self.set_font(i);
        let (w, h) = (self.font.w as u32, self.font.h as u32);
        let attrs = Window::default_attributes()
            .with_title(NAME)
            .with_inner_size(PhysicalSize::new(w * 80, h * 25))
            .with_min_inner_size(PhysicalSize::new(w * 40, h * 12));
        // The left Option key is Alt; the right one still types the characters of the layout.
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS};
            attrs.with_option_as_alt(OptionAsAlt::OnlyLeft)
        };
        let made = el.create_window(attrs).map_err(|e| e.to_string()).and_then(|w| {
            let window = Rc::new(w);
            let ctx = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
            let surface = softbuffer::Surface::new(&ctx, window.clone()).map_err(|e| e.to_string())?;
            Ok(View { window, surface })
        });
        match made {
            Ok(v) => {
                v.window.request_redraw();
                self.view = Some(v);
            }
            Err(e) => {
                eprintln!("hc-gui: {e}");
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        match e {
            WindowEvent::CloseRequested => {
                self.app.close_request();
                self.event(Event::Mods(false, false, false));
            }
            WindowEvent::RedrawRequested => {
                // The system may have lost the picture.
                self.shown = None;
                self.redraw();
            }
            WindowEvent::Resized(s) => {
                let (w, h) = self.grid(s);
                self.event(Event::Resize(w, h));
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                let s = self.mods;
                self.event(Event::Mods(s.control_key(), s.alt_key(), s.shift_key()));
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                self.key(event);
            }
            WindowEvent::Focused(true) => self.event(Event::Focus),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = position;
                if self.held {
                    self.mouse_event(Mouse::Drag);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let m = match (state, button) {
                    (ElementState::Released, _) => Mouse::Up,
                    (_, MouseButton::Left) => Mouse::Left,
                    (_, MouseButton::Right) => Mouse::Right,
                    _ => return,
                };
                self.held = m != Mouse::Up;
                self.mouse_event(m);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.wheel += match delta {
                    MouseScrollDelta::LineDelta(_, y) => y as f64,
                    MouseScrollDelta::PixelDelta(p) => p.y / (self.font.h as f64 * 3.0),
                };
                while self.wheel.abs() >= 1.0 {
                    let up = self.wheel > 0.0;
                    self.wheel -= if up { 1.0 } else { -1.0 };
                    self.mouse_event(if up { Mouse::WheelUp } else { Mouse::WheelDown });
                }
            }
            WindowEvent::DroppedFile(p) => {
                self.event(Event::Paste(hc_core::platform::quote(&p.to_string_lossy())));
            }
            _ => {}
        }
        self.requests(el);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.app.tick();
        self.redraw();
        self.requests(el);
        let wait = if self.app.busy() { 15 } else { 200 };
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(wait)));
    }
}

fn main() {
    let app = App::new(std::env::args_os().nth(1).map(Into::into));
    let el = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("hc-gui: {e}");
            std::process::exit(1);
        }
    };
    let mut g = Gui {
        app,
        view: None,
        font: Font::new(2),
        font_i: 2,
        big: None,
        mods: ModifiersState::empty(),
        mouse: PhysicalPosition::new(0.0, 0.0),
        held: false,
        wheel: 0.0,
        blink: Instant::now(),
        shown: None,
    };
    if let Err(e) = el.run_app(&mut g) {
        eprintln!("hc-gui: {e}");
        std::process::exit(1);
    }
}
