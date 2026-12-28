//! Work on whole encrypted containers: making and opening them, their keys, their space.
use super::login::{Arrived, Arrivals, Reply};
use super::{Answer, Ask, Res, Stop, Worker};
use crate::secret::Secret;
use crate::{platform, remote, safe};
use hc_vault::{Error, Identity, Kdf, NewSlot, Password, PublicKey, Recovery, SlotKind, Unlock, Vault, Verdict};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Memory in KiB that a password may take without a question.
const FREE: u32 = 2 << 20;

pub enum Task {
    /// Makes a container in this directory and shows it.
    Create(PathBuf),
    Open(PathBuf),
    AddPassword(String),
    /// Lets the owner of a public key in; files are looked for in the directory.
    AddPerson(String, PathBuf),
    AddRecovery(String),
    RemoveKey(String, usize),
    Compact(String),
    Verify(String),
    /// New master key, everything is encrypted again.
    Rekey(String),
    /// Makes the key pair of the user, or writes the public key again into this directory.
    MyKey(PathBuf),
}

fn kdf() -> Kdf {
    // The tests must not take a gigabyte each time.
    if cfg!(test) { Kdf { kib: 64, passes: 1, lanes: 1 } } else { Kdf::default() }
}

fn my_key() -> PathBuf {
    platform::config_dir().join("my.hck")
}

/// What was typed at the questions, kept until it has been used.
struct Typed {
    pass: Password,
    recovery: Option<Recovery>,
}

impl Worker {
    pub(super) fn safe(&mut self, t: Task, panel: usize, out: &Arrivals) -> Res {
        match t {
            Task::Create(dir) => match self.create_safe(&dir)? {
                Some(v) => self.show_safe(v, panel, out),
                None => Ok(false),
            },
            Task::Open(p) => self.open_safe(&p, panel, out),
            Task::MyKey(dir) => self.make_my_key(&dir),
            Task::AddPassword(n) => {
                let v = self.opened(&n)?;
                let Some(p) = self.new_password("New password", "Another password that opens the container.", true)? else {
                    return Ok(false);
                };
                self.say("Preparing the password...");
                self.tried(&n, v.add_slot(&NewSlot::Password(&p, kdf()), "Password"))
            }
            Task::AddPerson(n, dir) => self.add_person(&n, &dir),
            Task::AddRecovery(n) => {
                let v = self.opened(&n)?;
                let r = Recovery::generate();
                let r = r.and_then(|r| v.add_slot(&NewSlot::Recovery(&r), "Recovery key").map(|_| self.show_recovery(&r)));
                self.tried(&n, r)
            }
            Task::RemoveKey(n, slot) => {
                let v = self.opened(&n)?;
                let Some(s) = v.slots().into_iter().find(|s| s.number == slot) else { return Ok(false) };
                self.confirm(
                    "Remove a key",
                    &format!(
                        "\"{}\" will not open the container any more. Copies made earlier still open with it. \
                         If it has got into the wrong hands, use \"Encrypt everything again\" too. Go on?",
                        s.label
                    ),
                )?;
                self.tried(&n, v.remove_slot(slot))
            }
            Task::Compact(n) => {
                let v = self.opened(&n)?;
                self.progress.lock().unwrap().total = v.space().0;
                let r = v.compact(&mut self.meter(&n));
                self.tried(&n, r)
            }
            Task::Verify(n) => {
                let v = self.opened(&n)?;
                self.progress.lock().unwrap().total = v.space().0;
                let r = v.verify(&mut self.meter(&n));
                if let Ok(bad) = &r {
                    let mut g = self.report.lock().unwrap();
                    if bad.is_empty() {
                        g.push("Everything in the container is whole.".into());
                    } else {
                        g.push("These are damaged:".into());
                        g.extend(bad.iter().cloned());
                    }
                }
                self.tried(&n, r)
            }
            Task::Rekey(n) => self.rekey_safe(&n),
        }
    }

    fn say(&self, s: &str) {
        self.progress.lock().unwrap().from = s.into();
    }

    fn meter(&self, name: &str) -> impl FnMut(u64, u64) -> bool {
        self.say(name);
        let (p, c) = (self.progress.clone(), self.cancel.clone());
        move |done, total| {
            let mut g = p.lock().unwrap();
            (g.done, g.total) = (done, total);
            drop(g);
            !c.stopped()
        }
    }

