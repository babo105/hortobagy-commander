//! Logging in to SSH servers: the settings and the known hosts of OpenSSH, and the ways of login.
use crate::platform;
use crate::remote::{self, Conn};
use crate::secret::Secret;
use data_encoding::BASE64;
use hmac::{KeyInit, Mac};
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse as Answer};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{MethodKind, MethodSet};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn dir() -> PathBuf {
    std::env::var_os("HC_SSH").map(PathBuf::from).unwrap_or_else(|| platform::home().join(".ssh"))
}

/// `*` and `?` as OpenSSH uses them, with `!` for exceptions.
fn matches(patterns: &str, name: &str) -> bool {
    let mut hit = false;
    for p in patterns.split([',', ' ', '\t']).filter(|p| !p.is_empty()) {
        let (not, p) = p.strip_prefix('!').map_or((false, p), |p| (true, p));
        let same = match p.strip_prefix("|1|") {
            Some(h) => hashed(h, name).unwrap_or(false),
            None => glob(&p.to_lowercase(), name),
        };
        if same && not {
            return false;
        }
        hit |= same;
    }
    hit
}

fn glob(p: &str, s: &str) -> bool {
    match p.chars().next() {
        None => s.is_empty(),
        Some('*') => s.char_indices().map(|(i, _)| i).chain([s.len()]).any(|i| glob(p.trim_start_matches('*'), &s[i..])),
        Some(c) => s.chars().next().is_some_and(|d| (c == '?' || c == d) && glob(&p[c.len_utf8()..], &s[d.len_utf8()..])),
    }
}

/// Names in `known_hosts` can be hidden behind a hash.
fn hashed(h: &str, name: &str) -> Option<bool> {
    let (salt, hash) = h.split_once('|')?;
    let salt = BASE64.decode(salt.as_bytes()).ok()?;
    let mut m = <hmac::Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&salt).ok()?;
    m.update(name.as_bytes());
    Some(m.verify_slice(&BASE64.decode(hash.as_bytes()).ok()?).is_ok())
}

/// Where a host name leads, after the settings in `~/.ssh/config`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub user: String,
    pub host: String,
    pub port: u16,
    pub keys: Vec<PathBuf>,
    /// The keys come from the settings, not from the usual places.
    pub chosen: bool,
    /// The agent may offer only the keys above.
    pub only: bool,
}

impl Target {
    pub fn of(name: &str) -> Result<Target, String> {
        Target::with(name, &std::fs::read_to_string(dir().join("config")).unwrap_or_default())
    }

    fn with(name: &str, config: &str) -> Result<Target, String> {
        let (user, rest) = name.rsplit_once('@').map_or((None, name), |(u, h)| (Some(u.to_string()), h));
        let (host, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((h, p)) => (h, p.strip_prefix(':')),
            None if rest.matches(':').count() == 1 => rest.split_once(':').map(|(h, p)| (h, Some(p))).unwrap(),
            None => (rest, None),
        };
        let port = port.map(|p| p.parse().map_err(|_| format!("{p} is not a port number"))).transpose()?;
        if host.is_empty() {
            return Err("There is no host name".into());
        }
        let mut t = Target { host: host.to_lowercase(), port: port.unwrap_or(0), user: user.unwrap_or_default(), ..Target::default() };
        let mut real = None;
        let mut on = true;
        for l in config.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let Some((k, v)) = l.split_once([' ', '\t', '=']) else { continue };
            let v = v.trim_start_matches([' ', '\t', '=']).trim().trim_matches('"');
            // The first value found counts, as in OpenSSH.
            match (k.to_lowercase().as_str(), on) {
                ("host", _) => on = matches(v, &t.host),
                // Its conditions are not known here.
                ("match", _) => on = v.eq_ignore_ascii_case("all"),
                ("hostname", true) if real.is_none() => real = Some(v.replace("%h", &t.host)),
                ("user", true) if t.user.is_empty() => t.user = v.into(),
                ("port", true) if t.port == 0 => t.port = v.parse().map_err(|_| format!("{v} is not a port number"))?,
                ("identityfile", true) if !v.eq_ignore_ascii_case("none") => t.keys.push(v.into()),
                ("identitiesonly", true) => t.only |= v.eq_ignore_ascii_case("yes"),
                ("proxyjump" | "proxycommand", true) if !v.eq_ignore_ascii_case("none") => {
                    return Err("The SSH settings lead to this host through another one, which is not possible here yet".into());
                }
                _ => {}
            }
        }
        t.host = real.unwrap_or(t.host);
        if t.port == 0 {
            t.port = 22;
        }
        if t.user.is_empty() {
            t.user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
        }
        t.chosen = !t.keys.is_empty();
        if t.chosen {
            for k in &mut t.keys {
                let s = k.to_string_lossy().replace("%d", &platform::home().to_string_lossy()).replace("%h", &t.host).replace("%r", &t.user);
                *k = match s.strip_prefix('~') {
                    Some(r) => platform::home().join(r.trim_start_matches(['/', '\\'])),
                    None => s.into(),
                };
            }
        } else {
            t.keys = ["id_ed25519", "id_ecdsa", "id_rsa"].map(|n| dir().join(n)).into();
        }
        Ok(t)
    }

    /// The name in `known_hosts`.
    fn known_as(&self) -> String {
        let h = self.host.to_lowercase();
        if self.port == 22 { h } else { format!("[{h}]:{}", self.port) }
    }
}

