//! Public keys, the private key file, recovery keys. X-Wing is X25519 and ML-KEM-768 together.
use crate::crypt::{derive, open_once, random, seal_once, sha256, Kdf, Key, Password};
use crate::error::{Error, Result};
use data_encoding::{BASE32_NOPAD, BASE64};
use subtle::ConstantTimeEq;
use x_wing::{
    DecapsulationKeyRejectNonContrib as Secret, Decapsulator, EncapsulationKey, KeyExport, TryDecapsulate, TryKeyInit,
};
use zeroize::{Zeroize, Zeroizing};

pub const PUBLIC: usize = x_wing::ENCAPSULATION_KEY_SIZE;
pub const CAPSULE: usize = x_wing::CIPHERTEXT_SIZE;
const MAGIC: &[u8; 8] = b"HCVKEY1\0";
const TEXT: &str = "hcvpub1";
const FILE: usize = 176 + PUBLIC;

/// Somebody who can open a container with their private key.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PublicKey {
    pub(crate) bytes: Vec<u8>,
    pub name: String,
}

impl PublicKey {
    pub(crate) fn from_bytes(b: &[u8], name: &str) -> Result<PublicKey> {
        EncapsulationKey::new_from_slice(b).map_err(|_| Error::Damaged("the public key is not valid"))?;
        Ok(PublicKey { bytes: b.into(), name: name.into() })
    }

    /// One line of text, to be sent to others.
    pub fn to_text(&self) -> String {
        let b = [&self.bytes[..], &sha256(&self.bytes)[..4]].concat();
        format!("{TEXT} {} {}\n", BASE64.encode(&b), self.name.replace(['\r', '\n'], " "))
    }

    pub fn from_text(s: &str) -> Result<PublicKey> {
        let mut parts = s.trim().splitn(3, ' ');
        if parts.next() != Some(TEXT) {
            return Err(Error::Foreign);
        }
        let bad = Error::Damaged("the public key is not whole");
        let Some(b) = parts.next().and_then(|b| BASE64.decode(b.as_bytes()).ok()) else { return Err(bad) };
        match b.split_last_chunk::<4>() {
            Some((k, sum)) if sha256(k)[..4] == sum[..] => {
                PublicKey::from_bytes(k, parts.next().unwrap_or_default().lines().next().unwrap_or_default().trim())
            }
            _ => Err(bad),
        }
    }

    /// To be compared on the phone: whoever swaps the key on the way would be let in.
    pub fn fingerprint(&self) -> String {
        groups(&BASE32_NOPAD.encode(&sha256(&self.bytes)[..20]), 4)
    }

    /// A fresh secret and the capsule that carries it.
    pub(crate) fn encapsulate(&self) -> Result<(Vec<u8>, Key)> {
        let k = EncapsulationKey::new_from_slice(&self.bytes).map_err(|_| Error::Damaged("the public key is not valid"))?;
        let mut r = Zeroizing::new(random::<64>()?);
        let mut arr = (*r).into();
        let (ct, mut ss) = k.encapsulate_deterministic(&arr);
        let out = Key::new(ss.0);
        ss.zeroize();
        arr.zeroize();
        r.zeroize();
        Ok((ct.to_vec(), out))
    }
}

/// A private key, kept in a file under a password.
pub struct Identity {
    seed: Key,
}

impl Identity {
    pub fn generate() -> Result<Identity> {
        Ok(Identity { seed: Key::new(random()?) })
    }

    #[cfg(test)]
    pub(crate) fn from_seed(seed: [u8; 32]) -> Identity {
        Identity { seed: Key::new(seed) }
    }

    pub fn public(&self, name: &str) -> PublicKey {
        let k = Secret::from(*self.seed);
        PublicKey { bytes: k.encapsulation_key().to_bytes().to_vec(), name: name.into() }
    }

    pub(crate) fn decapsulate(&self, capsule: &[u8]) -> Option<Key> {
        let ct = capsule.try_into().ok()?;
        let mut ss = Secret::from(*self.seed).try_decapsulate(&ct).ok()?;
        let out = Key::new(ss.0);
        ss.zeroize();
        Some(out)
    }

    pub fn to_file(&self, pass: &Password, kdf: Kdf) -> Result<Vec<u8>> {
        let mut f = Vec::with_capacity(FILE);
        f.extend_from_slice(MAGIC);
        for n in [kdf.kib, kdf.passes, kdf.lanes, pass.file.is_some() as u32, 0, 0] {
            f.extend_from_slice(&n.to_le_bytes());
        }
        f.extend_from_slice(&random::<32>()?);
        f.extend_from_slice(&random::<32>()?);
        let public = self.public("").bytes;
        let kek = kdf.stretch(pass, f[64..96].try_into().unwrap())?;
        let k = derive::<64>(&f[32..64], &kek[..], &[b"hcv1 identity", &f[..96], &public]);
        f.extend_from_slice(&k[32..]);
        f.extend_from_slice(&seal_once(k[..32].try_into().unwrap(), &[], &self.seed[..]));
        f.extend_from_slice(&public);
        Ok(f)
    }