    /// An error is shown; trying again would not help.
    fn tried<T>(&mut self, name: &str, r: hc_vault::Result<T>) -> Res {
        match r {
            Ok(_) => Ok(true),
            Err(Error::Stopped) => Err(Stop),
            Err(e) => {
                let what = match e {
                    Error::Busy => "Files of the container are in use. Close the viewers and wait for the other jobs.".into(),
                    e => e.to_string(),
                };
                self.question(Ask::Broken { path: name.into(), what })?;
                Ok(false)
            }
        }
    }

    fn opened(&mut self, name: &str) -> Result<Arc<Vault>, Stop> {
        safe::get(name).ok_or(Stop)
    }

    /// Goes on only if the user agrees.
    fn confirm(&mut self, title: &str, text: &str) -> Result<(), Stop> {
        match self.question(Ask::Confirm { title: title.into(), text: text.into() })? {
            Answer::Yes => Ok(()),
            _ => Err(Stop),
        }
    }

    fn fields(&mut self, title: &str, text: &str, fields: &[(&str, bool)]) -> Result<Vec<Secret>, Stop> {
        let reply = Reply::default();
        let fields = fields.iter().map(|f| (f.0.to_string(), f.1)).collect();
        self.question(Ask::Prompt { title: title.into(), text: text.into(), fields, reply: reply.clone() })?;
        Ok(reply.take())
    }

    fn key_file(&mut self, path: &str) -> Result<Option<Option<Zeroizing<Vec<u8>>>>, Stop> {
        let path = path.trim().trim_matches('"');
        if path.is_empty() {
            return Ok(Some(None));
        }
        match std::fs::read(path) {
            Ok(b) => Ok(Some(Some(Zeroizing::new(b)))),
            Err(e) => {
                self.question(Ask::Broken { path: path.into(), what: e.to_string() })?;
                Ok(None)
            }
        }
    }

    /// Asks until the two are the same. `None` if the key file cannot be read.
    fn new_password(&mut self, title: &str, text: &str, with_file: bool) -> Result<Option<Password>, Stop> {
        let mut note = String::new();
        loop {
            let mut f = vec![("Password", false), ("The same again", false)];
            if with_file {
                f.push(("Key file, if one is to be needed too", true));
            }
            let v = self.fields(title, &format!("{note}{text}"), &f)?;
            if v[0].is_empty() {
                note = "The password is empty. ".into();
            } else if **v[0] != **v[1] {
                note = "The two passwords were not the same. ".into();
            } else {
                let Some(file) = self.key_file(v.get(2).map_or("", |s| s.as_str()))? else { return Ok(None) };
                return Ok(Some(Password::new(&v[0], file.as_ref().map(|f| &f[..]))));
            }
        }
    }

    fn show_recovery(&self, r: &Recovery) {
        let mut g = self.report.lock().unwrap();
        g.push("The recovery key opens the container without the password.".into());
        g.push("Write it down or print it. It is not shown again.".into());
        g.push(String::new());
        g.push(r.to_text().to_string());
    }