/// Hosts with a name of their own in `~/.ssh/config`.
pub fn hosts() -> Vec<String> {
    let s = std::fs::read_to_string(dir().join("config")).unwrap_or_default();
    let lines = s.lines().filter_map(|l| l.trim().split_once([' ', '\t', '='])).filter(|l| l.0.eq_ignore_ascii_case("host"));
    let names = lines.flat_map(|l| l.1.split([' ', '\t', '='])).filter(|n| !n.is_empty() && !n.contains(['*', '?', '!', '"']));
    names.map(String::from).collect()
}

// ---------------------------------------------------------------- the key of the server

/// What `known_hosts` tells about a server.
#[derive(Default)]
pub struct Known {
    /// Key, file and line.
    keys: Vec<(PublicKey, String)>,
    revoked: Vec<PublicKey>,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Good,
    /// `other`: a key of another kind is known, and this can be an attack.
    New { other: bool },
    /// The place of the old key.
    Changed(String),
    Revoked,
}

impl Known {
    pub fn read(t: &Target) -> Known {
        let mut k = Known::default();
        let mut files = vec![dir().join("known_hosts")];
        if cfg!(unix) {
            files.push("/etc/ssh/ssh_known_hosts".into());
        }
        for f in files {
            let s = std::fs::read(&f).unwrap_or_default();
            k.add(&String::from_utf8_lossy(&s), &f.display().to_string(), &t.known_as());
        }
        k
    }

    fn add(&mut self, text: &str, file: &str, name: &str) {
        for (i, l) in text.lines().enumerate() {
            let mut w = l.split_ascii_whitespace().peekable();
            let mark = w.next_if(|w| w.starts_with('@'));
            let (Some(hosts), Some(kind), Some(key)) = (w.next(), w.next(), w.next()) else { continue };
            if hosts.starts_with('#') || !matches(hosts, name) {
                continue;
            }
            let Ok(key) = PublicKey::from_openssh(&format!("{kind} {key}")) else { continue };
            match mark {
                None => self.keys.push((key, format!("line {} of {file}", i + 1))),
                Some("@revoked") => self.revoked.push(key),
                // Certificates are not used here.
                Some(_) => {}
            }
        }
    }

    pub fn judge(&self, key: &PublicKey) -> Verdict {
        let same = |k: &PublicKey| k.key_data() == key.key_data();
        if self.revoked.iter().any(same) {
            return Verdict::Revoked;
        }
        if self.keys.iter().any(|k| same(&k.0)) {
            return Verdict::Good;
        }
        match self.keys.iter().find(|k| k.0.algorithm() == key.algorithm()) {
            Some(k) => Verdict::Changed(k.1.clone()),
            None => Verdict::New { other: !self.keys.is_empty() },
        }
    }
}

pub fn learn(t: &Target, key: &PublicKey) -> std::io::Result<()> {
    use std::io::Write;
    let d = dir();
    if !d.is_dir() {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.recursive(true).create(&d)?;
    }
    let p = d.join("known_hosts");
    let whole = std::fs::read(&p).map_or(true, |b| b.is_empty() || b.ends_with(b"\n"));
    let text = key.to_openssh().map_err(std::io::Error::other)?;
    let mut words = text.split(' ');
    let line = format!("{}{} {} {}\n", if whole { "" } else { "\n" }, t.known_as(), words.next().unwrap_or(""), words.next().unwrap_or(""));
    std::fs::OpenOptions::new().append(true).create(true).open(p)?.write_all(line.as_bytes())
}

