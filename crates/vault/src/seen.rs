//! Which state of each container this computer has seen last, to notice an old copy put in its place.
use crate::error::Result;
use data_encoding::HEXLOWER;
use std::io::Write;
use std::path::{Path, PathBuf};

/// A state of a container. The identifier does not tell which file it belongs to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mark {
    pub id: [u8; 16],
    pub generation: u64,
    pub tag: [u8; 16],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Never seen on this computer.
    New,
    Fine,
    /// This many states older than what was here before.
    Older(u64),
    /// Two copies were changed independently.
    Forked,
}

pub struct Seen(pub PathBuf);

impl Seen {
    fn load(&self) -> Vec<Mark> {
        let s = std::fs::read_to_string(&self.0).unwrap_or_default();
        let hex = |s: &str| HEXLOWER.decode(s.as_bytes()).ok()?.try_into().ok();
        s.lines()
            .filter_map(|l| {
                let mut p = l.split(' ');
                Some(Mark { id: hex(p.next()?)?, generation: p.next()?.parse().ok()?, tag: hex(p.next()?)? })
            })
            .collect()
    }

    pub fn check(&self, m: &Mark) -> Verdict {
        match self.load().iter().find(|s| s.id == m.id) {
            None => Verdict::New,
            Some(s) if s.generation > m.generation => Verdict::Older(s.generation - m.generation),
            Some(s) if s.generation == m.generation && s.tag != m.tag => Verdict::Forked,
            _ => Verdict::Fine,
        }
    }

    pub fn record(&self, m: &Mark) -> Result<()> {
        let mut v = self.load();
        if v.contains(m) {
            return Ok(());
        }
        v.retain(|s| s.id != m.id);
        v.push(m.clone());
        let dir = self.0.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = self.0.with_extension(format!("{}.tmp", std::process::id()));
        let mut f = std::fs::File::create(&tmp)?;
        for m in v {
            writeln!(f, "{} {} {}", HEXLOWER.encode(&m.id), m.generation, HEXLOWER.encode(&m.tag))?;
        }
        drop(f);
        Ok(std::fs::rename(&tmp, &self.0)?)
    }
}
