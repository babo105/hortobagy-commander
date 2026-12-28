//! The two heads at the beginning of the file: key slots and the encrypted commit record.
use crate::crypt::{derive, open_once, random, seal_once, sha256, Kdf, Key, Password};
use crate::error::{Error, Result};
use crate::keys::{Identity, PublicKey, Recovery, CAPSULE};
use subtle::ConstantTimeEq;

pub const HEAD: usize = 32 << 10;
/// Objects begin here.
pub const START: u64 = 2 * HEAD as u64;
pub const MAGIC: &[u8; 8] = b"HCVAULT1";
/// The format this program writes. It reads this one and every older one.
pub const VERSION: u16 = 1;
/// Argon2id, HKDF-SHA-256, AES-256-GCM, X-Wing.
pub const SUITE: u16 = 1;

pub const SLOTS: usize = 16;
const SLOT: usize = 1536;
const FIRST: usize = 64;
const SALT: usize = FIRST + SLOTS * SLOT;
const RECORD: usize = SALT + 32;
const PLAIN: usize = 1024;
const END: usize = RECORD + PLAIN + 16;

/// Where an object is that is written in two copies: a directory or the list of slots.
#[derive(Clone, Default, Debug)]
pub struct Place {
    pub at: [u64; 2],
    pub len: u64,
    pub key: Key,
}

impl Place {
    pub fn write(&self, out: &mut Vec<u8>) {
        for n in [self.at[0], self.at[1], self.len] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(&self.key[..]);
    }

