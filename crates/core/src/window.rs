//! What the application needs from a window that handles its own keys.
use crate::cell::{Buf, Palette};
use crate::key::{Key, Mouse};
use std::ffi::OsString;
use std::path::PathBuf;

/// What a window asks for after a key or a click.
pub enum Wish {
    Nothing,
    Close,
    Help,
    Message(String, String),
    /// Theme and own colours to keep.
    Colors(String, Palette),
    /// Old and new names in a directory.
    Rename(PathBuf, Vec<(OsString, OsString)>),
    /// Takes the last renaming back.
    Undo,
}

pub trait Window {
    fn key(&mut self, key: Key) -> Wish;
    fn mouse(&mut self, _m: Mouse, _x: i32, _y: i32) -> Wish {
        Wish::Nothing
    }
    fn draw(&mut self, b: &mut Buf);
    fn paste(&mut self, _s: &str) {}
    /// Called about 30 times a second while `busy`.
    fn tick(&mut self) {}
    fn busy(&self) -> bool {
        false
    }
    /// Covers the whole screen, with a key bar of its own.
    fn full(&self) -> bool {
        false
    }
    /// The whole screen is shown with these colours.
    fn colors(&self) -> Option<Palette> {
        None
    }
}