pub struct Client {
    trusted: Vec<PublicKey>,
    seen: Arc<Mutex<Option<PublicKey>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, russh::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else { return Ok(false) };
        *self.seen.lock().unwrap() = Some(key.clone());
        Ok(self.trusted.iter().any(|k| k.key_data() == key.key_data()))
    }
}

pub enum Opened {
    Yes(Handle<Client>, PublicKey),
    /// The server has a key that is not trusted; nothing was sent to it.
    Stranger(PublicKey),
}

/// Connects without logging in. `trusted`: besides the keys in `known`.
pub async fn open(t: &Target, known: &Known, trusted: Option<&PublicKey>) -> Result<Opened, String> {
    let mut cfg = client::Config::default();
    cfg.keepalive_interval = Some(Duration::from_secs(15));
    cfg.nodelay = true;
    // Tells no more than needed.
    cfg.client_id = russh::SshId::Standard(Cow::Borrowed("SSH-2.0-HortobagyCommander"));
    // A server with several keys is asked for one that is known.
    let have = |a: &Algorithm| {
        let mut keys = known.keys.iter().map(|k| k.0.algorithm()).chain(trusted.map(|k| k.algorithm()));
        // A key of RSA goes with several kinds of signature.
        keys.any(|k| k == *a || matches!((&k, a), (Algorithm::Rsa { .. }, Algorithm::Rsa { .. })))
    };
    cfg.preferred.key.to_mut().sort_by_key(|a| !have(a));
    let seen = Arc::new(Mutex::new(None));
    let good = known.keys.iter().map(|k| k.0.clone()).filter(|k| known.judge(k) == Verdict::Good);
    let c = Client { trusted: good.chain(trusted.cloned()).collect(), seen: seen.clone() };
    let addr = (t.host.as_str(), t.port);
    let r = tokio::time::timeout(Duration::from_secs(30), client::connect(Arc::new(cfg), addr, c)).await;
    let key = seen.lock().unwrap().take();
    match (r, key) {
        (Err(_), _) => Err("The server does not answer".into()),
        (Ok(Ok(h)), Some(k)) => Ok(Opened::Yes(h, k)),
        (Ok(Err(russh::Error::UnknownKey)), Some(k)) => Ok(Opened::Stranger(k)),
        (Ok(Err(e)), _) => Err(e.to_string()),
        (Ok(Ok(_)), None) => Err("The server showed no key".into()),
    }
}

// ---------------------------------------------------------------- the user

/// A way of login that worked. Often one is enough, some servers want two.
#[derive(Clone)]
pub enum Step {
    Agent(PublicKey),
    Key(Arc<PrivateKey>),
    Typed(Vec<Secret>),
    Password(Secret),
}

pub struct Past {
    pub target: Target,
    pub key: PublicKey,
    pub steps: Vec<Step>,
}

pub enum Got {
    In,
    /// The step was accepted if `good`, but the server wants one of these, too.
    More { methods: MethodSet, good: bool },
}

impl From<AuthResult> for Got {
    fn from(r: AuthResult) -> Got {
        match r {
            AuthResult::Success => Got::In,
            AuthResult::Failure { remaining_methods, partial_success } => Got::More { methods: remaining_methods, good: partial_success },
        }
    }
}

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn agent() -> Option<Agent> {
    #[cfg(unix)]
    return AgentClient::connect_env().await.ok().map(AgentClient::dynamic);
    #[cfg(windows)]
    {
        if let Ok(a) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            return Some(a.dynamic());
        }
        AgentClient::connect_pageant().await.ok().map(AgentClient::dynamic)
    }
}