    pub fn read(b: &[u8; 56]) -> Place {
        let n = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        Place { at: [n(0), n(8)], len: n(16), key: Key::new(b[24..].try_into().unwrap()) }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Commit {
    pub generation: u64,
    /// Length of the file; what comes after it was never committed.
    pub end: u64,
    /// Bytes that are in use, without the heads.
    pub live: u64,
    pub root: Place,
    pub info: Place,
}

impl Commit {
    pub fn plain(&self) -> zeroize::Zeroizing<Vec<u8>> {
        let mut v = zeroize::Zeroizing::new(Vec::with_capacity(PLAIN));
        for n in [self.generation, self.end, self.live] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        self.root.write(&mut v);
        self.info.write(&mut v);
        v.resize(PLAIN, 0);
        v
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlotKind {
    Password,
    /// A password and a key file, both are needed.
    PasswordAndFile,
    Recovery,
    PublicKey,
}

impl std::fmt::Display for SlotKind {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            SlotKind::Password => "password",
            SlotKind::PasswordAndFile => "password with a key file",
            SlotKind::Recovery => "recovery key",
            SlotKind::PublicKey => "public key",
        })
    }
}

/// A new way to open the container.
pub enum NewSlot<'a> {
    Password(&'a Password, Kdf),
    Recovery(&'a Recovery),
    PublicKey(&'a PublicKey),
}

/// What the user opens it with.
pub enum Unlock<'a> {
    Password(&'a Password),
    Recovery(&'a Recovery),
    Identity(&'a Identity),
}

/// Bytes of a head up to the salt of the commit record.
#[derive(Clone, PartialEq)]
pub struct Slots(Vec<u8>);

impl Slots {
    pub fn new() -> Result<Slots> {
        let mut b = vec![0; SALT];
        b[..8].copy_from_slice(MAGIC);
        b[8..10].copy_from_slice(&VERSION.to_le_bytes());
        b[10..12].copy_from_slice(&SUITE.to_le_bytes());
        b[16..48].copy_from_slice(&random::<32>()?);
        Ok(Slots(b))
    }

    /// Checks the part that is readable without a key.
    pub fn parse(head: &[u8]) -> Result<Slots> {
        if head.len() < END || head[..8] != MAGIC[..] {
            return Err(Error::Foreign);
        }
        let n = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]);
        // Bytes 12 to 15 are for features that an old program must not ignore.
        if n(8) > VERSION || n(10) > SUITE || head[12..16] != [0; 4] {
            return Err(Error::Newer(n(8), n(10)));
        }
        if n(8) == 0 || n(10) == 0 {
            return Err(Error::Damaged("the version is not valid"));
        }
        Ok(Slots(head[..SALT].into()))
    }

    pub fn id(&self) -> &[u8; 32] {
        self.0[16..48].try_into().unwrap()
    }

    fn slot(&self, i: usize) -> &[u8] {
        &self.0[FIRST + i * SLOT..][..SLOT]
    }

    pub fn kind(&self, i: usize) -> Option<SlotKind> {
        let s = self.slot(i);
        match (s[0], s[2] & 1) {
            (1, 0) => Some(SlotKind::Password),
            (1, _) => Some(SlotKind::PasswordAndFile),
            (2, _) => Some(SlotKind::Recovery),
            (3, _) => Some(SlotKind::PublicKey),
            _ => None,
        }
    }

    pub fn used(&self) -> impl Iterator<Item = (usize, SlotKind)> + '_ {
        (0..SLOTS).filter_map(|i| Some((i, self.kind(i)?)))
    }

    fn wrapping(&self, slot: &[u8], secret: &Key) -> zeroize::Zeroizing<[u8; 64]> {
        derive(self.id(), &secret[..], &[b"hcv1 slot", &self.0[8..12], &slot[..48], &slot[128..128 + CAPSULE]])
    }

    pub fn add(&mut self, new: &NewSlot, master: &[u8; 32]) -> Result<usize> {
        let i = (0..SLOTS).find(|i| self.slot(*i)[0] == 0).ok_or(Error::Slots("All 16 key slots are taken"))?;
        let mut s = vec![0; SLOT];
        let salt = random::<32>()?;
        s[16..48].copy_from_slice(&salt);
        let secret = match new {
            NewSlot::Password(p, kdf) => {
                s[0] = 1;
                s[2] = p.file.is_some() as u8;
                for (i, n) in [kdf.kib, kdf.passes, kdf.lanes].into_iter().enumerate() {
                    s[4 + 4 * i..][..4].copy_from_slice(&n.to_le_bytes());
                }
                kdf.stretch(p, &salt)?
            }
            NewSlot::Recovery(r) => {
                s[0] = 2;
                r.0.clone()
            }
            NewSlot::PublicKey(k) => {
                s[0] = 3;
                let (capsule, secret) = k.encapsulate()?;
                s[128..128 + CAPSULE].copy_from_slice(&capsule);
                secret
            }
        };
        let k = self.wrapping(&s, &secret);
        s[48..80].copy_from_slice(&k[32..]);
        s[80..128].copy_from_slice(&seal_once(k[..32].try_into().unwrap(), &[], master));
        self.0[FIRST + i * SLOT..][..SLOT].copy_from_slice(&s);
        Ok(i)
    }

    pub fn remove(&mut self, i: usize) {
        self.0[FIRST + i * SLOT..][..SLOT].fill(0);
    }

    /// The master key. `tried`: slots that are known not to open, from the other head.
    pub fn unlock(&self, with: &Unlock, free: u32, tried: Option<&Slots>) -> Result<Key> {
        let mut err = Error::WrongKey;
        for (i, kind) in self.used() {
            let s = self.slot(i);
            if tried.is_some_and(|t| t.id() == self.id() && t.slot(i) == s) {
                continue;
            }
            let secret = match (with, kind) {
                (Unlock::Password(p), SlotKind::Password | SlotKind::PasswordAndFile) => {
                    if p.file.is_some() != (kind == SlotKind::PasswordAndFile) {
                        continue;
                    }
                    let n = |i: usize| u32::from_le_bytes(s[i..i + 4].try_into().unwrap());
                    let kdf = Kdf { kib: n(4), passes: n(8), lanes: n(12) };
                    // One damaged slot does not close the others.
                    match kdf.check(free).and_then(|()| kdf.stretch(p, s[16..48].try_into().unwrap())) {
                        Ok(k) => k,
                        Err(e) => {
                            err = e;
                            continue;
                        }
                    }
                }
                (Unlock::Recovery(r), SlotKind::Recovery) => r.0.clone(),
                (Unlock::Identity(id), SlotKind::PublicKey) => match id.decapsulate(&s[128..128 + CAPSULE]) {
                    Some(k) => k,
                    None => continue,
                },
                _ => continue,
            };
            let k = self.wrapping(s, &secret);
            if !bool::from(k[32..].ct_eq(&s[48..80])) {
                continue;
            }
            if let Some(m) = open_once(k[..32].try_into().unwrap(), &[], &s[80..128]) {
                return Ok(Key::new(m[..].try_into().unwrap()));
            }
        }
        Err(err)
    }

    /// A whole head, different every time because of the salt.
    pub fn seal(&self, c: &Commit, master: &[u8; 32]) -> Result<Vec<u8>> {
        let mut h = Vec::with_capacity(HEAD);
        h.extend_from_slice(&self.0);
        h.extend_from_slice(&random::<32>()?);
        let key = derive::<32>(&h[SALT..], master, &[b"hcv1 commit"]);
        let sealed = seal_once(&key, &sha256(&h), &c.plain());
        h.extend_from_slice(&sealed);
        h.resize(HEAD, 0);
        Ok(h)
    }

    pub fn commit(head: &[u8], master: &[u8; 32]) -> Result<Commit> {
        let bad = Error::Damaged("its head does not match the key");
        if head.len() != HEAD || head[END..].iter().any(|b| *b != 0) {
            return Err(bad);
        }
        let key = derive::<32>(&head[SALT..RECORD], master, &[b"hcv1 commit"]);
        let p = open_once(&key, &sha256(&head[..RECORD]), &head[RECORD..END]).ok_or(bad)?;
        let n = |i: usize| u64::from_le_bytes(p[i..i + 8].try_into().unwrap());
        Ok(Commit {
            generation: n(0),
            end: n(8),
            live: n(16),
            root: Place::read(p[24..80].try_into().unwrap()),
            info: Place::read(p[80..136].try_into().unwrap()),
        })
    }
}
