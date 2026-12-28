//! The part of a login that talks to the user, and the jobs that go with servers.
use super::{Ask, Res, Stop, Worker};
use crate::panel::Entry;
use crate::platform::TempDir;
use crate::{remote, safe};
use crate::secret::{secret, Secret};
use crate::ssh::{self, Got, Known, Opened, Past, Step, Target, Verdict};
use crate::vfs;
use russh::client::KeyboardInteractiveAuthResponse as Response;
use russh::keys::HashAlg;
use russh::{MethodKind, MethodSet};
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the answers to `Ask::Prompt` are put.
#[derive(Clone, Default)]
pub struct Reply(Arc<Mutex<Vec<Secret>>>);

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Reply")
    }
}

impl Reply {
    pub fn take(&self) -> Vec<Secret> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
    pub fn set(&self, v: Vec<String>) {
        *self.0.lock().unwrap() = v.into_iter().map(secret).collect();
    }
}

/// A directory on a server, read for a panel.
pub struct Arrived {
    pub panel: usize,
    pub dir: PathBuf,
    pub list: Vec<Entry>,
}

pub type Arrivals = Arc<Mutex<Vec<Arrived>>>;

/// How the login went on.
enum Way {
    In,
    Next(MethodSet),
}

impl Worker {
    /// Waits for the network, but not longer than the user does.
    fn patient<T>(&self, f: impl Future<Output = T>) -> Result<T, Stop> {
        remote::wait(async {
            let mut f = std::pin::pin!(f);
            loop {
                if let Ok(r) = tokio::time::timeout(Duration::from_millis(100), &mut f).await {
                    return Ok(r);
                }
                self.check()?;
            }
        })
    }

    fn prompt(&mut self, title: &str, text: String, fields: Vec<(String, bool)>) -> Result<Vec<Secret>, Stop> {
        let reply = Reply::default();
        self.question(Ask::Prompt { title: title.into(), text, fields, reply: reply.clone() })?;
        Ok(reply.take())
    }