/// Keys that the agent can use for this host.
pub async fn agent_keys(t: &Target) -> Vec<PublicKey> {
    let Some(mut a) = agent().await else { return vec![] };
    let list = a.request_identities().await.unwrap_or_default();
    let mine: Vec<PublicKey> = t
        .keys
        .iter()
        .filter_map(|p| {
            let mut n = p.clone().into_os_string();
            n.push(".pub");
            PublicKey::from_openssh(std::fs::read_to_string(n).ok()?.trim()).ok()
        })
        .collect();
    let mut keys: Vec<PublicKey> = list
        .into_iter()
        .filter_map(|i| match i {
            AgentIdentity::PublicKey { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    let known = |k: &PublicKey| mine.iter().any(|m| m.key_data() == k.key_data());
    keys.retain(|k| !t.only || known(k));
    // Servers count the attempts, so the likely ones go first.
    keys.sort_by_key(|k| !known(k));
    keys
}

pub async fn try_step(h: &mut Handle<Client>, user: &str, s: &Step) -> Result<Got, String> {
    let e = |e: russh::Error| e.to_string();
    Ok(match s {
        Step::Password(p) => h.authenticate_password(user, p.as_str()).await.map_err(e)?.into(),
        Step::Key(k) => {
            let hash = if k.algorithm().is_rsa() { h.best_supported_rsa_hash().await.map_err(e)?.flatten() } else { None };
            h.authenticate_publickey(user, PrivateKeyWithHashAlg::new(k.clone(), hash)).await.map_err(e)?.into()
        }
        Step::Agent(k) => {
            let mut a = agent().await.ok_or("The SSH agent is not running")?;
            let hash = if k.algorithm().is_rsa() { h.best_supported_rsa_hash().await.map_err(e)?.flatten() } else { None };
            h.authenticate_publickey_with(user, k.clone(), hash, &mut a).await.map_err(|e| e.to_string())?.into()
        }
        Step::Typed(v) => {
            let mut r = h.authenticate_keyboard_interactive_start(user, None).await.map_err(e)?;
            let mut v = v.iter();
            loop {
                match r {
                    Answer::Success => return Ok(Got::In),
                    Answer::Failure { remaining_methods, partial_success } => {
                        return Ok(Got::More { methods: remaining_methods, good: partial_success });
                    }
                    Answer::InfoRequest { prompts, .. } => {
                        let a = v.by_ref().take(prompts.len()).map(|s| s.to_string()).collect::<Vec<_>>();
                        if a.len() < prompts.len() {
                            return Err("The server asks something new".into());
                        }
                        r = h.authenticate_keyboard_interactive_respond(a).await.map_err(e)?;
                    }
                }
            }
        }
    })
}

pub fn offers(m: &MethodSet, k: MethodKind) -> bool {
    m.contains(&k)
}

/// Connects once more, without a question. The server must have the same key as before.
pub async fn again(p: &Past) -> Result<Conn, String> {
    let Opened::Yes(mut h, _) = open(&p.target, &Known::default(), Some(&p.key)).await? else {
        return Err("the server has another key now".into());
    };
    let mut r: Got = h.authenticate_none(&p.target.user).await.map_err(|e| e.to_string())?.into();
    for s in &p.steps {
        if let Got::More { .. } = r {
            r = try_step(&mut h, &p.target.user, s).await?;
        }
    }
    match r {
        Got::In => remote::start(h).await,
        _ => Err("the login has to be repeated".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const B: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";

    #[test]
    fn known_hosts() {
        let key = |s: &str| PublicKey::from_openssh(s).unwrap();
        let judge = |file: &str, name: &str, k: &str| {
            let mut n = Known::default();
            n.add(file, "f", name);
            n.judge(&key(k))
        };
        let f = format!("# x\nalma,*.korte.hu,!nem.korte.hu {A}\n[alma]:2222 {B}\n@revoked rossz {A} me\n");
        assert_eq!(judge(&f, "alma", A), Verdict::Good);
        assert_eq!(judge(&f, "alma", B), Verdict::Changed("line 2 of f".into()));
        assert_eq!(judge(&f, "[alma]:2222", B), Verdict::Good);
        assert_eq!(judge(&f, "a.korte.hu", A), Verdict::Good);
        assert_eq!(judge(&f, "nem.korte.hu", A), Verdict::New { other: false });
        assert_eq!(judge(&f, "rossz", A), Verdict::Revoked);
        // The same name, hidden by OpenSSH.
        let h = format!("|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= {B}\n");
        assert_eq!(judge(&h, "example.com", B), Verdict::Good);
        assert_eq!(judge(&h, "example.org", B), Verdict::New { other: false });
    }

    #[test]
    fn settings_of_openssh() {
        let c = "User mindenki\nHost sajat *.belso\n  HostName 10.0.0.%h\n  Port=2200\n  User joe\n  IdentityFile ~/k\nHost ugro\n ProxyJump x\n";
        let t = Target::with("sajat", c).unwrap();
        assert_eq!((&t.host[..], t.port, &t.user[..], t.chosen), ("10.0.0.sajat", 2200, "mindenki", true));
        assert_eq!(t.keys, [platform::home().join("k")]);
        let t = Target::with("én@[::1]:22022", c).unwrap();
        assert_eq!((&t.host[..], t.port, &t.user[..], t.keys.len()), ("::1", 22022, "én", 3));
        assert!(Target::with("ugro", c).is_err() && Target::with("a:b", c).is_err() && Target::with("a@", c).is_err());
        assert_eq!(Target::with("h", "").unwrap().port, 22);
    }
}
