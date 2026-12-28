//! Directories in memory and as bytes.
use crate::crypt::{stored, Key};
use crate::error::{Error, Result};
use crate::head::{Place, START};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const BAD: Error = Error::Damaged("a directory is not valid");

/// A part of a file: offset and length in the container.
pub type Extent = (u64, u64);

#[derive(Clone, Default, Debug)]
pub struct Node {
    pub items: BTreeMap<String, Item>,
    pub dirty: bool,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub time: Option<SystemTime>,
    pub mode: Option<u32>,
    /// Attributes of Windows, 0 if unknown.
    pub attrs: u32,
    /// What a later program has added; it is kept.
    pub extra: Vec<u8>,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub enum Body {
    /// `place` is missing if the directory was never written, `node` if it was not read yet.
    Dir { place: Option<Place>, node: Option<Box<Node>> },
    File { len: u64, key: Key, parts: Vec<Extent> },
    Link(String),
}

fn put(out: &mut Vec<u8>, n: &[u8]) {
    out.extend_from_slice(n);
}

fn to_time(s: i64, n: u32) -> Option<SystemTime> {
    let d = Duration::new(s.unsigned_abs(), 0);
    let t = if s < 0 { UNIX_EPOCH.checked_sub(d) } else { UNIX_EPOCH.checked_add(d) };
    t?.checked_add(Duration::from_nanos(n.min(999_999_999) as u64))
}

fn from_time(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            match d.subsec_nanos() {
                0 => (-(d.as_secs() as i64), 0),
                n => (-(d.as_secs() as i64) - 1, 1_000_000_000 - n),
            }
        }
    }
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(BAD)?;
        self.0 = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<usize> {
        Ok(u16::from_le_bytes(self.array()?) as usize)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn text(&mut self) -> Result<String> {
        let n = self.u16()?;
        String::from_utf8(self.take(n)?.into()).map_err(|_| BAD)
    }
}

/// A name that is safe as one part of a path everywhere.
pub fn good_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 1024 && n != "." && n != ".." && !n.contains(['/', '\\', '\0'])
}

impl Item {
    pub fn new(body: Body) -> Item {
        Item { time: Some(SystemTime::now()), mode: None, attrs: 0, extra: vec![], body }
    }

    /// Bytes in the container that belong to this and nothing below it.
    pub fn bytes(&self) -> u64 {
        match &self.body {
            Body::File { len, .. } => stored(*len),
            Body::Dir { place: Some(p), .. } => 2 * stored(p.len),
            _ => 0,
        }
    }

    fn write(&self, name: &str, out: &mut Vec<u8>) {
        let start = out.len();
        put(out, &[0; 4]);
        let kind = match self.body {
            Body::Dir { .. } => 1,
            Body::File { .. } => 2,
            Body::Link(_) => 3,
        };
        put(out, &[kind, self.mode.is_some() as u8 | (self.time.is_some() as u8) << 1]);
        put(out, &(name.len() as u16).to_le_bytes());
        put(out, name.as_bytes());
        let (s, n) = self.time.map_or((0, 0), from_time);
        put(out, &s.to_le_bytes());
        for n in [n, self.mode.unwrap_or(0), self.attrs] {
            put(out, &n.to_le_bytes());
        }
        match &self.body {
            Body::Dir { place, .. } => place.as_ref().expect("children are written first").write(out),
            Body::File { len, key, parts } => {
                put(out, &len.to_le_bytes());
                put(out, &key[..]);
                put(out, &(parts.len() as u32).to_le_bytes());
                for (at, n) in parts {
                    put(out, &at.to_le_bytes());
                    put(out, &n.to_le_bytes());
                }
            }
            Body::Link(t) => {
                put(out, &(t.len() as u16).to_le_bytes());
                put(out, t.as_bytes());
            }
        }
        put(out, &self.extra);
        let n = (out.len() - start - 4) as u32;
        out[start..start + 4].copy_from_slice(&n.to_le_bytes());
    }

    fn read(b: &[u8], end: u64) -> Result<(String, Item)> {
        let mut b = Input(b);
        let (kind, flags) = (b.u8()?, b.u8()?);
        let name = b.text()?;
        if !good_name(&name) {
            return Err(BAD);
        }
        let secs = i64::from_le_bytes(b.array()?);
        let nanos = b.u32()?;
        let (mode, attrs) = (b.u32()?, b.u32()?);
        let body = match kind {
            1 => {
                let p = Place::read(&b.array()?);
                check(&p, end)?;
                Body::Dir { place: Some(p), node: None }
            }
            2 => {
                let len = b.u64()?;
                // Longer than the container cannot be, and the sums below do not overflow.
                if len > end {
                    return Err(BAD);
                }
                let key = Key::new(b.array()?);
                let n = b.u32()? as usize;
                let mut parts = Vec::with_capacity(n.min(b.0.len() / 16));
                let mut sum = 0u64;
                for _ in 0..n {
                    let (at, n) = (b.u64()?, b.u64()?);
                    if n == 0 || at < START || at.checked_add(n).is_none_or(|e| e > end) {
                        return Err(BAD);
                    }
                    sum = sum.checked_add(n).ok_or(BAD)?;
                    parts.push((at, n));
                }
                if sum != stored(len) {
                    return Err(BAD);
                }
                Body::File { len, key, parts }
            }
            3 => Body::Link(b.text()?),
            _ => return Err(BAD),
        };
        let time = (flags & 2 != 0).then(|| to_time(secs, nanos)).flatten();
        let mode = (flags & 1 != 0).then_some(mode & 0o7777);
        Ok((name, Item { time, mode, attrs, extra: b.0.into(), body }))
    }
}

