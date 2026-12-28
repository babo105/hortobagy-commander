use hc_vault::*;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

const CHEAP: Kdf = Kdf { kib: 64, passes: 1, lanes: 1 };
const FREE: u32 = 1 << 20;

fn pw(s: &str) -> Password {
    Password::new(s, None)
}

fn make(p: &Path) -> Arc<Vault> {
    Vault::create(p, &[(NewSlot::Password(&pw("titok"), CHEAP), "main")]).unwrap()
}

fn open(p: &Path) -> Result<(Arc<Vault>, Opened)> {
    Vault::open(p, &Unlock::Password(&pw("titok")), FREE, true)
}

fn put(v: &Arc<Vault>, path: &str, data: &[u8]) {
    let mut w = v.create_file(path).unwrap();
    w.write_all(data).unwrap();
    w.finish(Some(UNIX_EPOCH + Duration::new(1_000_000_000, 5)), Some(0o640), 0).unwrap();
}

fn get(v: &Arc<Vault>, path: &str) -> std::io::Result<Vec<u8>> {
    let mut b = vec![];
    v.open_file(path)?.read_to_end(&mut b)?;
    Ok(b)
}

fn noise(n: usize) -> Vec<u8> {
    let mut x = 1u64;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as u8
        })
        .collect()
}

/// Every path with the content.
fn all(v: &Arc<Vault>) -> std::io::Result<Vec<(String, Option<Vec<u8>>)>> {
    let mut out = vec![];
    let mut todo = vec![String::new()];
    while let Some(d) = todo.pop() {
        for (n, i) in v.list(&d)? {
            let p = format!("{d}/{n}");
            if i.dir {
                todo.push(p.clone());
            }
            out.push((p.clone(), if i.dir { None } else { Some(get(v, &p)?) }));
        }
    }
    Ok(out)
}

fn dir() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.hcv");
    (d, p)
}

#[test]
fn files_of_every_size() {
    let (_d, p) = dir();
    let v = make(&p);
    let sizes = [0, 1, 4095, 4096, 4097, 65535, 65536, 65537, 131072, 200_000, 4 << 20, (4 << 20) + 1, 9_000_001];
    let data = noise(9_000_001);
    v.create_dir("d").unwrap();
    for n in sizes {
        put(&v, &format!("d/{n}"), &data[..n]);
    }
    v.commit().unwrap();
    drop(v);
    let (v, o) = open(&p).unwrap();
    assert_eq!(o, Opened::default());
    for n in sizes {
        assert!(get(&v, &format!("d/{n}")).unwrap() == data[..n], "{n}");
        assert_eq!(v.info(&format!("/d/{n}")).unwrap().len, n as u64);
    }
    let i = v.info("d/1").unwrap();
    assert_eq!((i.mode, i.time), (Some(0o640), Some(UNIX_EPOCH + Duration::new(1_000_000_000, 5))));
    let mut r = v.open_file("d/9000001").unwrap();
    for at in [8_999_990, 65_530, 0, 5_000_000] {
        let mut b = [0; 11];
        r.seek(SeekFrom::Start(at)).unwrap();
        r.read_exact(&mut b).unwrap();
        assert_eq!(b, data[at as usize..][..11]);
    }
    drop(r);
    assert!(v.verify(&mut |_, _| true).unwrap().is_empty());
}

#[test]
fn directories() {
    let (d, p) = dir();
    // The path is the real one, however it was given.
    std::fs::create_dir(d.path().join("sub")).unwrap();
    let v = make(&d.path().join("sub/..").join(p.file_name().unwrap()));
    assert_eq!(v.path, p.canonicalize().unwrap());
    v.create_dir("a").unwrap();
    v.create_dir("a/b").unwrap();
    put(&v, "a/b/x", b"1");
    put(&v, "a/y", b"2");
    assert!(v.create_file("a/y").is_err() && v.create_dir("a").is_err() && v.create_dir("no/x").is_err());
    assert!(v.create_dir("a/..").is_err() && v.create_dir("a/x\\y").is_err());
    assert!(v.remove("a/b").is_err());
    assert!(v.rename("a", "a/b/c", false).is_err());
    assert!(v.rename("a/b/x", "a/y", false).is_err());
    v.rename("a/b/x", "a/y", true).unwrap();
    v.commit().unwrap();
    v.rename("a", "c", false).unwrap();
    v.symlink("c/y", "l").unwrap();
    // The same name from a Mac.
    v.create_dir("a\u{301}").unwrap();
    assert!(v.info("á").unwrap().dir);
    drop(v);
    let v = open(&p).unwrap().0;
    assert_eq!(get(&v, "c/y").unwrap(), b"1");
    assert_eq!(v.read_link("l").unwrap(), "c/y");
    v.remove("c/b").unwrap();
    v.remove("c/y").unwrap();
    v.remove("c").unwrap();
    assert!(v.info("c").is_err());
}

