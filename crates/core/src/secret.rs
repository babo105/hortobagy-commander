//! Passwords of archives, held in memory only while a panel or a job uses the archive.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

pub type Secret = Arc<Zeroizing<String>>;

static KEYS: Mutex<Vec<(PathBuf, Secret)>> = Mutex::new(vec![]);

pub fn secret(s: String) -> Secret {
    Arc::new(Zeroizing::new(s))
}

fn place(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.into())
}

pub fn get(p: &Path) -> Option<Secret> {
    let p = place(p);
    KEYS.lock().unwrap().iter().find(|k| k.0 == p).map(|k| k.1.clone())
}

pub fn set(p: &Path, s: Secret) {
    let p = place(p);
    let mut k = KEYS.lock().unwrap();
    k.retain(|k| k.0 != p);
    k.push((p, s));
}

/// Forgets the passwords of those archives in `known` that are not open.
pub fn keep(known: &mut Vec<PathBuf>, open: &[&Path]) {
    known.retain(|p| {
        let stays = open.contains(&p.as_path());
        if !stays {
            let p = place(p);
            KEYS.lock().unwrap().retain(|k| k.0 != p);
        }
        stays
    });
}
