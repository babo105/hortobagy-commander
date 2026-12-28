//! Reading and writing the files in a container, and the file of the container itself.
use crate::crypt::{padme, Cipher, Key, CHUNK, SEALED};
use crate::error::{Error, Result};
use crate::node::Extent;
use crate::vault::Vault;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::SystemTime;
use zeroize::Zeroizing;

pub const FILE: u8 = 2;
/// What a writer hands over at once.
const BATCH: usize = 64 * SEALED;

pub fn read_at(f: &File, mut b: &mut [u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        #[cfg(unix)]
        let r = std::os::unix::fs::FileExt::read_at(f, b, at);
        #[cfg(windows)]
        let r = std::os::windows::fs::FileExt::seek_read(f, b, at);
        match r {
            Ok(0) => return Err(Error::Damaged("the end of it is missing").into()),
            Ok(n) => {
                b = &mut b[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn write_at(f: &File, mut b: &[u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        #[cfg(unix)]
        let r = std::os::unix::fs::FileExt::write_at(f, b, at);
        #[cfg(windows)]
        let r = std::os::windows::fs::FileExt::seek_write(f, b, at);
        match r {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                b = &b[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The encrypted bytes of chunk `i` of an object that lies in `parts`.
pub fn read_chunk(f: &File, parts: &[Extent], padded: u64, i: u64, out: &mut Vec<u8>) -> io::Result<bool> {
    let n = (padded - i * CHUNK as u64).min(CHUNK as u64) as usize + SEALED - CHUNK;
    out.clear();
    out.resize(n, 0);
    let mut skip = i * SEALED as u64;
    let mut done = 0;
    for (at, len) in parts {
        if skip >= *len {
            skip -= len;
            continue;
        }
        let k = (len - skip).min((n - done) as u64) as usize;
        read_at(f, &mut out[done..done + k], at + skip)?;
        done += k;
        skip = 0;
        if done == n {
            break;
        }
    }
    if done < n {
        return Err(Error::Damaged("a file is not whole").into());
    }
    Ok((i + 1) * CHUNK as u64 >= padded)
}

/// Keeps the container from being rebuilt while a file is open in it.
pub struct User(pub Arc<Vault>);

impl User {
    /// Only while the state is locked.
    pub fn new(v: &Arc<Vault>) -> User {
        v.users.fetch_add(1, Ordering::SeqCst);
        User(v.clone())
    }
}

impl Drop for User {
    fn drop(&mut self) {
        self.0.users.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Reader {
    file: Arc<File>,
    _user: User,
    cipher: Cipher,
    parts: Vec<Extent>,
    len: u64,
    pos: u64,
    /// The chunk that is in `buf`.
    have: Option<u64>,
    buf: Zeroizing<Vec<u8>>,
}

impl Reader {
    pub(crate) fn new(user: User, key: &Key, len: u64, parts: Vec<Extent>) -> Reader {
        let file = user.0.file.read().unwrap().clone();
        let buf = Zeroizing::new(Vec::with_capacity(SEALED));
        Reader { file, _user: user, cipher: Cipher::new(key, FILE), parts, len, pos: 0, have: None, buf }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        let i = self.pos / CHUNK as u64;
        if self.have != Some(i) {
            self.have = None;
            let last = read_chunk(&self.file, &self.parts, padme(self.len), i, &mut self.buf)?;
            self.cipher.open(i, last, &mut self.buf)?;
            self.have = Some(i);
        }
        let at = (self.pos % CHUNK as u64) as usize;
        let n = out.len().min(CHUNK - at).min((self.len - self.pos) as usize);
        out[..n].copy_from_slice(&self.buf[at..at + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = p.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

/// A new file. It appears in its directory only when `finish` is called.
pub struct Writer {
    user: User,
    path: String,
    key: Key,
    cipher: Cipher,
    parts: Vec<Extent>,
    len: u64,
    chunks: u64,
    /// Finished chunks, then the open part of the current one.
    buf: Zeroizing<Vec<u8>>,
    /// Where the current chunk begins in `buf`.
    from: usize,
}

impl Writer {
    pub(crate) fn new(user: User, path: String, key: Key) -> Writer {
        let cipher = Cipher::new(&key, FILE);
        let buf = Zeroizing::new(Vec::with_capacity(BATCH));
        Writer { user, path, key, cipher, parts: vec![], len: 0, chunks: 0, buf, from: 0 }
    }

    fn close_chunk(&mut self, last: bool) -> Result<()> {
        self.cipher.seal(self.chunks, last, &mut self.buf, self.from);
        self.chunks += 1;
        self.from = self.buf.len();
        if last || self.from >= BATCH {
            let at = self.user.0.append(&self.buf)?;
            let n = self.buf.len() as u64;
            match self.parts.last_mut() {
                Some((a, l)) if *a + *l == at => *l += n,
                _ => self.parts.push((at, n)),
            }
            self.buf.clear();
            self.from = 0;
        }
        Ok(())
    }

    /// Appends data, or that many zeros.
    fn push(&mut self, data: std::result::Result<&[u8], usize>) -> Result<usize> {
        // Closed only when more comes, because the last chunk is marked.
        if self.buf.len() - self.from == CHUNK {
            self.close_chunk(false)?;
        }
        let room = CHUNK - (self.buf.len() - self.from);
        Ok(match data {
            Ok(d) => {
                let n = d.len().min(room);
                self.buf.extend_from_slice(&d[..n]);
                n
            }
            Err(zeros) => {
                let n = zeros.min(room);
                let len = self.buf.len() + n;
                self.buf.resize(len, 0);
                n
            }
        })
    }

    pub fn finish(mut self, time: Option<SystemTime>, mode: Option<u32>, attrs: u32) -> Result<()> {
        let mut pad = padme(self.len) - self.len;
        while pad > 0 {
            pad -= self.push(Err(pad.min(CHUNK as u64) as usize))? as u64;
        }
        self.close_chunk(true)?;
        let parts = std::mem::take(&mut self.parts);
        self.user.0.add_file(&self.path, (self.len, self.key.clone(), parts), time, mode, attrs)
    }
}

impl Write for Writer {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let n = self.push(Ok(b))?;
        self.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
