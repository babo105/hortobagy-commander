//! Bitmap fonts in nine sizes, so that text stays sharp at any display scaling.

pub struct Font {
    pub w: usize,
    pub h: usize,
    codes: &'static [u8],
    bits: &'static [u8],
}

const DATA: [&[u8]; 9] = [
    include_bytes!("../assets/text12.bin"),
    include_bytes!("../assets/text14.bin"),
    include_bytes!("../assets/text16.bin"),
    include_bytes!("../assets/text18.bin"),
    include_bytes!("../assets/text20.bin"),
    include_bytes!("../assets/text22.bin"),
    include_bytes!("../assets/text24.bin"),
    include_bytes!("../assets/text28.bin"),
    include_bytes!("../assets/text32.bin"),
];
pub const HEIGHTS: [usize; 9] = [12, 14, 16, 18, 20, 22, 24, 28, 32];

impl Font {
    /// File layout: width, height (u16), count (u32), sorted code points (u32 each), then the rows.
    pub fn new(i: usize) -> Font {
        let d = DATA[i];
        let n = u32::from_le_bytes([d[4], d[5], d[6], d[7]]) as usize;
        let (codes, bits) = d[8..].split_at(n * 4);
        Font { w: u16::from_le_bytes([d[0], d[1]]) as usize, h: u16::from_le_bytes([d[2], d[3]]) as usize, codes, bits }
    }
    fn find(&self, c: char) -> Option<&'static [u8]> {
        let code = |i: usize| u32::from_le_bytes(self.codes[i * 4..i * 4 + 4].try_into().unwrap());
        let (mut lo, mut hi) = (0, self.codes.len() / 4);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if code(mid) < c as u32 { lo = mid + 1 } else { hi = mid }
        }
        let size = self.w.div_ceil(8) * self.h;
        (lo < self.codes.len() / 4 && code(lo) == c as u32).then(|| &self.bits[lo * size..(lo + 1) * size])
    }
    /// Is the pixel set? Characters missing from the font show as an empty box.
    pub fn glyph(&self, c: char) -> impl Fn(usize, usize) -> bool + '_ {
        let g = self.find(c);
        let bpr = self.w.div_ceil(8);
        move |x, y| match g {
            Some(g) => g[y * bpr + x / 8] >> (7 - x % 8) & 1 == 1,
            None => {
                let (l, r, t, b) = (1, self.w - 2, self.h / 5, self.h * 4 / 5);
                (l..=r).contains(&x) && (t..=b).contains(&y) && (x == l || x == r || y == t || y == b)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_are_complete() {
        for (i, h) in HEIGHTS.iter().enumerate() {
            let f = Font::new(i);
            assert_eq!(f.h, *h);
            for c in "AzőŰ║═░█►◄√…├└·".chars() {
                assert!(f.find(c).is_some(), "{c} {h}");
            }
            assert!(f.find('日').is_none() && f.find('\u{10ffff}').is_none());
            // Frame lines run through the whole cell.
            let g = f.glyph('║');
            assert!((0..f.h).all(|y| (0..f.w).any(|x| g(x, y))));
        }
    }
}
