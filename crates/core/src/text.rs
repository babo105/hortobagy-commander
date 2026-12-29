//! Character encodings of the viewer and the editor.
use encoding_rs::WINDOWS_1250;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Enc {
    Utf8,
    Cp1250,
    Cp852,
    Cp437,
    Utf16Le,
    Utf16Be,
}

const CP852: &str = "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}";
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn table(e: Enc) -> &'static [char; 128] {
    use std::sync::OnceLock;
    static T: [OnceLock<[char; 128]>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let from = |s: &str| {
        let mut t = ['?'; 128];
        for (i, c) in s.chars().enumerate() {
            t[i] = c;
        }
        t
    };
    match e {
        Enc::Cp852 => T[0].get_or_init(|| from(CP852)),
        Enc::Cp437 => T[1].get_or_init(|| from(CP437)),
        _ => T[2].get_or_init(|| {
            let b: Vec<u8> = (128..=255).collect();
            from(&WINDOWS_1250.decode_without_bom_handling(&b).0)
        }),
    }
}

/// A whole small file as text.
pub fn text(b: &[u8]) -> String {
    let enc = Enc::detect(b, true);
    let (mut at, mut out) = (0, String::new());
    while at < b.len() {
        let (c, n) = enc.decode(&b[at..]);
        out.push(c);
        at += n;
    }
    out.trim_start_matches('\u{feff}').into()
}

impl Enc {
    pub const ALL: [Enc; 6] = [Enc::Utf8, Enc::Cp1250, Enc::Cp852, Enc::Cp437, Enc::Utf16Le, Enc::Utf16Be];

    pub fn name(self) -> &'static str {
        ["UTF-8", "Win-1250", "DOS-852", "DOS-437", "UTF-16LE", "UTF-16BE"][self as usize]
    }
    pub fn next(self) -> Enc {
        Enc::ALL[(self as usize + 1) % 6]
    }
    /// Bytes of one code unit.
    pub fn unit(self) -> usize {
        if matches!(self, Enc::Utf16Le | Enc::Utf16Be) { 2 } else { 1 }
    }
    /// Guesses from a byte order mark or from the content. `whole` tells that `b` is not cut.
    pub fn detect(b: &[u8], whole: bool) -> Enc {
        if b.starts_with(&[0xff, 0xfe]) {
            return Enc::Utf16Le;
        }
        if b.starts_with(&[0xfe, 0xff]) {
            return Enc::Utf16Be;
        }
        match std::str::from_utf8(b) {
            Ok(_) => Enc::Utf8,
            Err(e) if !whole && e.error_len().is_none() => Enc::Utf8,
            Err(_) => Enc::Cp1250,
        }
    }
    /// Decodes the first character of a non-empty slice; returns it with its length in bytes.
    pub fn decode(self, b: &[u8]) -> (char, usize) {
        let c = b[0];
        match self {
            Enc::Utf8 => {
                if c < 128 {
                    return (c as char, 1);
                }
                let n = match c {
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => return ('\u{fffd}', 1),
                };
                match b.get(..n).and_then(|s| std::str::from_utf8(s).ok()) {
                    Some(s) => (s.chars().next().unwrap(), n),
                    None => ('\u{fffd}', 1),
                }
            }
            Enc::Utf16Le | Enc::Utf16Be => {
                let u = |i: usize| {
                    let p = [*b.get(i)?, *b.get(i + 1)?];
                    Some(if self == Enc::Utf16Le { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) })
                };
                let Some(a) = u(0) else { return ('\u{fffd}', 1) };
                if let (0xd800..=0xdbff, Some(l @ 0xdc00..=0xdfff)) = (a, u(2)) {
                    let v = 0x10000 + (((a as u32) & 0x3ff) << 10 | (l as u32) & 0x3ff);
                    return (char::from_u32(v).unwrap_or('\u{fffd}'), 4);
                }
                (char::from_u32(a as u32).unwrap_or('\u{fffd}'), 2)
            }
            _ if c < 128 => (c as char, 1),
            _ => (table(self)[(c - 128) as usize], 1),
        }
    }
    /// Encodes text to a single byte code page; `None` if a character has no place there.
    pub fn encode(self, s: &str) -> Option<Vec<u8>> {
        if self == Enc::Utf8 {
            return Some(s.as_bytes().to_vec());
        }
        let t = table(self);
        s.chars()
            .map(|c| if c.is_ascii() { Some(c as u8) } else { t.iter().position(|x| *x == c).map(|i| i as u8 + 128) })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_pages_round_trip() {
        for e in [Enc::Cp1250, Enc::Cp852, Enc::Cp437] {
            for b in 0..=255u8 {
                let (c, n) = e.decode(&[b]);
                assert_eq!((n, e.encode(&c.to_string())), (1, Some(vec![b])), "{e:?} {b:#x}");
            }
        }
        assert_eq!(Enc::Cp852.encode("őű"), Some(vec![0x8b, 0xfb]));
        assert_eq!(Enc::Cp1250.encode("日"), None);
        assert_eq!(Enc::Utf16Le.decode(&[0x51, 0x01]).0, 'ő');
        assert_eq!(Enc::detect(b"\xf5rv\xedz", true), Enc::Cp1250);
    }
}