    pub fn from_file(f: &[u8], pass: &Password, free: u32) -> Result<Identity> {
        if f.len() != FILE || !f.starts_with(MAGIC) {
            return Err(Error::Foreign);
        }
        let n = |i: usize| u32::from_le_bytes(f[i..i + 4].try_into().unwrap());
        let kdf = Kdf { kib: n(8), passes: n(12), lanes: n(16) };
        kdf.check(free)?;
        if (n(20) != 0) != pass.file.is_some() {
            return Err(Error::WrongKey);
        }
        let kek = kdf.stretch(pass, f[64..96].try_into().unwrap())?;
        let k = derive::<64>(&f[32..64], &kek[..], &[b"hcv1 identity", &f[..96], &f[176..]]);
        if !bool::from(k[32..].ct_eq(&f[96..128])) {
            return Err(Error::WrongKey);
        }
        let seed = open_once(k[..32].try_into().unwrap(), &[], &f[128..176]).ok_or(Error::WrongKey)?;
        Ok(Identity { seed: Key::new(seed[..].try_into().unwrap()) })
    }

    /// The public key is readable in the private key file without the password.
    pub fn public_of_file(f: &[u8], name: &str) -> Result<PublicKey> {
        if f.len() != FILE || !f.starts_with(MAGIC) {
            return Err(Error::Foreign);
        }
        PublicKey::from_bytes(&f[176..], name)
    }
}

fn groups(s: &str, n: usize) -> String {
    s.as_bytes().chunks(n).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("-")
}

/// 256 random bits to be printed and put away.
pub struct Recovery(pub(crate) Key);

impl Recovery {
    pub fn generate() -> Result<Recovery> {
        Ok(Recovery(Key::new(random()?)))
    }

    pub fn to_text(&self) -> Zeroizing<String> {
        let b = Zeroizing::new([&self.0[..], &sha256(&self.0[..])[..3]].concat());
        Zeroizing::new(groups(&Zeroizing::new(BASE32_NOPAD.encode(&b)), 7))
    }

    /// Forgives spaces, small letters and the digits that look like letters.
    pub fn from_text(s: &str) -> Option<Recovery> {
        let s: Zeroizing<String> = Zeroizing::new(
            s.chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .map(|c| match c.to_ascii_uppercase() {
                    '0' => 'O',
                    '1' => 'I',
                    '8' => 'B',
                    c => c,
                })
                .collect(),
        );
        let b = Zeroizing::new(BASE32_NOPAD.decode(s.as_bytes()).ok()?);
        let (k, sum) = b.split_first_chunk::<32>()?;
        (sum == &sha256(k)[..3]).then(|| Recovery(Key::new(*k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXLOWER;

    #[test]
    fn x_wing_draft_11() {
        // The first vector of draft-connolly-cfrg-xwing-kem-11.
        let h = |s: &str| HEXLOWER.decode(s.as_bytes()).unwrap();
        let id = Identity::from_seed(
            h("7f9c2ba4e88f827d616045507605853ed73b8093f6efbc88eb1a6eacfa66ef26").try_into().unwrap(),
        );
        let e = h("3cb1eea988004b93103cfb0aeefd2a686e01fa4a58e8a3639ca8a1e3f9ae57e235b8cc873c23dc62b8d260169afa2f75ab916a58d974918835d25e6a435085b2");
        let k = EncapsulationKey::new_from_slice(&id.public("").bytes).unwrap();
        let (ct, ss) = k.encapsulate_deterministic(&e.as_slice().try_into().unwrap());
        assert_eq!(HEXLOWER.encode(&ss), "d2df0522128f09dd8e2c92b1e905c793d8f57a54c3da25861f10bf4ca613e384");
        assert_eq!(id.decapsulate(&ct).unwrap()[..], ss[..]);
    }

    #[test]
    fn texts_and_files() {
        let id = Identity::generate().unwrap();
        let p = id.public("Kovács Anna");
        assert_eq!(PublicKey::from_text(&p.to_text()).unwrap(), p);
        let mut t = p.to_text();
        t.replace_range(20..21, if &t[20..21] == "A" { "B" } else { "A" });
        assert!(PublicKey::from_text(&t).is_err());

        let kdf = Kdf { kib: 64, passes: 1, lanes: 1 };
        let f = id.to_file(&Password::new("árvíz", None), kdf).unwrap();
        assert_eq!(Identity::from_file(&f, &Password::new("a\u{301}rvi\u{301}z", None), 64).unwrap().seed, id.seed);
        assert!(matches!(Identity::from_file(&f, &Password::new("arviz", None), 64), Err(Error::WrongKey)));
        assert!(matches!(Identity::from_file(&f, &Password::new("árvíz", None), 63), Err(Error::Costly(_))));
        assert_eq!(Identity::public_of_file(&f, "x").unwrap().bytes, p.bytes);

        let r = Recovery::generate().unwrap();
        let t = r.to_text();
        assert_eq!(Recovery::from_text(&t.to_lowercase().replace('-', " ")).unwrap().0, r.0);
        assert!(Recovery::from_text(&t[1..]).is_none());
    }
}
