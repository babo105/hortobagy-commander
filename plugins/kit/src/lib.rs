//! What the document plugins have in common: the containers of the formats, XML, and old character sets.
pub mod bytes;
pub mod cfb;
pub mod charset;
pub mod font;
pub mod svg;
pub mod xml;
pub mod zip;

/// Larger files would not fit into the memory of a plugin together with what is made of them.
pub const LIMIT: u64 = 400 << 20;

/// The whole file.
pub fn whole() -> Vec<u8> {
    if hc_plugin::size() > LIMIT {
        hc_plugin::fail("The file is too large for this plugin (400 MB)");
    }
    hc_plugin::read(0, LIMIT as usize)
}

/// Collects the output, so that not every word is a call to the program.
#[derive(Default)]
pub struct Out {
    text: String,
    /// Empty lines at the end.
    empty: usize,
    any: bool,
}

impl Out {
    pub fn add(&mut self, s: &str) {
        self.text.push_str(s);
        if self.text.len() > 1 << 15 {
            hc_plugin::write(&self.text);
            self.text.clear();
        }
    }

    /// A line without the blanks at its end. More than one empty line in a row is left out.
    pub fn line(&mut self, s: &str) {
        let s = s.trim_end();
        if s.is_empty() {
            self.empty += 1;
            return;
        }
        if self.any && self.empty > 0 {
            self.add("\n");
        }
        (self.empty, self.any) = (0, true);
        self.add(s);
        self.add("\n");
    }

    /// `nothing`: what to say if there was no text at all.
    pub fn end(self, nothing: &str) {
        hc_plugin::write(if self.any { &self.text } else { nothing });
    }
}
