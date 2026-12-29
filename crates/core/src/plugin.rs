//! Plugins: WebAssembly programs that open more kinds of archives and show more kinds of files.
//! A plugin sees only the bytes of the one file it is asked about. See docs/plugins.md.
use crate::brake::Brake;
use crate::{panel, platform, vfs};
use std::io::{self, Read, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wasmi::*;

const ABI: i32 = 1;
/// Instructions between two looks at the Esc key; some hundredths of a second.
const SLICE: u64 = 20_000_000;
const MEMORY: usize = 1 << 30;
const MAX_LIST: u64 = 256 << 20;

pub struct Plugin {
    pub name: String,
    /// Masks of the files that it opens as archives, and of those that it shows.
    pub archives: String,
    pub views: String,
    /// Those that it draws page by page.
    pub pages: String,
    module: Module,
}

/// The plugin files with their state: a plugin that cannot be used gives the reason.
pub type Loaded = (PathBuf, Result<Arc<Plugin>, String>);

struct Host {
    file: Option<vfs::Source>,
    len: u64,
    out: Vec<u8>,
    failed: Option<String>,
    limits: StoreLimits,
}

/// Ways out of a plugin that are not errors of the plugin itself.
#[derive(Debug)]
enum Out {
    /// The output has to be taken away; the call goes on after that.
    Full,
    Failed,
}
impl std::fmt::Display for Out {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("stopped by the host")
    }
}
impl errors::HostError for Out {}

/// The directories of the plugins: the one that came with the program, and the one of the user.
pub fn dirs() -> Vec<PathBuf> {
    #[cfg(test)]
    return vec![tests::dir()];
    #[cfg(not(test))]
    platform::data_dirs("plugins")
}

/// All plugins, sorted by name within their directory. Of files with the same name only the first counts. Unchanged files are loaded only once.
pub fn all() -> Vec<Loaded> {
    static LOADED: Mutex<Vec<(Option<panel::Stamp>, Loaded)>> = Mutex::new(vec![]);
    let files = platform::files_in(&dirs(), "wasm");
    let mut known = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    let mut now = vec![];
    for p in files {
        let stamp = panel::stamp(&p);
        let old = known.iter().find(|k| k.0 == stamp && k.1 .0 == p).map(|k| k.1.clone());
        now.push((stamp, old.unwrap_or_else(|| (p.clone(), load(&p).map(Arc::new)))));
    }
    *known = now;
    known.iter().map(|k| k.1.clone()).collect()
}

fn find(name: &str, masks: fn(&Plugin) -> &str) -> Option<Arc<Plugin>> {
    all().into_iter().filter_map(|p| p.1.ok()).find(|p| panel::wild(masks(p), name))
}

/// The plugin that opens an archive with this name.
pub fn opener(name: &str) -> Option<Arc<Plugin>> {
    find(name, |p| &p.archives)
}

/// The plugin that shows a file with this name.
pub fn viewer(name: &str) -> Option<Arc<Plugin>> {
    find(name, |p| &p.views)
}

/// The plugin that draws the pages of a file with this name.
pub fn pager(name: &str) -> Option<Arc<Plugin>> {
    find(name, |p| &p.pages)
}

fn load(p: &Path) -> Result<Plugin, String> {
    let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
    let mut c = Config::default();
    c.consume_fuel(true).allow_start_fn(false);
    let module = Module::new(&Engine::new(&c), &bytes).map_err(|e| e.to_string())?;
    let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut p = Plugin { name, archives: String::new(), views: String::new(), pages: String::new(), module };
    let mut text = String::new();
    // A plugin that never answers must not stop the program from starting.
    let mut s = p.start(None, Arc::default())?;
    s.budget = Some(10);
    let r = s.call("hc_info", None)?.take(65536).read_to_string(&mut text);
    r.map_err(|e| e.to_string())?;
    for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
        let v = v.trim();
        match k.trim() {
            "name" => p.name = v.chars().filter(|c| !c.is_control()).take(60).collect(),
            "archives" => p.archives = v.into(),
            "views" => p.views = v.into(),
            "pages" => p.pages = v.into(),
            _ => {}
        }
    }
    let needed = [
        (&p.archives, "hc_list"),
        (&p.archives, "hc_extract"),
        (&p.views, "hc_view"),
        (&p.pages, "hc_pages"),
        (&p.pages, "hc_page"),
    ];
    for (masks, f) in needed {
        if !masks.is_empty() && p.module.get_export(f).is_none() {
            return Err(format!("The function {f} is missing"));
        }
    }
    Ok(p)
}

