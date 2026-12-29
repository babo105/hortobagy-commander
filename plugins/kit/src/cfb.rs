//! The "compound file" of the old Office: a small file system in a file.
use crate::bytes::{part, u8, u16, u32, utf16};

pub struct Cfb {
    data: Vec<u8>,
    sector: usize,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini: Vec<u8>,
    /// Streams smaller than this are in the small sectors.
    cutoff: usize,
    /// Name, kind, first sector, size.
    entries: Vec<(String, u8, u32, usize)>,
}

pub const MAGIC: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

impl Cfb {
    pub fn new(data: Vec<u8>) -> Option<Cfb> {
        let shift = u16(&data, 30);
        if !data.starts_with(MAGIC) || !(7..=16).contains(&shift) {
            return None;
        }
        let sector = 1usize << shift;
        // The list of the sectors with the table of sectors.
        let mut places: Vec<u32> = (0..109).map(|i| u32(&data, 76 + i * 4)).collect();
        let (mut next, mut left) = (u32(&data, 68), data.len() / sector + 1);
        while next < 0xFFFF_FFFA && left > 0 {
            let at = (next as usize + 1) * sector;
            places.extend((0..sector / 4 - 1).map(|i| u32(&data, at + i * 4)));
            next = u32(&data, at + sector - 4);
            left -= 1;
        }
        let mut c = Cfb { sector, fat: vec![], mini_fat: vec![], mini: vec![], cutoff: u32(&data, 56) as usize, entries: vec![], data };
        for p in places.into_iter().filter(|p| *p < 0xFFFF_FFFA) {
            let s = part(&c.data, (p as usize + 1) * sector, sector);
            c.fat.extend(s.chunks_exact(4).map(|b| u32(b, 0)));
        }
        let dir = c.chain(u32(&c.data, 48), usize::MAX);
        for e in dir.chunks_exact(128).filter(|e| u8(e, 66) != 0) {
            let name = utf16(&e[..(u16(e, 64) as usize).clamp(2, 64) - 2]);
            c.entries.push((name, u8(e, 66), u32(e, 116), u32(e, 120) as usize));
        }
        c.mini_fat = c.chain(u32(&c.data, 60), usize::MAX).chunks_exact(4).map(|b| u32(b, 0)).collect();
        let root = c.entries.iter().find(|e| e.1 == 5).map(|e| (e.2, e.3));
        if let Some((start, size)) = root {
            c.mini = c.chain(start, size);
        }
        Some(c)
    }

    /// The sectors that belong together. A damaged table cannot make this endless.
    fn chain(&self, start: u32, size: usize) -> Vec<u8> {
        let mut out = vec![];
        let mut s = start as usize;
        while s < self.fat.len() && out.len() < size.min(self.data.len()) {
            out.extend_from_slice(part(&self.data, (s + 1) * self.sector, self.sector));
            s = self.fat[s] as usize;
        }
        out.truncate(size);
        out
    }

    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        let e = self.entries.iter().find(|e| e.1 == 2 && e.0.eq_ignore_ascii_case(name))?;
        if e.3 >= self.cutoff {
            return Some(self.chain(e.2, e.3));
        }
        let mut out = vec![];
        let mut s = e.2 as usize;
        while s < self.mini_fat.len() && out.len() < e.3 {
            out.extend_from_slice(part(&self.mini, s * 64, 64));
            s = self.mini_fat[s] as usize;
        }
        out.truncate(e.3);
        Some(out)
    }
}
