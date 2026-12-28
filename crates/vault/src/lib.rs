//! An encrypted container in one file. The format is described in docs/vault.md.
//!
//! Every object, a file or a directory, has a random key of its own that is kept in its parent. The
//! key of the root is in the commit record in the head, under the master key. So the tree of keys is
//! what authenticates everything, and deleting a file destroys its key.
mod crypt;
mod error;
mod file;
mod head;
mod keys;
mod node;
mod seen;
mod vault;

pub use crypt::{Kdf, Password};
pub use error::{Error, Result};
pub use file::{Reader, Writer};
pub use head::{NewSlot, SlotKind, Unlock, SLOTS, VERSION};
pub use keys::{Identity, PublicKey, Recovery};
pub use seen::{Mark, Seen, Verdict};
pub use vault::{Info, Opened, Slot, Vault};

/// Does it look like a container? Reads the first bytes only. Windows does not let them be read while
/// the container is open, here or in another program; then the name decides.
pub fn is_vault(p: &std::path::Path) -> bool {
    let mut b = [0; 8];
    // Opening a pipe would wait for ever.
    if !p.is_file() {
        return false;
    }
    match std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)) {
        Ok(()) => &b == head::MAGIC,
        Err(e) => error::locked(&e) && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("hcv")),
    }
}
