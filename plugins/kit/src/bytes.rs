//! Numbers in a file, lowest byte first. Outside of the data they are 0, so damaged files need no checks.

pub fn u8(b: &[u8], at: usize) -> u8 {
    b.get(at).copied().unwrap_or(0)
}

pub fn u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([u8(b, at), u8(b, at.saturating_add(1))])
}

pub fn u32(b: &[u8], at: usize) -> u32 {
    u16(b, at) as u32 | (u16(b, at.saturating_add(2)) as u32) << 16
}

pub fn f64(b: &[u8], at: usize) -> f64 {
    f64::from_bits(u32(b, at) as u64 | (u32(b, at.saturating_add(4)) as u64) << 32)
}

/// The part that is there.
pub fn part(b: &[u8], at: usize, len: usize) -> &[u8] {
    let at = at.min(b.len());
    &b[at..at.saturating_add(len).min(b.len())]
}

pub fn utf16(b: &[u8]) -> String {
    let units = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect()
}
