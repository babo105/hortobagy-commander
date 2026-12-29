//! Shows PDF files: the pages as drawings, and their text.
//! The hard work is done by hayro, by Laurenz Stampfl.
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::hayro_syntax::object::Dict;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask,
    TransformExt, font::{Glyph, GlyphRun}, interpret_page,
};
use hayro_svg::{RenderCache, SvgRenderSettings, convert};
use hc_plugin::{fail, write};
use kit::Out;
use kurbo::{BezPath, Point, Rect};
use std::cell::OnceCell;

hc_plugin::plugin!("name=PDF documents\nviews=*.pdf\npages=*.pdf\n");

struct Open {
    pdf: &'static Pdf,
    cache: RenderCache<'static>,
}

/// The plugin works on one file as long as it lives.
fn open() -> &'static Open {
    struct Once(OnceCell<Open>);
    // There are no threads in a plugin.
    unsafe impl Sync for Once {}
    static OPEN: Once = Once(OnceCell::new());
    OPEN.0.get_or_init(|| {
        use hayro_interpret::hayro_syntax::{DecryptionError, LoadPdfError};
        let pdf = Pdf::new(kit::whole()).unwrap_or_else(|e| match e {
            LoadPdfError::Decryption(DecryptionError::PasswordProtected) => fail("The document is protected with a password"),
            LoadPdfError::Decryption(_) => fail("The encryption of this document is not known here"),
            _ => fail("This is not a PDF document, or it is damaged"),
        });
        Open { pdf: Box::leak(Box::new(pdf)), cache: RenderCache::new() }
    })
}

#[unsafe(no_mangle)]
extern "C" fn hc_pages() {
    write("\n".repeat(open().pdf.pages().len()));
}

#[unsafe(no_mangle)]
extern "C" fn hc_page(i: u32) {
    let o = open();
    let Some(page) = o.pdf.pages().get(i as usize) else { fail("There is no such page") };
    let paper = SvgRenderSettings { bg_color: [255; 4] };
    write(convert(page, &o.cache, &InterpreterSettings::default(), &paper));
}

#[unsafe(no_mangle)]
extern "C" fn hc_view() {
    let pages = open().pdf.pages();
    let cache = InterpreterCache::new();
    let mut out = Out::default();
    for (i, page) in pages.iter().enumerate() {
        let text = text(page, &cache);
        if pages.len() > 1 && !text.trim().is_empty() {
            out.line("");
            out.line(&format!("── {} / {} ──", i + 1, pages.len()));
            out.line("");
        }
        text.lines().for_each(|l| out.line(l));
    }
    out.end("The document has no text, only pictures. A scanned paper looks like this.\n");
}

fn text<'a>(page: &'a Page<'a>, cache: &InterpreterCache<'a>) -> String {
    let all = Rect::new(0.0, 0.0, 1.0, 1.0);
    let place = page.initial_transform(true).to_kurbo();
    let mut c = Context::new(place, all, cache, page.xref(), InterpreterSettings::default());
    let mut t = Letters::default();
    interpret_page(page, &mut c, &mut t);
    t.out
}

/// Puts the letters together again: a page only knows where each of them stands. They are taken in the order
/// of the file, which nearly always is the order for reading, also with columns.
#[derive(Default)]
struct Letters {
    out: String,
    /// Where the next letter of the same word would begin, and its height.
    next: Option<(f64, f64, f64)>,
}

impl Device<'_> for Letters {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        for g in run.glyphs() {
            let Some(text) = g.as_unicode() else { continue };
            let t = props.transform * g.transform();
            let at = t * Point::ZERO;
            let height = (t * Point::new(0.0, 1000.0) - at).hypot().max(0.1);
            let wide = match &**g {
                Glyph::Outline(o) => o.advance_width(),
                Glyph::Type3(o) => o.advance_width(),
            };
            let wide = t * Point::new(wide.unwrap_or(500.0) as f64, 0.0) - at;
            if let Some((x, y, h)) = self.next {
                let (gap, down) = (at.x - x, at.y - y);
                let h = h.max(height);
                if down.abs() > h * 0.6 || gap < -h * 2.0 {
                    self.out.push_str(if down > h * 2.0 || down < -h * 2.0 { "\n\n" } else { "\n" });
                } else if gap > h * 0.15 && !self.out.ends_with(' ') {
                    // A wide gap is a table.
                    self.out.push_str(if gap > h * 1.5 { "   " } else { " " });
                }
            }
            match text {
                BfString::Char(c) => self.out.push(c),
                BfString::String(s) => self.out.push_str(&s),
            }
            self.next = Some((at.x + wide.x, at.y, height));
        }
    }
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
    fn begin_marked_content(&mut self, _: &[u8], _: Option<&Dict<'_>>) {}
}