    /// Makes sure that the servers and containers of these paths can be used.
    pub(super) fn reach(&mut self, paths: &[&Path]) -> Res {
        for (p, (host, _)) in paths.iter().filter_map(|p| Some((p, remote::split(p)?))) {
            if safe::is(p) {
                if safe::get(&host).is_none() {
                    return self.refuse(p, "This container is closed. Open its file first (Enter)");
                }
                continue;
            }
            if !self.login(&host)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn login(&mut self, host: &str) -> Res {
        self.progress.lock().unwrap().from = format!("Connecting to {host}");
        if remote::connected(host) {
            return Ok(true);
        }
        let at = PathBuf::from(format!("sftp://{host}"));
        loop {
            let e = match self.connect(host)? {
                Ok(()) => return Ok(true),
                Err(e) => e,
            };
            // The user has already seen why.
            if e.is_empty() || self.question(Ask::Error { path: at.clone(), what: e })? != super::Answer::Yes {
                return Ok(false);
            }
        }
    }

    fn connect(&mut self, host: &str) -> Result<Result<(), String>, Stop> {
        let t = match Target::of(host) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        let known = Known::read(&t);
        let mut trusted = None;
        let (mut h, key) = loop {
            let k = match self.patient(ssh::open(&t, &known, trusted.as_ref()))? {
                Ok(Opened::Yes(h, k)) => break (h, k),
                Ok(Opened::Stranger(k)) => k,
                Err(e) => return Ok(Err(e)),
            };
            let print = k.fingerprint(HashAlg::Sha256);
            let other = match known.judge(&k) {
                Verdict::Revoked => return Ok(Err("This key of the server was revoked: do not trust the server.".into())),
                Verdict::Changed(old) => {
                    return Ok(Err(format!(
                        "THE KEY OF THE SERVER HAS CHANGED. Somebody may be listening between you and the server. \
                         The new key is {print}. If you know the reason of the change, delete {old}."
                    )))
                }
                Verdict::New { other } => other,
                Verdict::Good => false,
            };
            let mut text = format!("{} is not known yet. Its key is {} {print}.", t.host, k.algorithm());
            if other {
                text += " Another key is known for this server, so somebody may be listening between you and the server.";
            }
            self.question(Ask::Confirm { title: "Unknown server".into(), text: text + " Do you trust it?" })?;
            if let Err(e) = ssh::learn(&t, &k) {
                self.broken(&ssh::dir().join("known_hosts"), format!("The key could not be saved: {e}"))?;
            }
            trusted = Some(k);
        };
        let r = self.patient(h.authenticate_none(&t.user))?;
        let mut way = match r.map(Got::from) {
            Ok(Got::In) => Way::In,
            Ok(Got::More { methods, .. }) => Way::Next(methods),
            Err(e) => return Ok(Err(e.to_string())),
        };
        let mut steps = vec![];
        #[allow(clippy::type_complexity)]
        let stages: [fn(&mut Worker, &mut _, &Target, &str, &mut Vec<Step>, &MethodSet) -> _; 3] =
            [Worker::by_key, Worker::by_questions, Worker::by_password];
        for s in stages {
            let Way::Next(m) = &way else { break };
            let m = m.clone();
            match s(self, &mut h, &t, host, &mut steps, &m)? {
                Ok(Some(w)) => way = w,
                Ok(None) => {}
                Err(e) => return Ok(Err(e)),
            }
        }
        if let Way::Next(_) = way {
            return Ok(Err(format!("The server did not let {} in", t.user)));
        }
        Ok(match self.patient(remote::start(h))? {
            Ok(c) => {
                remote::keep(host, c, Past { target: t, key, steps });
                Ok(())
            }
            Err(e) => Err(e),
        })
    }

    /// `None`: this stage did not bring the login forward.
    fn by_key(
        &mut self,
        h: &mut russh::client::Handle<ssh::Client>,
        t: &Target,
        _host: &str,
        steps: &mut Vec<Step>,
        m: &MethodSet,
    ) -> Result<Result<Option<Way>, String>, Stop> {
        if !ssh::offers(m, MethodKind::PublicKey) {
            return Ok(Ok(None));
        }
        let agent = self.patient(ssh::agent_keys(t))?;
        let mut tried = vec![];
        for k in agent {
            tried.push(k.key_data().clone());
            // The agent may refuse a key; the others can still be good.
            let s = Step::Agent(k);
            if let Ok(Some(w)) = self.step(h, t, s, steps)? {
                return Ok(Ok(Some(w)));
            }
        }
        for p in &t.keys {
            if !p.is_file() {
                if t.chosen {
                    self.broken(p, "This key file of the SSH settings does not exist")?;
                }
                continue;
            }
            let mut key = russh::keys::load_secret_key(p, None);
            let mut again = false;
            while let Err(russh::keys::Error::KeyIsEncrypted) = key {
                let text = if again { "The passphrase is wrong, or the file is damaged." } else { "Leave it empty to log in without this key." };
                let v = self.prompt("SSH key", text.into(), vec![(format!("Passphrase of {}", p.display()), false)])?;
                let Some(pass) = v.first().filter(|p| !p.is_empty()) else { break };
                key = match russh::keys::load_secret_key(p, Some(pass)) {
                    Err(_) => Err(russh::keys::Error::KeyIsEncrypted),
                    k => k,
                };
                again = true;
            }
            match key {
                Ok(k) if tried.contains(k.public_key().key_data()) => {}
                Ok(k) => match self.step(h, t, Step::Key(Arc::new(k)), steps)? {
                    Ok(None) => {}
                    r => return Ok(r),
                },
                Err(russh::keys::Error::KeyIsEncrypted) => {}
                Err(e) => self.broken(p, format!("The key file cannot be used: {e}"))?,
            }
        }
        Ok(Ok(None))
    }

    fn step(
        &mut self,
        h: &mut russh::client::Handle<ssh::Client>,
        t: &Target,
        s: Step,
        steps: &mut Vec<Step>,
    ) -> Result<Result<Option<Way>, String>, Stop> {
        Ok(match self.patient(ssh::try_step(h, &t.user, &s))? {
            Ok(Got::In) => {
                steps.push(s);
                Ok(Some(Way::In))
            }
            Ok(Got::More { methods, good: true }) => {
                steps.push(s);
                Ok(Some(Way::Next(methods)))
            }
            Ok(Got::More { .. }) => Ok(None),
            Err(e) => Err(e),
        })
    }

    fn by_questions(
        &mut self,
        h: &mut russh::client::Handle<ssh::Client>,
        t: &Target,
        host: &str,
        steps: &mut Vec<Step>,
        m: &MethodSet,
    ) -> Result<Result<Option<Way>, String>, Stop> {
        if !ssh::offers(m, MethodKind::KeyboardInteractive) {
            return Ok(Ok(None));
        }
        for _ in 0..3 {
            let mut said = vec![];
            let mut r = self.patient(h.authenticate_keyboard_interactive_start(&t.user, None))?;
            loop {
                match r {
                    Err(e) => return Ok(Err(e.to_string())),
                    Ok(Response::Success) => {
                        steps.push(Step::Typed(said));
                        return Ok(Ok(Some(Way::In)));
                    }
                    Ok(Response::Failure { remaining_methods, partial_success: true }) => {
                        steps.push(Step::Typed(said));
                        return Ok(Ok(Some(Way::Next(remaining_methods))));
                    }
                    // Refused without a question: the password may still work.
                    Ok(Response::Failure { .. }) if said.is_empty() => return Ok(Ok(None)),
                    Ok(Response::Failure { .. }) => break,
                    Ok(Response::InfoRequest { instructions, prompts, .. }) => {
                        let fields: Vec<_> = prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                        let v = if fields.is_empty() { vec![] } else { self.prompt(host, instructions, fields)? };
                        said.extend(v.iter().cloned());
                        let v = v.iter().map(|s| s.to_string()).collect();
                        r = self.patient(h.authenticate_keyboard_interactive_respond(v))?;
                    }
                }
            }
        }
        Ok(Ok(None))
    }

    fn by_password(
        &mut self,
        h: &mut russh::client::Handle<ssh::Client>,
        t: &Target,
        host: &str,
        steps: &mut Vec<Step>,
        m: &MethodSet,
    ) -> Result<Result<Option<Way>, String>, Stop> {
        if !ssh::offers(m, MethodKind::Password) {
            return Ok(Ok(None));
        }
        for i in 0..3 {
            let text = if i == 0 { "" } else { "The server did not accept this password." };
            let Some(p) = self.prompt(host, text.into(), vec![(format!("Password of {}", t.user), false)])?.pop() else { break };
            match self.step(h, t, Step::Password(p), steps)? {
                Ok(None) => {}
                r => return Ok(r),
            }
        }
        Ok(Ok(None))
    }

    /// Reads directories for panels. `again`: the panel is there already, so the nearest one that
    /// still exists is good, too.
    pub(super) fn visit(&mut self, goals: Vec<(usize, PathBuf)>, again: bool, out: &Arrivals) -> Res {
        let mut all = true;
        for (panel, goal) in goals {
            if !self.reach(&[&goal])? {
                all = false;
                continue;
            }
            self.progress.lock().unwrap().from = goal.to_string_lossy().into_owned();
            let list = self.retry(&goal, |_| {
                // The home directory has no name until the server tells it.
                let home = remote::split(&goal).is_some_and(|s| s.1.is_empty());
                let mut dir = if home { remote::canonical(&goal)? } else { goal.clone() };
                loop {
                    match (remote::entries(&dir), remote::parent(&dir)) {
                        (Err(e), Some(up)) if again && e.kind() == std::io::ErrorKind::NotFound => dir = up,
                        (r, _) => return Ok((dir, r?)),
                    }
                }
            })?;
            match list {
                Some((dir, list)) => out.lock().unwrap().push(Arrived { panel, dir, list }),
                None => all = false,
            }
        }
        Ok(all)
    }

    /// Copies out of an archive to a server, by way of this computer.
    pub(super) fn unpack_far(&mut self, archive: &Path, keys: Vec<String>, names: &[OsString], to: &Path, slash: bool) -> Res {
        self.warn_of_disk(to)?;
        let t = match TempDir::new() {
            Ok(t) => t,
            Err(e) => return self.refuse(archive, &e.to_string()),
        };
        let picks = keys.into_iter().zip(names.iter().map(|n| t.path().join(n))).collect();
        let all = self.unpack_some(archive, picks)?;
        let names: Vec<OsString> = names.iter().filter(|n| vfs::exists(&t.path().join(n))).cloned().collect();
        Ok(self.far(super::Kind::Move, t.path(), &names, to, slash)? && all)
    }

    /// The way between an archive and a container leads through the disk.
    fn warn_of_disk(&mut self, p: &Path) -> Result<(), Stop> {
        if safe::is(p) {
            let text = "Between an archive and a container the files are on the disk for a while, not encrypted. Go on?";
            self.question(Ask::Confirm { title: "Encrypted container".into(), text: text.into() })?;
        }
        Ok(())
    }

    /// Copies from a server into an archive.
    pub(super) fn add_far(&mut self, from: Vec<PathBuf>, to: super::Dest, delete: bool) -> Res {
        self.warn_of_disk(from.first().map_or(Path::new(""), |p| p))?;
        let t = match TempDir::new() {
            Ok(t) => t,
            Err(e) => return self.refuse(&to.archive, &e.to_string()),
        };
        self.kind = super::Kind::Copy;
        let mut here = vec![];
        let mut all = true;
        for p in &from {
            let dst = t.path().join(p.file_name().unwrap_or_default());
            all &= self.transfer_top(p, &dst)?;
            if vfs::exists(&dst) {
                here.push(dst);
            }
        }
        self.kind = super::Kind::Change;
        if here.is_empty() || !self.change(super::Change::Add { from: here, to, delete: false, replace: false })? || !all {
            return Ok(false);
        }
        if delete {
            for p in &from {
                all &= self.delete(p, false)?;
            }
        }
        Ok(all)
    }

    /// Copies or moves where at least one side is a server.
    pub(super) fn far(&mut self, kind: super::Kind, dir: &Path, names: &[OsString], to: &Path, slash: bool) -> Res {
        if !self.reach(&[dir, to])? {
            return Ok(false);
        }
        self.kind = kind;
        match super::plan_to(dir, names, to.into(), slash) {
            Ok(items) => self.run(items),
            Err(e) => self.refuse(to, &e),
        }
    }

    /// Writes an edited file back. `old`: what it was like when it was fetched.
    pub(super) fn send_back(&mut self, file: &Path, to: &Path, old: Option<super::Info>) -> Res {
        if !self.reach(&[to])? {
            return Ok(false);
        }
        self.kind = super::Kind::Copy;
        // The file that a link leads to is written, not the link.
        let to = vfs::canonical(to).ok().filter(|p| vfs::exists(p)).unwrap_or_else(|| to.into());
        if let Ok(m) = vfs::lstat(&to) {
            self.mode = m.mode;
            if old == Some((m.len, m.time)) {
                self.exists = Some(true);
            }
        }
        self.transfer_top(file, &to)
    }

    pub(super) fn make_dir(&mut self, p: &Path) -> Res {
        if !self.reach(&[p])? {
            return Ok(false);
        }
        if vfs::exists(p) {
            return self.refuse(p, "A file or directory with this name already exists");
        }
        Ok(self.retry(p, |_| vfs::create_dir_all(p))?.is_some())
    }
}