type Caller2<'a> = Caller<'a, Host>;

fn fail(c: &mut Caller2, what: impl ToString) -> Error {
    c.data_mut().failed = Some(what.to_string());
    Error::host(Out::Failed)
}

/// The part of the plugin's memory that it names.
fn piece<'a>(c: &'a mut Caller2, ptr: i32, len: i32) -> Result<(&'a mut [u8], &'a mut Host), Error> {
    let (at, len) = (ptr as u32 as usize, len as u32 as usize);
    let Some(m) = c.get_export("memory").and_then(Extern::into_memory) else {
        return Err(fail(c, "The plugin has no memory"));
    };
    if at.checked_add(len).is_none_or(|end| end > m.data_size(&*c)) {
        return Err(fail(c, "The plugin gave a wrong address"));
    }
    let (data, host) = m.data_and_store_mut(c);
    Ok((&mut data[at..at + len], host))
}

fn read(mut c: Caller2, offset: i64, ptr: i32, len: i32) -> Result<i32, Error> {
    let (b, h) = piece(&mut c, ptr, len.max(0))?;
    let Some(f) = &mut h.file else { return Ok(0) };
    let Ok(offset) = u64::try_from(offset) else { return Ok(0) };
    let mut n = 0;
    let r = f.seek(SeekFrom::Start(offset)).and_then(|_| {
        while n < b.len() {
            match f.read(&mut b[n..])? {
                0 => break,
                k => n += k,
            }
        }
        Ok(())
    });
    match r {
        Ok(()) => Ok(n as i32),
        Err(e) => Err(fail(&mut c, e)),
    }
}

fn write(mut c: Caller2, ptr: i32, len: i32) -> Result<(), Error> {
    let (b, h) = piece(&mut c, ptr, len)?;
    h.out.extend_from_slice(b);
    if h.out.len() >= 65536 { Err(Error::host(Out::Full)) } else { Ok(()) }
}

fn give_up(mut c: Caller2, ptr: i32, len: i32) -> Result<(), Error> {
    let (b, _) = piece(&mut c, ptr, len)?;
    let text = String::from_utf8_lossy(&b[..b.len().min(500)]).replace(char::is_control, " ");
    Err(fail(&mut c, text))
}

/// A plugin at work on one file. Its memory stays between the calls.
pub struct Session {
    store: Store<Host>,
    instance: Instance,
    cancel: Arc<Brake>,
    /// How many slices the calls may still take.
    budget: Option<u32>,
}

impl Plugin {
    pub fn open(&self, file: &Path, cancel: Arc<Brake>) -> Result<Session, String> {
        self.start(Some(vfs::source(file).map_err(|e| e.to_string())?), cancel)
    }

