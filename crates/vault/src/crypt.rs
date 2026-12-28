//! The primitives and how they are put together. The format is described in docs/vault.md.
use crate::error::{Error, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::{digest, hkdf};
use std::ops::Deref;
use unicode_normalization::UnicodeNormalization;
use zeroize::{Zeroize, Zeroizing};

pub type Key = Zeroizing<[u8; 32]>;
pub const TAG: usize = 16;
pub const CHUNK: usize = 1 << 16;
pub const SEALED: usize = CHUNK + TAG;

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|_| Error::Io(std::io::Error::other("The system gives no random numbers")))?;
    Ok(b)
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, data).as_ref().try_into().unwrap()
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

pub fn derive<const N: usize>(salt: &[u8], ikm: &[u8], info: &[&[u8]]) -> Zeroizing<[u8; N]> {
    let mut out = Zeroizing::new([0; N]);
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    prk.expand(info, Len(N)).and_then(|o| o.fill(&mut out[..])).expect("the length is allowed");
    out
}

fn aead(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap())
}

/// A key that encrypts one object only, so the number of the chunk is enough for a nonce.
pub struct Cipher(LessSafeKey, u8);

impl Cipher {
    pub fn new(key: &[u8; 32], kind: u8) -> Cipher {
        Cipher(aead(key), kind)
    }

    fn nonce(i: u64, last: bool) -> Nonce {
        let mut n = [0; 12];
        n[..8].copy_from_slice(&i.to_le_bytes());
        n[8] = last as u8;
        Nonce::assume_unique_for_key(n)
    }

    /// Encrypts `out[from..]` in place and appends the tag.
    pub fn seal(&self, i: u64, last: bool, out: &mut Vec<u8>, from: usize) {
        let aad = Aad::from([self.1]);
        let tag = self.0.seal_in_place_separate_tag(Self::nonce(i, last), aad, &mut out[from..]).expect("a chunk is short");
        out.extend_from_slice(tag.as_ref());
    }

    pub fn open<'a>(&self, i: u64, last: bool, data: &'a mut [u8]) -> Result<&'a [u8]> {
        let r = self.0.open_in_place(Self::nonce(i, last), Aad::from([self.1]), data);
        r.map(|d| &*d).map_err(|_| Error::Damaged("a part of it does not match its key"))
    }
}

pub fn seal_once(key: &[u8; 32], aad: &[u8], data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(data.len() + TAG);
    v.extend_from_slice(data);
    aead(key).seal_in_place_append_tag(Nonce::assume_unique_for_key([0; 12]), Aad::from(aad), &mut v).unwrap();
    v
}

pub fn open_once(key: &[u8; 32], aad: &[u8], data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let mut v = Zeroizing::new(data.to_vec());
    let n = aead(key).open_in_place(Nonce::assume_unique_for_key([0; 12]), Aad::from(aad), &mut v).ok()?.len();
    v.truncate(n);
    Some(v)
}

/// Rounds up so that the length tells only O(log log n) bits (Padmé).
pub fn padme(n: u64) -> u64 {
    let n = n.max(4096);
    let e = n.ilog2();
    let s = e.ilog2() + 1;
    let mask = (1u64 << (e - s)) - 1;
    (n + mask) & !mask
}

/// Bytes in the file for an object with `len` bytes of content.
pub fn stored(len: u64) -> u64 {
    let p = padme(len);
    p + p.div_ceil(CHUNK as u64) * TAG as u64
}

// ---------------------------------------------------------------- passwords

/// Cost of Argon2id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Kdf {
    pub kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Default for Kdf {
    fn default() -> Kdf {
        Kdf { kib: 1 << 20, passes: 3, lanes: 4 }
    }
}

/// More than this is refused even if the user agrees: it can only be an attack.
const MOST_KIB: u32 = 4 << 20;

impl Kdf {
    /// `free`: the memory in KiB that may be taken without asking.
    pub fn check(&self, free: u32) -> Result<()> {
        if self.kib > MOST_KIB || self.passes > 64 || self.lanes > 64 {
            return Err(Error::Damaged("the cost of the password is absurd"));
        }
        if self.kib > free {
            return Err(Error::Costly(self.kib as u64 >> 10));
        }
        Ok(())
    }

    pub fn stretch(&self, pass: &Password, salt: &[u8; 32]) -> Result<Key> {
        let bad = |_| Error::Damaged("the cost of the password is not valid");
        let p = argon2::Params::new(self.kib, self.passes, self.lanes, Some(32)).map_err(bad)?;
        // The library would end the program without enough memory.
        let mut blocks: Vec<argon2::Block> = vec![];
        let n = p.block_count();
        blocks.try_reserve_exact(n).map_err(|_| Error::Costly(self.kib as u64 >> 10))?;
        blocks.resize(n, argon2::Block::default());
        let (alg, ver) = (argon2::Algorithm::Argon2id, argon2::Version::V0x13);
        let a = match &pass.file {
            Some(f) => argon2::Argon2::new_with_secret(&f[..], alg, ver, p).map_err(bad)?,
            None => argon2::Argon2::new(alg, ver, p),
        };
        let mut out = Key::default();
        let r = a.hash_password_into_with_memory(pass.text.as_bytes(), salt, &mut out[..], &mut blocks);
        blocks.iter_mut().for_each(|b| b.zeroize());
        r.map_err(bad).map(|()| out)
    }
}

/// What the user types, and the hash of a key file if there is one.
#[derive(Clone)]
pub struct Password {
    text: Zeroizing<String>,
    pub(crate) file: Option<Key>,
}

impl Password {
    /// Accented letters arrive composed from Windows and decomposed from a Mac, so they are normalized.
    pub fn new(text: &str, key_file: Option<&[u8]>) -> Password {
        Password { text: Zeroizing::new(text.nfc().collect()), file: key_file.map(|f| Key::new(sha256(f))) }
    }
}

// ---------------------------------------------------------------- memory

/// A key in memory that is not written to the swap file, as far as the system allows.
pub struct Locked(Box<[u8; 32]>);

impl Locked {
    pub fn new(k: &[u8; 32]) -> Locked {
        let mut b = Box::new([0; 32]);
        // SAFETY: the memory belongs to the box, which lives until `drop`.
        unsafe {
            #[cfg(unix)]
            libc::mlock(b.as_ptr().cast(), 32);
            #[cfg(windows)]
            windows_sys::Win32::System::Memory::VirtualLock(b.as_ptr().cast(), 32);
        }
        b.copy_from_slice(k);
        Locked(b)
    }
}

impl Deref for Locked {
    type Target = [u8; 32];
    fn deref(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for Locked {
    // Not unlocked: another key can be on the same page. The number of keys is small.
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
