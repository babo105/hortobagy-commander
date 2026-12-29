//! The core of Hortobágy Commander: draws the complete character screen and handles every key.
//! The terminal and the window version only show the buffer and pass events on.

pub const NAME: &str = "Hortobágy Commander";
/// Shown to the user and used as the release tag. Cargo needs three numbers, so 1.0a is 1.0.0
/// there and 1.0d is 1.0.3.
pub const VERSION: &str = "1.0d";

mod brake;
pub mod cell;
pub mod console;
pub mod edit;
mod hexedit;
mod jobs;
pub mod key;
pub mod ops;
pub mod panel;
pub mod platform;
mod music;
mod peek;
pub mod picture;
mod plugin;
mod pool;
pub mod dialog;
mod diff;
pub mod document;
pub mod editor;
mod remote;
mod rename;
mod safe;
mod secret;
#[cfg(test)]
mod sftp_server;
mod ssh;
mod syncview;
mod syntax;
pub mod text;
pub mod theme;
mod viewer;
pub mod app;
pub mod config;
pub mod find;
pub mod tree;
mod vfs;
mod window;
mod zipout;

#[cfg(test)]
mod tests {
    /// 1.0a, 1.0b ... are 1.0.0, 1.0.1 ... for Cargo.
    #[test]
    fn versions_agree() {
        let (numbers, letter) = super::VERSION.split_at(super::VERSION.len() - 1);
        let patch = letter.as_bytes()[0] - b'a';
        assert_eq!(format!("{numbers}.{patch}"), env!("CARGO_PKG_VERSION"));
    }
}
