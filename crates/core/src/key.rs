//! Input events, independent of the terminal or window system.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum K {
    Char(char),
    F(u8),
    Enter,
    Esc,
    Tab,
    Backspace,
    Del,
    Ins,
    Home,
    End,
    PgUp,
    PgDn,
    Up,
    Down,
    Left,
    Right,
    /// Grey keys of the numeric keypad.
    GreyPlus,
    GreyMinus,
    GreyStar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub k: K,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Key {
    pub fn new(k: K, ctrl: bool, alt: bool, shift: bool) -> Key {
        let mut key = Key { k, ctrl, alt, shift };
        if let K::Char(c) = k {
            if ctrl && alt && !c.is_ascii_alphanumeric() {
                // AltGr on Windows: an ordinary character, e.g. `\` on a Hungarian keyboard.
                key.ctrl = false;
                key.alt = false;
            }
            if key.ctrl {
                key.k = K::Char(c.to_ascii_lowercase());
            }
        }
        key
    }
    pub fn plain(k: K) -> Key {
        Key { k, ctrl: false, alt: false, shift: false }
    }
    pub fn ctrl(k: K) -> Key {
        Key { k, ctrl: true, alt: false, shift: false }
    }
    pub fn alt(k: K) -> Key {
        Key { k, ctrl: false, alt: true, shift: false }
    }
    pub fn shift(k: K) -> Key {
        Key { k, ctrl: false, alt: false, shift: true }
    }
    /// The character this key types, if it types one.
    pub fn typed(&self) -> Option<char> {
        if self.ctrl || self.alt {
            return None;
        }
        match self.k {
            K::Char(c) => Some(c),
            K::GreyPlus => Some('+'),
            K::GreyMinus => Some('-'),
            K::GreyStar => Some('*'),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mouse {
    Left,
    Right,
    Drag,
    Up,
    WheelUp,
    WheelDown,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    Key(Key),
    Mouse(Mouse, i32, i32),
    Resize(i32, i32),
    Paste(String),
    /// Modifier state changed (ctrl, alt, shift); switches the key bar labels.
    Mods(bool, bool, bool),
    /// The window got the focus back: directories are read again.
    Focus,
}
