//! Reads zip files, as far as documents need it.
use crate::bytes::{part, u16, u32};

pub struct Zip {
    data: Vec<u8>,
    /// Name, method, packed size, size, place of the header.
    files: Vec<(String, u16, usize, usize, usize)>,
}

/// One part of a document may not grow over this.
const LIMIT: usize = 500 << 20;

impl Zip {
    pub fn new(data: Vec<u8>) -> Option<Zip> {
        let from = data.len().saturating_sub(65557);
        let end = from + data[from..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
        let mut at = u32(&data, end + 16) as usize;
        let mut files = vec![];
        while part(&data, at, 4) == b"PK\x01\x02" {
            let (name, extra, note) = (u16(&data, at + 28) as usize, u16(&data, at + 30) as usize, u16(&data, at + 32) as usize);
            files.push((
                String::from_utf8_lossy(part(&data, at + 46, name)).replace('\\', "/"),
                u16(&data, at + 10),
                u32(&data, at + 20) as usize,
                u32(&data, at + 24) as usize,
                u32(&data, at + 42) as usize,
            ));
            at += 46 + name + extra + note;
        }
        Some(Zip { data, files })
    }

    pub fn has(&self, name: &str) -> bool {
        self.files.iter().any(|f| f.0.eq_ignore_ascii_case(name))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(|f| f.0.as_str())
    }

    /// `None`: it is not there, or it is damaged.
    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        let (_, method, packed, size, at) = self.files.iter().find(|f| f.0.eq_ignore_ascii_case(name))?;
        let start = at + 30 + u16(&self.data, at + 26) as usize + u16(&self.data, at + 28) as usize;
        let b = part(&self.data, start, *packed);
        match method {
            0 => Some(b.into()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(b, (*size).clamp(1, LIMIT)).ok(),
            _ => None,
        }
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(|b| match b {
            _ if b.starts_with(&[0xFF, 0xFE]) => crate::bytes::utf16(&b[2..]),
            b => String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        })
    }
}
