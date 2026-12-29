//! Writes a page as a drawing. A unit is a point, 1/72 inch, and letters usually have the size 11.
use crate::font::Family;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub family: Family,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: u32,
}

impl Default for Style {
    fn default() -> Style {
        Style { family: Family::Sans, size: 11.0, bold: false, italic: false, underline: false, strike: false, color: 0 }
    }
}

#[derive(Default)]
pub struct Svg(String);

/// Short numbers, as there are very many of them.
fn n(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(' '),
            // XML cannot hold these.
            '\0'..=' ' if c != ' ' => {}
            '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

impl Svg {
    /// `at`: where the line of the letters begins.
    pub fn text(&mut self, x: f64, y: f64, s: &str, t: &Style) {
        if s.trim().is_empty() {
            return;
        }
        let o = &mut self.0;
        let _ = write!(o, r#"<text x="{}" y="{}" font-size="{}""#, n(x), n(y), n(t.size));
        if t.family != Family::Sans {
            let _ = write!(o, r#" font-family="{}""#, t.family.css());
        }
        if t.bold {
            o.push_str(r#" font-weight="bold""#);
        }
        if t.italic {
            o.push_str(r#" font-style="italic""#);
        }
        if t.color != 0 {
            let _ = write!(o, r##" fill="#{:06x}""##, t.color & 0xFF_FFFF);
        }
        let _ = writeln!(o, ">{}</text>", safe(s));
    }

    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, color: u32) {
        let _ = writeln!(self.0, r##"<path d="M{} {}h{}v{}h{}z" fill="#{:06x}"/>"##, n(x), n(y), n(w), n(h), n(-w), color & 0xFF_FFFF);
    }

    /// Many lines at once, as the data of a path.
    pub fn lines(&mut self, path: &str, color: u32, wide: f64) {
        if !path.is_empty() {
            let _ = writeln!(self.0, r##"<path d="{path}" stroke="#{:06x}" stroke-width="{}" fill="none"/>"##, color & 0xFF_FFFF, n(wide));
        }
    }

    /// `kind`: the end of the MIME type.
    pub fn image(&mut self, x: f64, y: f64, w: f64, h: f64, kind: &str, data: &[u8]) {
        let _ = write!(
            self.0,
            r#"<image x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none" xlink:href="data:image/{kind};base64,"#,
            n(x),
            n(y),
            n(w),
            n(h)
        );
        base64(data, &mut self.0);
        self.0.push_str("\"/>\n");
    }

    pub fn page(self, w: f64, h: f64) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{}" height="{}" font-family="{}" xml:space="preserve">
{}</svg>"#,
            n(w),
            n(h),
            Family::Sans.css(),
            self.0
        )
    }
}

fn base64(data: &[u8], out: &mut String) {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], c.get(1).copied().unwrap_or(0), c.get(2).copied().unwrap_or(0)];
        let v = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { LETTERS[(v >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
}