#[test]
fn keys() {
    let (_d, p) = dir();
    let (me, other, rec) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Recovery::generate().unwrap());
    let with_file = Password::new("titok", Some(b"file"));
    let v = make(&p);
    put(&v, "x", b"abc");
    v.add_slot(&NewSlot::PublicKey(&me.public("me")), "me").unwrap();
    let r = v.add_slot(&NewSlot::Recovery(&rec), "paper").unwrap();
    v.add_slot(&NewSlot::Password(&with_file, CHEAP), "two").unwrap();
    assert!(matches!(open(&p), Err(Error::Busy)));
    drop(v);
    let try_it = |u: Unlock| Vault::open(&p, &u, FREE, false).and_then(|(v, _)| Ok(get(&v, "x")?));
    assert_eq!(try_it(Unlock::Identity(&me)).unwrap(), b"abc");
    assert_eq!(try_it(Unlock::Recovery(&rec)).unwrap(), b"abc");
    assert_eq!(try_it(Unlock::Password(&with_file)).unwrap(), b"abc");
    assert!(matches!(try_it(Unlock::Identity(&other)), Err(Error::WrongKey)));
    assert!(matches!(try_it(Unlock::Password(&pw("titok2"))), Err(Error::WrongKey)));
    assert!(matches!(Vault::open(&p, &Unlock::Password(&pw("titok")), 63, false), Err(Error::Costly(_))));

    let v = open(&p).unwrap().0;
    assert_eq!(v.slots().iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["main", "me", "paper", "two"]);
    v.remove_slot(r).unwrap();
    v.remove_slot(0).unwrap();
    drop(v);
    assert!(open(&p).is_err() && try_it(Unlock::Recovery(&rec)).is_err());

    // A new master key: the people stay, old passwords do not.
    let (v, _) = Vault::open(&p, &Unlock::Identity(&me), FREE, true).unwrap();
    let id = v.mark().id;
    v.rekey(&[(NewSlot::Password(&pw("uj"), CHEAP), "new")], true, &mut |_, _| true).unwrap();
    assert_ne!(v.mark().id, id);
    put(&v, "y", b"later");
    drop(v);
    assert_eq!(try_it(Unlock::Identity(&me)).unwrap(), b"abc");
    assert_eq!(try_it(Unlock::Password(&pw("uj"))).unwrap(), b"abc");
    assert!(try_it(Unlock::Password(&with_file)).is_err());
}