    fn create_safe(&mut self, dir: &Path) -> Result<Option<Arc<Vault>>, Stop> {
        let v = self.fields("New container", "", &[("Name of the container", true)])?;
        let name = v[0].trim().to_string();
        if name.is_empty() {
            return Ok(None);
        }
        let mut path = platform::normalize(&dir.join(&name));
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("hcv")) {
            path.as_mut_os_string().push(".hcv");
        }
        if path.exists() {
            self.refuse(&path, "A file or directory with this name already exists")?;
            return Ok(None);
        }
        let Some(p) = self.new_password(
            "New container",
            "Without the password or the recovery key nobody can open the container, neither can we.",
            true,
        )?
        else {
            return Ok(None);
        };
        self.say("Preparing the password...");
        let r = Recovery::generate().and_then(|r| {
            let s = [(NewSlot::Password(&p, kdf()), "Password"), (NewSlot::Recovery(&r), "Recovery key")];
            Ok((Vault::create(&path, &s)?, r))
        });
        match r {
            Ok((v, r)) => {
                self.show_recovery(&r);
                Ok(Some(v))
            }
            e => self.tried(&path.to_string_lossy(), e).map(|_| None),
        }
    }

    fn show_safe(&mut self, v: Arc<Vault>, panel: usize, out: &Arrivals) -> Res {
        let name = safe::keep(v);
        let r = self.arrive_in(&name, panel, out);
        if !matches!(r, Ok(true)) {
            // No panel would close it.
            let _ = safe::close(&name);
        }
        r
    }

    fn arrive_in(&mut self, name: &str, panel: usize, out: &Arrivals) -> Res {
        let dir = safe::root(name);
        match remote::entries(&dir) {
            Ok(list) => {
                out.lock().unwrap().push(Arrived { panel, dir, list });
                Ok(true)
            }
            Err(e) => self.refuse(&dir, &e.to_string()),
        }
    }

    fn open_safe(&mut self, path: &Path, panel: usize, out: &Arrivals) -> Res {
        let shown = path.to_string_lossy().into_owned();
        if let Some(n) = safe::at_file(path) {
            return self.arrive_in(&n, panel, out);
        }
        let Some(path) = self.retry(path, |_| path.canonicalize())? else { return Ok(false) };
        let kinds = match Vault::kinds(&path) {
            Ok(k) => k,
            Err(Error::Busy) => return self.refuse(&path, "Another program is using this container"),
            e => return self.tried(&shown, e),
        };
        let with_file = kinds.contains(&SlotKind::PasswordAndFile);
        let mine = kinds.contains(&SlotKind::PublicKey).then(|| std::fs::read(my_key()).ok()).flatten();
        let what = if mine.is_some() { "Password, recovery key, or the password of your private key" } else { "Password or recovery key" };
        let mut note = "";
        let (v, opened) = loop {
            let mut f = vec![(what, false)];
            if with_file {
                f.push(("Key file, if it is needed", true));
            }
            let a = self.fields("Encrypted container", &format!("{note}{}", platform_name(&path)), &f)?;
            let Some(file) = self.key_file(a.get(1).map_or("", |s| s.as_str()))? else { continue };
            let t = Typed { pass: Password::new(&a[0], file.as_ref().map(|f| &f[..])), recovery: Recovery::from_text(&a[0]) };
            self.say("Checking the password...");
            let mut r = self.try_open(&path, &t, mine.as_deref(), FREE);
            if let Err(Error::Costly(mib)) = r {
                self.confirm("Encrypted container", &format!("Checking the password takes {mib} MiB of memory. Go on?"))?;
                r = self.try_open(&path, &t, mine.as_deref(), u32::MAX);
            }
            match r {
                Ok(v) => break v,
                Err(Error::WrongKey) => note = "This does not open it. ",
                Err(Error::Busy) => return self.refuse(&path, "Another program is using this container"),
                e => return self.tried(&shown, e),
            }
        };
        let old = match safe::seen().check(&v.mark()) {
            Verdict::Older(n) => Some(format!(
                "This is an old copy: this computer has seen the container {n} changes later. Somebody may have put \
                 it back. Open it?"
            )),
            Verdict::Forked => Some(
                "This is not the copy that was here before: two copies were changed separately. Open it?".to_string(),
            ),
            _ => None,
        };
        if let Some(t) = old {
            self.confirm("Encrypted container", &t)?;
        }
        let _ = safe::seen().record(&v.mark());
        if opened.cut {
            self.report.lock().unwrap().push("The end of the container is missing. It is open for reading only.".into());
        } else if v.readonly() {
            self.report.lock().unwrap().push("The container is open for reading only.".into());
        }
        self.show_safe(v, panel, out)
    }

    /// One line is enough for the user: it is clear from the content what they typed.
    fn try_open(&self, p: &Path, t: &Typed, mine: Option<&[u8]>, free: u32) -> hc_vault::Result<(Arc<Vault>, hc_vault::Opened)> {
        if let Some(r) = &t.recovery {
            return Vault::open(p, &Unlock::Recovery(r), free, true);
        }
        let r = Vault::open(p, &Unlock::Password(&t.pass), free, true);
        match (&r, mine) {
            (Err(Error::WrongKey), Some(f)) => {
                let id = Identity::from_file(f, &t.pass, free)?;
                Vault::open(p, &Unlock::Identity(&id), free, true)
            }
            _ => r,
        }
    }

    fn add_person(&mut self, name: &str, dir: &Path) -> Res {
        let v = self.opened(name)?;
        let a = self.fields("Add a person", "", &[("Their public key file (.hcvpub)", true)])?;
        let p = platform::normalize(&dir.join(a[0].trim().trim_matches('"')));
        let Some(text) = self.retry(&p, |_| std::fs::read_to_string(&p))? else { return Ok(false) };
        let k = match PublicKey::from_text(&text) {
            Ok(k) => k,
            Err(_) => return self.refuse(&p, "This is not a public key"),
        };
        self.confirm(
            "Add a person",
            &format!(
                "{} will be able to read and change everything in the container. The key must be really theirs: compare \
                 this with them, for example on the phone. {} Is it the same?",
                if k.name.is_empty() { "The owner of this key" } else { &k.name },
                k.fingerprint()
            ),
        )?;
        let label = if k.name.is_empty() { "Public key" } else { &k.name };
        self.tried(name, v.add_slot(&NewSlot::PublicKey(&k), label))
    }

    fn rekey_safe(&mut self, name: &str) -> Res {
        let v = self.opened(name)?;
        self.confirm(
            "Encrypt everything again",
            "The container gets new keys. Old passwords and recovery keys will not open it; the people you have added \
             still can, so remove those first who should not. It needs as much free space as the container. Go on?",
        )?;
        let Some(p) = self.new_password("Encrypt everything again", "The new password of the container.", true)? else {
            return Ok(false);
        };
        self.say("Preparing the password...");
        let r = Recovery::generate().and_then(|r| {
            let s = [(NewSlot::Password(&p, kdf()), "Password"), (NewSlot::Recovery(&r), "Recovery key")];
            v.rekey(&s, true, &mut self.meter(name))?;
            self.show_recovery(&r);
            Ok(())
        });
        self.tried(name, r)
    }

    fn make_my_key(&mut self, dir: &Path) -> Res {
        let at = my_key();
        let mut new = None;
        if !at.exists() {
            let Some(p) = self.new_password(
                "My key",
                "Others can add your public key to their containers, and you open them with your private key. This \
                 password protects the private key on this computer.",
                false,
            )?
            else {
                return Ok(false);
            };
            self.say("Preparing the password...");
            let f = Identity::generate().and_then(|id| id.to_file(&p, kdf()));
            match f {
                Ok(f) => new = Some(f),
                e => return self.tried("My key", e),
            }
        }
        let a = self.fields("My key", "", &[("Your name, as others will see it", true)])?;
        let name = a[0].trim().to_string();
        if let Some(f) = new {
            if self.retry(&at, |_| write_private(&at, &f))?.is_none() {
                return Ok(false);
            }
        }
        let Some(f) = self.retry(&at, |_| std::fs::read(&at))? else { return Ok(false) };
        let k = match Identity::public_of_file(&f, &name) {
            Ok(k) => k,
            e => return self.tried(&at.to_string_lossy(), e),
        };
        let file: String = name.chars().map(|c| if c.is_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
        let to = dir.join(format!("{}.hcvpub", if file.trim_matches(['.', ' ']).is_empty() { "my" } else { file.trim() }));
        if to.exists() {
            self.confirm("My key", &format!("{} exists. Replace it?", to.display()))?;
        }
        if self.retry(&to, |_| std::fs::write(&to, k.to_text()))?.is_none() {
            return Ok(false);
        }
        self.report.lock().unwrap().extend([
            format!("Your public key: {}", to.file_name().unwrap_or_default().to_string_lossy()),
            "Send it to others. They should compare this with you:".into(),
            k.fingerprint(),
            String::new(),
            "Your private key; keep a copy of it in a safe place:".into(),
            at.to_string_lossy().into_owned(),
        ]);
        Ok(true)
    }
}

fn platform_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Only the user can read it, and an existing key is never replaced.
fn write_private(p: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(p)?;
    std::io::Write::write_all(&mut f, data)?;
    f.sync_all()
}