    fn start(&self, file: Option<(vfs::Source, u64)>, cancel: Arc<Brake>) -> Result<Session, String> {
        let engine = self.module.engine();
        let (file, len) = file.map_or((None, 0), |(f, n)| (Some(f), n));
        let limits = StoreLimitsBuilder::new().memory_size(MEMORY).table_elements(1 << 20).memories(1).tables(8).build();
        let mut store = Store::new(engine, Host { file, len, out: vec![], failed: None, limits });
        store.limiter(|h| &mut h.limits);
        let go = |store: &mut Store<Host>| -> Result<Instance, Error> {
            store.set_fuel(SLICE * 10)?;
            let mut l = Linker::new(engine);
            l.func_wrap("hc", "size", |c: Caller2| c.data().len as i64)?;
            l.func_wrap("hc", "read", read)?;
            l.func_wrap("hc", "write", write)?;
            l.func_wrap("hc", "fail", give_up)?;
            l.instantiate_and_start(store, &self.module)
        };
        let instance = go(&mut store).map_err(|e| e.to_string())?;
        let abi = instance.get_typed_func::<(), i32>(&store, "hc_abi").map_err(|_| "This is not a Hortobágy Commander plugin")?;
        match abi.call(&mut store, ()) {
            Ok(ABI) => Ok(Session { store, instance, cancel, budget: None }),
            Ok(n) => Err(format!("The plugin is made for another version of the program (interface {n})")),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The names in an archive.
    pub fn list(&self, s: &mut Session) -> io::Result<Vec<Named>> {
        let mut b = vec![];
        s.call("hc_list", None).map_err(io::Error::other)?.take(MAX_LIST).read_to_end(&mut b)?;
        if b.len() as u64 == MAX_LIST {
            return Err(io::Error::other("The list of the plugin is too long"));
        }
        let text = String::from_utf8_lossy(&b);
        let line = |l: &str| {
            let mut p = l.trim_end_matches('\r').splitn(4, ' ');
            let (size, time, kind, name) = (p.next()?, p.next()?, p.next()?, p.next()?);
            let time: u64 = time.parse().ok()?;
            Some(Named {
                name: name.into(),
                dir: kind == "d",
                size: size.parse().ok()?,
                time: if time == 0 { None } else { SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(time)) },
            })
        };
        text.lines()
            .map(|l| line(l).ok_or_else(|| io::Error::other(format!("The plugin gave a wrong line: {l:.80}"))))
            .collect()
    }
}

/// One line of `hc_list`; its number is the index for `hc_extract`.
pub struct Named {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub time: Option<SystemTime>,
}

impl Session {
    /// Starts a function of the plugin. It runs only as far as its output is read.
    pub fn call(&mut self, name: &str, index: Option<u32>) -> Result<Run<'_>, String> {
        let text = |e: Error| e.to_string();
        self.store.data_mut().out.clear();
        self.store.set_fuel(SLICE).map_err(text)?;
        let call = match index {
            None => self.instance.get_typed_func::<(), ()>(&self.store, name).map_err(text)?.call_resumable(&mut self.store, ()),
            Some(i) => {
                let f = self.instance.get_typed_func::<i32, ()>(&self.store, name).map_err(text)?;
                f.call_resumable(&mut self.store, i as i32)
            }
        };
        Ok(Run { s: self, call: Some(call), pos: 0 })
    }
}

/// The output of a running plugin.
pub struct Run<'a> {
    s: &'a mut Session,
    /// `None`: it has finished.
    call: Option<Result<TypedResumableCall<()>, Error>>,
    pos: usize,
}

impl Run<'_> {
    /// Runs until there is output again.
    fn step(&mut self) -> io::Result<()> {
        let s = &mut *self.s;
        while let Some(c) = self.call.take() {
            if s.cancel.stopped() {
                return Err(io::Error::other("Stopped"));
            }
            let out = |e: &Error| e.downcast_ref::<Out>().map(|o| matches!(o, Out::Full));
            let next = match c {
                Ok(TypedResumableCall::Finished(())) => return Ok(()),
                Ok(TypedResumableCall::HostTrap(h)) => match out(h.host_error()) {
                    Some(true) => {
                        if !s.store.data().out.is_empty() {
                            self.call = Some(Ok(TypedResumableCall::HostTrap(h)));
                            return Ok(());
                        }
                        h.resume(&mut s.store, &[])
                    }
                    _ => Err(Error::host(Out::Failed)),
                },
                Ok(TypedResumableCall::OutOfFuel(f)) => {
                    if let Some(b) = &mut s.budget {
                        *b = b.checked_sub(1).ok_or_else(|| io::Error::other("The plugin does not answer"))?;
                    }
                    let need = f.required_fuel();
                    s.store.set_fuel(SLICE.max(need)).map_err(io::Error::other)?;
                    f.resume(&mut s.store)
                }
                Err(e) => {
                    let what = s.store.data_mut().failed.take().unwrap_or_else(|| format!("The plugin has crashed: {e}"));
                    return Err(io::Error::other(what));
                }
            };
            self.call = Some(next);
        }
        Ok(())
    }
}