#[test]
fn space_comes_back() {
    let (_d, p) = dir();
    let v = make(&p);
    let data = noise(3_000_000);
    v.create_dir("d").unwrap();
    put(&v, "d/keep", &data);
    put(&v, "d/drop", &data);
    v.commit().unwrap();
    v.remove("d/drop").unwrap();
    v.commit().unwrap();
    let before = fs::metadata(&p).unwrap().len();
    assert!(v.space().1 > 3_000_000);
    let r = v.open_file("d/keep").unwrap();
    assert!(matches!(v.compact(&mut |_, _| true), Err(Error::Busy)));
    drop(r);
    assert!(matches!(v.compact(&mut |_, _| false), Err(Error::Stopped)));
    v.compact(&mut |_, _| true).unwrap();
    assert!(fs::metadata(&p).unwrap().len() < before - 3_000_000);
    assert_eq!(v.space().1, 0);
    assert!(get(&v, "d/keep").unwrap() == data);
    put(&v, "d/new", b"x");
    drop(v);
    let v = open(&p).unwrap().0;
    assert!(get(&v, "d/keep").unwrap() == data && get(&v, "d/new").unwrap() == b"x");
    assert!(v.verify(&mut |_, _| true).unwrap().is_empty());
    assert_eq!(fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
}

/// Everything that a power cut can leave behind opens as the old or as the new state.
#[test]
fn power_cuts() {
    let (d, p) = dir();
    let v = make(&p);
    put(&v, "one", &noise(5000));
    v.commit().unwrap();
    let was = all(&v).unwrap();
    // Windows lets nobody read an open container.
    drop(v);
    let old = fs::read(&p).unwrap();
    let v = open(&p).unwrap().0;
    put(&v, "two", &noise(70_000));
    v.remove("one").unwrap();
    v.commit().unwrap();
    let is = all(&v).unwrap();
    drop(v);
    let new = fs::read(&p).unwrap();
    let q = d.path().join("cut.hcv");
    let expect = |b: &[u8], state: &[(String, Option<Vec<u8>>)], what: &str| {
        fs::write(&q, b).unwrap();
        for _ in 0..2 {
            let v = open(&q).unwrap_or_else(|e| panic!("{what}: {e}")).0;
            assert!(all(&v).unwrap() == state, "{what}");
            assert!(v.verify(&mut |_, _| true).unwrap().is_empty(), "{what}");
        }
    };
    // The objects are partly there, the heads are old.
    for n in (old.len()..=new.len()).step_by(20_011) {
        let mut b = new[..n].to_vec();
        b[..65536].copy_from_slice(&old[..65536]);
        expect(&b, &was, "objects");
        b.resize(new.len(), 0);
        expect(&b, &was, "objects with zeros");
    }
    // The first head is partly written, then the second one. Equal bytes make a cut head whole.
    for n in (0..=32768).step_by(512) {
        for head in 0..2 {
            let mut b = new.clone();
            b[head * 32768 + n..65536].copy_from_slice(&old[head * 32768 + n..65536]);
            let whole = head == 1 || new[n..32768] == old[n..32768];
            expect(&b, if whole { &is } else { &was }, &format!("head {head} at {n}"));
        }
    }
}

/// No changed byte goes unnoticed: an error, a report, or the right content from the other copy.
#[test]
fn changed_bytes() {
    let (d, p) = dir();
    let v = make(&p);
    v.create_dir("d").unwrap();
    put(&v, "d/one", &noise(9000));
    put(&v, "two", &noise(100));
    v.commit().unwrap();
    let good = all(&v).unwrap();
    drop(v);
    let b = fs::read(&p).unwrap();
    let q = d.path().join("changed.hcv");
    let step = |i: usize| if i % 32768 < 1600 && i < 65536 { 13 } else { 97 };
    let mut i = 0;
    let (mut noticed, mut healed) = (0, 0);
    while i < b.len() {
        let mut c = b.clone();
        c[i] ^= 1 << (i % 8);
        fs::write(&q, &c).unwrap();
        match open(&q) {
            Err(_) => panic!("one changed byte at {i} must not close the container"),
            Ok((v, o)) => match all(&v) {
                Ok(a) => {
                    assert!(a == good, "{i}");
                    let bad = v.verify(&mut |_, _| true).unwrap();
                    assert!(o.repaired || !bad.is_empty() || dead(&b, i), "{i}");
                    healed += 1;
                }
                Err(_) => noticed += 1,
            },
        }
        i += step(i);
    }
    assert!(noticed > 50 && healed > 500, "{noticed} {healed}");
}

/// Objects of earlier commits are not read any more. The first commit wrote two objects twice, 4 KiB each.
fn dead(_: &[u8], i: usize) -> bool {
    (65536..65536 + 4 * 4112).contains(&i)
}

#[test]
fn old_copies() {
    let (d, p) = dir();
    let seen = Seen(d.path().join("cfg/seen"));
    let v = make(&p);
    assert_eq!(seen.check(&v.mark()), Verdict::New);
    seen.record(&v.mark()).unwrap();
    v.commit().unwrap();
    drop(v);
    let old = fs::read(&p).unwrap();
    let v = open(&p).unwrap().0;
    put(&v, "x", b"1");
    v.commit().unwrap();
    seen.record(&v.mark()).unwrap();
    drop(v);
    assert_eq!(seen.check(&open(&p).unwrap().0.mark()), Verdict::Fine);
    fs::write(&p, &old).unwrap();
    let v = open(&p).unwrap().0;
    assert_eq!(seen.check(&v.mark()), Verdict::Older(1));
    put(&v, "x", b"2");
    v.commit().unwrap();
    assert_eq!(seen.check(&v.mark()), Verdict::Forked);
}

#[cfg(unix)]
#[test]
fn changed_by_another_program() {
    use std::os::unix::fs::FileExt;
    let (_d, p) = dir();
    let v = make(&p);
    fs::OpenOptions::new().write(true).open(&p).unwrap().write_all_at(b"x", 40000).unwrap();
    put(&v, "x", b"1");
    assert!(matches!(v.commit(), Err(Error::Changed)));
}

#[test]
fn nothing_is_visible() {
    let (_d, p) = dir();
    let v = make(&p);
    put(&v, "secret-name.txt", b"secret content that is long enough");
    v.add_slot(&NewSlot::PublicKey(&Identity::generate().unwrap().public("Anna")), "secret label").unwrap();
    drop(v);
    let b = fs::read(&p).unwrap();
    assert!(!b.windows(6).any(|w| w == b"secret"));
    assert_eq!(Vault::kinds(&p).unwrap(), [SlotKind::Password, SlotKind::PublicKey]);
}

#[test]
fn versions() {
    let (_d, p) = dir();
    drop(make(&p));
    let b = fs::read(&p).unwrap();
    for (at, n) in [(8, 2), (10, 2), (12, 1)] {
        let mut c = b.clone();
        (c[at], c[32768 + at]) = (n, n);
        fs::write(&p, &c).unwrap();
        assert!(matches!(open(&p), Err(Error::Newer(..))), "{at}");
        assert!(matches!(Vault::kinds(&p), Err(Error::Newer(..))));
    }
}

/// Containers of format 1 must open for ever. This file is never made again.
#[test]
fn format_1_stays_readable() {
    let (d, p) = dir();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    fs::copy(data.join("v1.hcv"), &p).unwrap();
    let id = Identity::from_file(&fs::read(data.join("v1.hck")).unwrap(), &pw("Árvíztűrő"), FREE).unwrap();
    let rec = Recovery::from_text(&fs::read_to_string(data.join("v1.recovery.txt")).unwrap()).unwrap();
    let pass = Password::new("Árvíztűrő tükörfúrógép", Some(b"key file"));
    for u in [Unlock::Password(&pw("titok")), Unlock::Password(&pass), Unlock::Recovery(&rec), Unlock::Identity(&id)] {
        let v = Vault::open(&p, &u, FREE, true).unwrap().0;
        check_fixture(&v);
    }
    drop(d);
}

fn check_fixture(v: &Arc<Vault>) {
    assert_eq!(get(v, "olvass el.txt").unwrap(), "Szia, Hortobágy!\n".as_bytes());
    assert_eq!(get(v, "könyvtár/zaj.bin").unwrap(), noise(70_000));
    assert_eq!(get(v, "könyvtár/üres").unwrap(), b"");
    assert_eq!(v.read_link("link").unwrap(), "könyvtár/zaj.bin");
    assert!(v.verify(&mut |_, _| true).unwrap().is_empty());
}

#[test]
#[ignore = "made the files of format 1, once"]
fn make_fixture() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    fs::create_dir_all(&data).unwrap();
    let (id, rec) = (Identity::generate().unwrap(), Recovery::generate().unwrap());
    let pass = Password::new("Árvíztűrő tükörfúrógép", Some(b"key file"));
    let v = Vault::create(
        &data.join("v1.hcv"),
        &[
            (NewSlot::Password(&pw("titok"), CHEAP), "jelszó"),
            (NewSlot::Password(&pass, Kdf { kib: 256, passes: 2, lanes: 4 }), "jelszó és fájl"),
            (NewSlot::Recovery(&rec), "papír"),
            (NewSlot::PublicKey(&id.public("Teszt Elek")), "Teszt Elek"),
        ],
    )
    .unwrap();
    v.create_dir("könyvtár").unwrap();
    put(&v, "olvass el.txt", "Szia, Hortobágy!\n".as_bytes());
    put(&v, "könyvtár/zaj.bin", &noise(70_000));
    put(&v, "könyvtár/üres", b"");
    v.symlink("könyvtár/zaj.bin", "link").unwrap();
    v.commit().unwrap();
    check_fixture(&v);
    fs::write(data.join("v1.hck"), id.to_file(&pw("Árvíztűrő"), CHEAP).unwrap()).unwrap();
    fs::write(data.join("v1.recovery.txt"), &**rec.to_text()).unwrap();
}