/// Is all of it inside the file?
pub fn check(p: &Place, end: u64) -> Result<()> {
    let inside = |at: u64| at >= START && at.checked_add(stored(p.len)).is_some_and(|e| e <= end);
    if p.len > end || p.len > 1 << 32 || !p.at.into_iter().all(inside) {
        return Err(BAD);
    }
    Ok(())
}

impl Node {
    /// Length of what `write` gives.
    pub fn size(&self) -> usize {
        let one = |(n, i): (&String, &Item)| {
            28 + n.len()
                + i.extra.len()
                + match &i.body {
                    Body::Dir { .. } => 56,
                    Body::File { parts, .. } => 44 + 16 * parts.len(),
                    Body::Link(t) => 2 + t.len(),
                }
        };
        4 + self.items.iter().map(one).sum::<usize>()
    }

    pub fn write(&self) -> Zeroizing<Vec<u8>> {
        // As big as needed at once, so that no copy with keys is left behind by growing.
        let mut out = Zeroizing::new(Vec::with_capacity(self.size()));
        put(&mut out, &(self.items.len() as u32).to_le_bytes());
        for (n, i) in &self.items {
            i.write(n, &mut out);
        }
        out
    }

    pub fn read(b: &[u8], end: u64) -> Result<Node> {
        let mut b = Input(b);
        let mut items = BTreeMap::new();
        for _ in 0..b.u32()? {
            let n = b.u32()? as usize;
            let (name, item) = Item::read(b.take(n)?, end)?;
            // The order is fixed, so that a name cannot be there twice.
            if items.last_key_value().is_some_and(|(k, _)| *k >= name) {
                return Err(BAD);
            }
            items.insert(name, item);
        }
        if !b.0.is_empty() {
            return Err(BAD);
        }
        Ok(Node { items, dirty: false })
    }
}

/// What is known of a key slot; written encrypted.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotInfo {
    pub slot: u8,
    pub label: String,
    /// The public key, so that the slot can be made again for a new master key.
    pub public: Vec<u8>,
}

pub fn write_infos(v: &[SlotInfo]) -> Vec<u8> {
    let mut out = vec![];
    put(&mut out, &(v.len() as u32).to_le_bytes());
    for i in v {
        put(&mut out, &[i.slot]);
        for b in [i.label.as_bytes(), &i.public] {
            put(&mut out, &(b.len() as u16).to_le_bytes());
            put(&mut out, b);
        }
    }
    out
}

pub fn read_infos(b: &[u8]) -> Result<Vec<SlotInfo>> {
    let mut b = Input(b);
    let n = b.u32()?;
    if n as usize > crate::head::SLOTS {
        return Err(BAD);
    }
    (0..n)
        .map(|_| {
            let (slot, label) = (b.u8()?, b.text()?);
            let n = b.u16()?;
            Ok(SlotInfo { slot, label, public: b.take(n)?.into() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::head::{Slots, HEAD};

    /// Whoever has a key can write anything into a container: it must be refused, not end the program.
    #[test]
    fn nonsense_is_refused() {
        let place = Place { at: [START, START + 9000], len: 100, key: Key::new([7; 32]) };
        let mut n = Node::default();
        let parts = vec![(START, 4000), (START + 5000, 112)];
        let bodies = [
            Body::Dir { place: Some(place), node: None },
            Body::File { len: 77, key: Key::new([1; 32]), parts },
            Body::Link("x/y".into()),
        ];
        for (i, b) in bodies.into_iter().enumerate() {
            let before = UNIX_EPOCH - Duration::from_millis(1500);
            n.items.insert(format!("n{i}"), Item { mode: Some(0o644), extra: vec![1; i], time: Some(before), ..Item::new(b) });
        }
        let end = 1 << 20;
        let good = n.write();
        assert_eq!(good.len(), n.size());
        let back = Node::read(&good, end).unwrap();
        assert_eq!(*back.write(), *good);
        assert_eq!(back.items["n2"].time, n.items["n2"].time);
        assert!(Node::read(&good, START + 100).is_err());

        let infos = write_infos(&[SlotInfo { slot: 1, label: "é".into(), public: vec![1; 9] }]);
        let head = Slots::new().unwrap();
        let head = head.seal(&crate::head::Commit::default(), &[0; 32]).unwrap();
        assert_eq!(head.len(), HEAD);
        let mut x = 1u64;
        let mut next = move |n: usize| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as usize % n
        };
        for _ in 0..100_000 {
            let mut b = good.to_vec();
            let mut i = infos.clone();
            for _ in 0..1 + next(4) {
                let k = next(b.len());
                b[k] = [0, 1, 255, 127, next(256) as u8][next(5)];
                let k = next(i.len());
                i[k] = next(256) as u8;
            }
            b.truncate(if next(4) == 0 { next(b.len()) } else { b.len() });
            if let Ok(n) = Node::read(&b, end) {
                assert_eq!(n.write().len(), n.size());
            }
            let _ = read_infos(&i);
        }
        for _ in 0..2000 {
            let mut h = head.clone();
            h[next(64)] = next(256) as u8;
            let _ = Slots::parse(&h).map(|s| s.used().count());
        }
    }
}
