//! A small SFTP server for the tests. It shows a local directory as its root.
use russh::server::{Auth, Msg, Response, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use russh_sftp::protocol::*;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

pub struct Server {
    pub port: u16,
    /// Breaks all connections.
    pub cut: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Guest {
    root: PathBuf,
    channel: Option<Arc<Channel<Msg>>>,
    asks: bool,
}

/// Starts a server where `joe` has the password `titok`; with `asks` it wants a code, too.
pub fn start(root: &Path, asks: bool) -> Server {
    let mut key = [7; 32];
    getrandom::fill(&mut key).unwrap();
    let key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&key);
    let mut cfg = russh::server::Config::default();
    cfg.keys = vec![key.into()];
    cfg.auth_rejection_time = Duration::from_millis(1);
    let first = if asks { MethodKind::KeyboardInteractive } else { MethodKind::Password };
    cfg.methods = MethodSet::from(&[MethodKind::PublicKey, first][..]);
    let cfg = Arc::new(cfg);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let cut = Arc::new(AtomicBool::new(false));
    let (guest, c) = (Guest { root: root.into(), channel: None, asks }, cut.clone());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            l.set_nonblocking(true).unwrap();
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            let mut all = vec![];
            loop {
                if let Ok(Ok((s, _))) = tokio::time::timeout(Duration::from_millis(20), l.accept()).await {
                    if let Ok(r) = russh::server::run_stream(cfg.clone(), s, guest.clone()).await {
                        all.push(tokio::spawn(async move { drop(r.await) }));
                    }
                }
                if c.swap(false, Ordering::Relaxed) {
                    all.drain(..).for_each(|t| t.abort());
                }
            }
        });
    });
    Server { port, cut }
}

