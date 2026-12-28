//! NC2 core: draws the complete character screen and handles every key.
//! The terminal and the window version only show the buffer and pass events on.
pub mod cell;
pub mod console;
pub mod edit;
pub mod key;
pub mod ops;
pub mod panel;
pub mod platform;
mod pool;
pub mod dialog;
pub mod editor;
pub mod text;
pub mod viewer;
pub mod app;
pub mod config;
pub mod find;
pub mod tree;
mod zipout;