impl Read for Run<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        if self.pos == self.s.store.data().out.len() {
            self.s.store.data_mut().out.clear();
            self.pos = 0;
            self.step()?;
        }
        let out = &self.s.store.data().out[self.pos..];
        let n = out.len().min(b.len());
        b[..n].copy_from_slice(&out[..n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::OnceLock;

    /// `*.box`: the first byte is the number of files, one byte each. `*.show`: every byte twice.
    const TOY: &str = r#"(module
        (import "hc" "size" (func $size (result i64)))
        (import "hc" "read" (func $read (param i64 i32 i32) (result i32)))
        (import "hc" "write" (func $write (param i32 i32)))
        (import "hc" "fail" (func $fail (param i32 i32)))
        (memory (export "memory") 2)
        (data (i32.const 0) "name=Toy\narchives=*.box\nviews=*.show\n")
        (data (i32.const 100) "1 0 - dir/aa\n1 86400 - ../b\n0 0 d empty\n900000 0 - big\n0 0 - bad\n0 0 - loop\n")
        (data (i32.const 300) "this one is broken")
        (func (export "hc_abi") (result i32) (i32.const 1))
        (func (export "hc_info") (call $write (i32.const 0) (i32.const 37)))
        (func (export "hc_list") (call $write (i32.const 100) (i32.const 76)))
        (func (export "hc_extract") (param $i i32) (local $n i32)
            (if (i32.eq (local.get $i) (i32.const 4)) (then (call $fail (i32.const 300) (i32.const 18))))
            (if (i32.eq (local.get $i) (i32.const 5)) (then (loop $l (br $l))))
            (if (i32.eq (local.get $i) (i32.const 3)) (then
                (loop $l
                    (call $write (i32.const 65536) (i32.const 50000))
                    (local.set $n (i32.add (local.get $n) (i32.const 1)))
                    (br_if $l (i32.lt_u (local.get $n) (i32.const 18))))
                (return)))
            (drop (call $read (i64.extend_i32_u (local.get $i)) (i32.const 1000) (i32.const 1)))
            (call $write (i32.const 1000) (i32.const 1)))
        (func (export "hc_view") (local $at i64)
            (loop $l
                (if (i64.lt_u (local.get $at) (call $size)) (then
                    (drop (call $read (local.get $at) (i32.const 1000) (i32.const 1)))
                    (call $write (i32.const 1000) (i32.const 1))
                    (call $write (i32.const 1000) (i32.const 1))
                    (local.set $at (i64.add (local.get $at) (i64.const 1)))
                    (br $l))))))"#;

    pub fn dir() -> PathBuf {
        static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
        DIR.get_or_init(|| {
            let d = tempfile::tempdir().unwrap();
            let put = |n: &str, w: &str| std::fs::write(d.path().join(n), wat::parse_str(w).unwrap()).unwrap();
            put("toy.wasm", TOY);
            put("alien.wasm", r#"(module (import "wasi_snapshot_preview1" "fd_write" (func (param i32))))"#);
            let abi = r#"(memory (export "memory") 1) (func (export "hc_abi") (result i32) (i32.const 1))"#;
            put("endless.wasm", &format!(r#"(module {abi} (func (export "hc_info") (loop $l (br $l))))"#));
            put("future.wasm", r#"(module (func (export "hc_abi") (result i32) (i32.const 7)))"#);
            put("wild.wasm", &format!(
                r#"(module (import "hc" "write" (func $w (param i32 i32))) {abi}
                   (func (export "hc_info") (call $w (i32.const -5) (i32.const 100))))"#
            ));
            std::fs::write(d.path().join("text.wasm"), "text").unwrap();
            for e in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins")).into_iter().flatten().flatten() {
                if e.path().extension().is_some_and(|x| x == "wasm") {
                    std::fs::copy(e.path(), d.path().join(e.file_name())).unwrap();
                }
            }
            d
        })
        .path()
        .into()
    }

    #[test]
    fn bad_plugins_are_named() {
        let all = all();
        let bad = |n: &str| all.iter().find(|p| p.0.file_stem().unwrap() == n).unwrap().1.as_ref().err().cloned().unwrap();
        assert!(bad("alien").contains("fd_write"), "{}", bad("alien"));
        assert_eq!(bad("endless"), "The plugin does not answer");
        assert!(bad("future").contains("interface 7"));
        assert_eq!(bad("wild"), "The plugin gave a wrong address");
        bad("text");
        let toy = opener("A.BOX").unwrap();
        assert_eq!((&toy.name[..], &toy.views[..]), ("Toy", "*.show"));
        assert!(viewer("x.box").is_none());
    }

    #[test]
    fn output_flows_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.show");
        let data: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        std::fs::write(&f, &data).unwrap();
        let p = viewer("x.show").unwrap();
        let cancel: Arc<Brake> = Arc::default();
        let mut s = p.open(&f, cancel.clone()).unwrap();
        let mut b = vec![];
        s.call("hc_view", None).unwrap().read_to_end(&mut b).unwrap();
        assert!(b == data.iter().flat_map(|x| [*x, *x]).collect::<Vec<u8>>());
        let c = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c.stop();
        });
        let e = s.call("hc_extract", Some(5)).unwrap().read_to_end(&mut b).unwrap_err();
        assert_eq!(e.to_string(), "Stopped");
    }

    /// The example plugins of the repository.
    #[test]
    fn examples() {
        let d = tempfile::tempdir().unwrap();
        let show = |file: &str, data: &[u8]| -> io::Result<String> {
            let f = d.path().join(file);
            std::fs::write(&f, data).unwrap();
            let mut s = viewer(file).unwrap().open(&f, Arc::default()).unwrap();
            let mut t = String::new();
            s.call("hc_view", None).unwrap().read_to_string(&mut t)?;
            Ok(t)
        };
        let mut dbf = vec![3, 95, 7, 26, 2, 0, 0, 0, 97, 0, 14, 0];
        dbf.resize(32, 0);
        for (name, kind, len) in [("NEV", b'C', 8), ("KOR", b'N', 5)] {
            let mut f = [0; 32];
            f[..name.len()].copy_from_slice(name.as_bytes());
            (f[11], f[16]) = (kind, len);
            dbf.extend(f);
        }
        dbf.push(0x0D);
        dbf.extend(b" J\xA2ska      42*Kati       7\x1A");
        let t = show("nevek.DBF", &dbf).unwrap();
        let want = "2 records, 2 fields\n\n NEV     │KOR\n─────────┼─────\n Jóska   │   42\n*Kati    │    7\n";
        assert_eq!(t, want);
        assert_eq!(show("x.dbf", b"short").unwrap_err().to_string(), "The file ends too early");

        let mut wad = b"PWAD\x05\0\0\0\x0f\0\0\0abc".to_vec();
        for (at, len, name) in [(12, 1, "PLAYPAL"), (0, 0, "E1M1"), (13, 2, "THINGS"), (0, 0, "E1M2"), (12, 3, "THINGS")] {
            wad.extend(u32::to_le_bytes(at));
            wad.extend(u32::to_le_bytes(len));
            wad.extend(name.bytes().chain([0; 8]).take(8));
        }
        let f = d.path().join("doom.wad");
        std::fs::write(&f, &wad).unwrap();
        let p = opener("DOOM.WAD").unwrap();
        let mut s = p.open(&f, Arc::default()).unwrap();
        let names: Vec<_> = p.list(&mut s).unwrap().into_iter().map(|e| (e.name, e.size)).collect();
        let want = [("PLAYPAL", 1), ("E1M1/E1M1", 0), ("E1M1/THINGS", 2), ("E1M2/E1M2", 0), ("E1M2/THINGS", 3)];
        assert_eq!(names, want.map(|(n, s)| (format!("{n}.lmp"), s)));
        let mut b = vec![];
        s.call("hc_extract", Some(2)).unwrap().read_to_end(&mut b).unwrap();
        assert_eq!(b, b"bc");
        std::fs::write(&f, &wad[..40]).unwrap();
        assert!(p.list(&mut p.open(&f, Arc::default()).unwrap()).err().unwrap().to_string().contains("damaged"));
    }

    #[test]
    fn documents() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/samples");
        let run = |kind: &str, call: &str, index: Option<u32>| {
            let name = format!("a.{kind}");
            let p = if call == "hc_view" { viewer(&name) } else { pager(&name) }.unwrap();
            let mut s = p.open(&samples.join(&name), Arc::default()).unwrap();
            let mut t = String::new();
            s.call(call, index).unwrap().read_to_string(&mut t).unwrap();
            t
        };
        for kind in ["pdf", "docx", "doc", "rtf"] {
            let t = run(kind, "hc_view", None);
            for w in ["Árvíztűrő tükörfúrógép", "félkövér", "őű ŐŰ", "alma", "Kovács Őrs", "12 345,67", "Vége."] {
                assert!(t.contains(w), "{w} in {kind}: {t}");
            }
        }
        for kind in ["xls", "xlsx"] {
            let t = run(kind, "hc_view", None);
            for w in ["── Másik lap ──", "2026.10.28", "78,249,156.73", "11.8%"] {
                assert!(t.contains(w), "{w} in {kind}: {t}");
            }
            assert!(run(kind, "hc_pages", None).starts_with("Számlák\nMásik lap  A1:B2\n"));
        }
        for kind in ["pdf", "docx", "xls", "xlsx"] {
            crate::picture::page(run(kind, "hc_page", Some(0)).as_bytes()).unwrap();
        }
        // A plugin without pages of old documents.
        assert!(pager("a.doc").is_none());
    }
}