impl russh::server::Handler for Guest {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, russh::Error> {
        Ok(if (user, password) == ("joe", "titok") { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        r: Option<Response<'a>>,
    ) -> Result<Auth, russh::Error> {
        let Some(r) = r.filter(|_| self.asks) else {
            let prompts = vec![(Cow::from("Password:"), false), (Cow::from("Code:"), true)];
            return Ok(Auth::Partial { name: "".into(), instructions: "Two answers".into(), prompts: prompts.into() });
        };
        let r: Vec<_> = r.collect();
        let good = user == "joe" && r.len() == 2 && &r[0][..] == b"titok" && &r[1][..] == b"123";
        Ok(if good { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: russh::server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), russh::Error> {
        self.channel = Some(Arc::new(channel));
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, s: &mut Session) -> Result<(), russh::Error> {
        let Some(ch) = self.channel.take().and_then(Arc::into_inner).filter(|_| name == "sftp") else {
            return s.channel_failure(id);
        };
        s.channel_success(id)?;
        let files = Files { root: self.root.clone(), open: HashMap::new(), next: 0 };
        russh_sftp::server::run(ch.into_stream(), files).await;
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Option<Vec<File>>),
}

struct Files {
    root: PathBuf,
    open: HashMap<Vec<u8>, Open>,
    next: u32,
}

fn code(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn attrs(m: &std::fs::Metadata) -> FileAttributes {
    let mut a = FileAttributes::empty();
    a.size = Some(m.len());
    a.mtime = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as u32);
    a.atime = a.mtime;
    let mode = crate::vfs::Meta::from(m.clone()).mode.unwrap_or(if m.is_dir() { 0o755 } else { 0o644 });
    a.permissions = Some(mode | if m.is_dir() { 0o40000 } else if m.file_type().is_symlink() { 0o120000 } else { 0o100000 });
    a
}

impl Files {
    fn at(&self, p: &SftpString) -> PathBuf {
        self.root.join(p.to_str().unwrap().trim_start_matches('/').trim_start_matches("./"))
    }
    fn keep(&mut self, id: u32, o: Open) -> Handle {
        self.next += 1;
        let h = self.next.to_string();
        self.open.insert(h.clone().into_bytes(), o);
        Handle { id, handle: h.into() }
    }
    fn change(&self, p: &Path, a: &FileAttributes) -> Result<(), StatusCode> {
        #[cfg(unix)]
        if let Some(m) = a.permissions {
            crate::platform::set_attrs(p, m).map_err(code)?;
        }
        match a.mtime {
            Some(t) => crate::platform::set_time(p, UNIX_EPOCH + Duration::from_secs(t.into())).map_err(code),
            None => Ok(()),
        }
    }
}

fn ok(id: u32) -> Result<Status, StatusCode> {
    Ok(Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en".into() })
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn open(&mut self, id: u32, p: SftpString, f: OpenFlags, a: FileAttributes) -> Result<Handle, StatusCode> {
        let p = self.at(&p);
        let mut o = std::fs::OpenOptions::new();
        o.read(f.contains(OpenFlags::READ)).write(f.contains(OpenFlags::WRITE));
        o.create_new(f.contains(OpenFlags::EXCLUDE)).create(f.contains(OpenFlags::CREATE));
        let file = o.open(&p).map_err(code)?;
        self.change(&p, &a)?;
        Ok(self.keep(id, Open::File(file)))
    }
    async fn close(&mut self, id: u32, h: SftpHandle) -> Result<Status, StatusCode> {
        self.open.remove(h.as_bytes());
        ok(id)
    }
    async fn read(&mut self, id: u32, h: SftpHandle, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let Some(Open::File(f)) = self.open.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        // Short answers are allowed, and the client must cope with them.
        let mut data = vec![0; len.min(30_000) as usize];
        f.seek(SeekFrom::Start(offset)).map_err(code)?;
        let n = f.read(&mut data).map_err(code)?;
        data.truncate(n);
        if n == 0 { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }
    async fn write(&mut self, id: u32, h: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, StatusCode> {
        let Some(Open::File(f)) = self.open.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(code)?;
        f.write_all(&data).map_err(code)?;
        ok(id)
    }
    async fn lstat(&mut self, id: u32, p: SftpString) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: attrs(&std::fs::symlink_metadata(self.at(&p)).map_err(code)?) })
    }
    async fn stat(&mut self, id: u32, p: SftpString) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: attrs(&std::fs::metadata(self.at(&p)).map_err(code)?) })
    }
    async fn setstat(&mut self, id: u32, p: SftpString, a: FileAttributes) -> Result<Status, StatusCode> {
        self.change(&self.at(&p), &a)?;
        ok(id)
    }
    async fn fsetstat(&mut self, id: u32, h: SftpHandle, a: FileAttributes) -> Result<Status, StatusCode> {
        let Some(Open::File(f)) = self.open.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        #[cfg(unix)]
        if let Some(m) = a.permissions {
            f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(m)).map_err(code)?;
        }
        if let Some(t) = a.mtime {
            f.set_modified(UNIX_EPOCH + Duration::from_secs(t.into())).map_err(code)?;
        }
        ok(id)
    }
    async fn opendir(&mut self, id: u32, p: SftpString) -> Result<Handle, StatusCode> {
        let rd = std::fs::read_dir(self.at(&p)).map_err(code)?;
        let list = rd.flatten().map(|e| File::new(e.file_name().to_string_lossy().into_owned(), attrs(&e.metadata().unwrap())));
        // The second name must never lead anywhere.
        let list = list.chain([File::new("../climb", FileAttributes::empty())]).collect();
        Ok(self.keep(id, Open::Dir(Some(list))))
    }
    async fn readdir(&mut self, id: u32, h: SftpHandle) -> Result<Name, StatusCode> {
        match self.open.get_mut(h.as_bytes()) {
            Some(Open::Dir(l)) => l.take().map(|files| Name { id, files }).ok_or(StatusCode::Eof),
            _ => Err(StatusCode::Failure),
        }
    }
    async fn remove(&mut self, id: u32, p: SftpString) -> Result<Status, StatusCode> {
        std::fs::remove_file(self.at(&p)).map_err(code)?;
        ok(id)
    }
    async fn mkdir(&mut self, id: u32, p: SftpString, _: FileAttributes) -> Result<Status, StatusCode> {
        std::fs::create_dir(self.at(&p)).map_err(code)?;
        ok(id)
    }
    async fn rmdir(&mut self, id: u32, p: SftpString) -> Result<Status, StatusCode> {
        std::fs::remove_dir(self.at(&p)).map_err(code)?;
        ok(id)
    }
    async fn realpath(&mut self, id: u32, p: SftpString) -> Result<Name, StatusCode> {
        // The home directory is /home.
        let p = p.to_str().unwrap();
        Ok(Name { id, files: vec![File::dummy(if p == "." { "/home" } else { p })] })
    }
    async fn rename(&mut self, id: u32, a: SftpString, b: SftpString) -> Result<Status, StatusCode> {
        let (a, b) = (self.at(&a), self.at(&b));
        // As the standard wants it.
        if std::fs::symlink_metadata(&b).is_ok() {
            return Err(StatusCode::Failure);
        }
        std::fs::rename(a, b).map_err(code)?;
        ok(id)
    }
}
