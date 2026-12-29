use super::*;
use std::fs;

struct T {
    a: App,
    d: tempfile::TempDir,
}

/// A commander with `l` on the left and `r` on the right.
fn start() -> T {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("HC_CONFIG", std::env::temp_dir().join("hc-test-config-none"));
    for p in ["l/docs", "l/src", "r"] {
        fs::create_dir_all(d.path().join(p)).unwrap();
    }
    for (n, s) in [("alma.txt", "piros"), ("beta.rs", "fn main"), ("level.txt", "kedves")] {
        fs::write(d.path().join("l").join(n), s).unwrap();
    }
    let mut a = App::new(Some(d.path().join("l")));
    a.panels[1].chdir(&d.path().join("r"), Look { hidden: true, align_ext: true }).unwrap();
    a.draw(80, 25);
    T { a, d }
}

impl T {
    fn k(&mut self, k: K) -> &mut T {
        self.key(Key::plain(k))
    }
    fn key(&mut self, k: Key) -> &mut T {
        self.a.event(Event::Key(k));
        self.settle();
        self
    }
    fn typed(&mut self, s: &str) -> &mut T {
        for c in s.chars() {
            self.k(K::Char(c));
        }
        self
    }
    /// Waits until jobs end or ask something.
    fn settle(&mut self) {
        let t = Instant::now();
        while self.a.busy() && !matches!(self.a.modals.last(), Some(Modal::Dialog(..))) {
            assert!(t.elapsed() < Duration::from_secs(20));
            self.a.tick();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn screen(&mut self) -> String {
        self.a.draw(80, 25).dump()
    }
    fn has(&self, p: &str) -> bool {
        self.d.path().join(p).exists()
    }
    /// Moves the cursor to a name.
    fn goto(&mut self, n: &str) -> &mut T {
        assert!(self.a.cur().goto(&n.into()), "{n}");
        self
    }
    fn on(&self) -> String {
        self.a.panels[self.a.active].current().unwrap().name.clone()
    }
}

#[test]
fn looks_like_the_original() {
    let mut t = start();
    let b = t.a.draw(80, 25);
    let rows: Vec<String> = (0..25).map(|y| b.row(y)).collect();
    assert!(rows[1].starts_with("║    Name    │    Name    │    Name    ║║"), "{}", rows[1]);
    assert!(rows[2].starts_with("║..          │            │            ║"));
    assert!(rows[3].starts_with("║docs "));
    assert!(rows[5].starts_with("║alma     txt│"));
    assert!(rows[20].starts_with("╟────────────┴────────────┴────────────╢"), "{}", rows[20]);
    assert!(rows[21].contains("►UP--DIR◄"));
    assert!(rows[22].starts_with("╚════"));
    assert!(rows[24].starts_with("1Help   2Menu   3View   4Edit   5Copy   6RenMov"), "{}", rows[24]);
    assert!(rows[24].ends_with("10Quit  "), "{}", rows[24]);
    assert_eq!(b.get(1, 2), Cell::new('.', 0x30));
    assert_eq!(b.get(1, 5), Cell::new('a', 0x1B));
    assert_eq!(b.get(5, 1).fg, Color::Idx(14));
}

#[test]
fn copies_selected_files() {
    let mut t = start();
    t.k(K::Char('+')).typed("*.txt").k(K::Enter);
    assert!(t.screen().contains("11 bytes in 2 selected files"));
    t.k(K::F(5));
    assert!(t.screen().contains("Copy 2 files to"));
    t.k(K::Enter);
    assert!(t.has("r/alma.txt") && t.has("r/level.txt") && !t.has("r/beta.rs"));
    assert!(!t.screen().contains("selected"));
    assert_eq!(t.a.panels[1].all.len(), 3);
}

#[test]
fn asks_before_overwriting() {
    let mut t = start();
    fs::write(t.d.path().join("r/alma.txt"), "regi").unwrap();
    t.key(Key::alt(K::Char('a'))).k(K::Esc).k(K::F(5)).k(K::Enter);
    assert!(t.screen().contains("The following file exists"));
    // Enter alone skips.
    t.k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("r/alma.txt")).unwrap(), "regi");
    t.k(K::F(5)).k(K::Enter).typed("o");
    assert_eq!(fs::read_to_string(t.d.path().join("r/alma.txt")).unwrap(), "piros");
}

#[test]
fn renames_makes_and_deletes() {
    let mut t = start();
    t.key(Key::alt(K::Char('b'))).k(K::Esc).key(Key::shift(K::F(6))).typed("gamma.rs").k(K::Enter);
    assert!(t.has("l/gamma.rs") && !t.has("l/beta.rs"));
    assert_eq!(t.on(), "gamma.rs");
    t.k(K::F(7)).typed("új könyvtár").k(K::Enter);
    assert_eq!(t.on(), "új könyvtár");
    fs::write(t.d.path().join("l/új könyvtár/f"), "").unwrap();
    t.key(Key::shift(K::F(8))).k(K::Enter);
    assert!(t.screen().contains("NOT empty"));
    t.k(K::Esc);
    assert!(t.has("l/új könyvtár/f"));
    t.key(Key::shift(K::F(8))).k(K::Enter).k(K::Enter);
    assert!(!t.has("l/új könyvtár"));
}

#[test]
fn walks_directories() {
    let mut t = start();
    t.k(K::Down).k(K::Down);
    assert_eq!(t.on(), "src");
    t.k(K::Enter);
    assert!(t.a.cwd().ends_with("l/src"));
    t.key(Key::ctrl(K::PgUp));
    assert_eq!(t.on(), "src");
    t.k(K::Tab);
    assert_eq!(t.a.active, 1);
    t.key(Key::ctrl(K::Char('u')));
    assert!(t.a.active == 0 && t.a.cwd().ends_with("r"));
}

#[test]
fn speed_search() {
    let mut t = start();
    t.key(Key::alt(K::Char('l')));
    assert_eq!(t.on(), "level.txt");
    assert!(t.screen().contains("Search: l"));
    t.typed("q").typed("ev");
    assert!(t.screen().contains("Search: lev"));
    t.k(K::Up);
    assert_eq!(t.on(), "beta.rs");
    // Esc then a letter is the same as Alt with the letter.
    t.k(K::Esc).typed("a");
    assert_eq!(t.on(), "alma.txt");
}

#[test]
fn help_fits_its_window() {
    for l in include_str!("help.txt").lines() {
        assert!(l.chars().count() <= 74, "{l}");
    }
}

#[test]
fn every_modal_draws_at_any_size() {
    let keys: Vec<Vec<Key>> = vec![
        vec![],
        vec![Key::plain(K::F(1))],
        vec![Key::plain(K::F(2))],
        vec![Key::plain(K::End), Key::plain(K::F(3))],
        vec![Key::plain(K::End), Key::plain(K::F(4))],
        vec![Key::plain(K::End), Key::plain(K::F(5))],
        vec![Key::plain(K::F(9))],
        vec![Key::plain(K::F(9)), Key::plain(K::Left)],
        vec![Key::plain(K::F(10))],
        vec![Key::alt(K::F(1))],
        vec![Key::alt(K::F(7))],
        vec![Key::alt(K::F(10))],
        vec![Key::ctrl(K::Char('l'))],
        vec![Key::ctrl(K::Char('q')), Key::plain(K::End)],
        vec![Key::ctrl(K::Char('o'))],
        vec![Key::alt(K::Char('a'))],
        vec![Key::plain(K::End), Key::shift(K::F(3))],
        vec![Key::plain(K::End), Key::shift(K::F(2))],
        vec![Key::ctrl(K::F(10))],
        vec![Key::plain(K::End), Key::plain(K::Ins), Key::plain(K::Up), Key::plain(K::Up), Key::plain(K::Ins), Key::shift(K::F(7))],
        vec![Key::plain(K::F(9)), Key::plain(K::Right), Key::plain(K::Right), Key::plain(K::Right), Key::plain(K::Char('o'))],
    ];
    for ks in keys {
        let mut t = start();
        ks.iter().for_each(|k| { t.key(*k); });
        for m in [Mode::Brief, Mode::Full, Mode::Tree] {
            t.a.panels[0].mode = m;
            for (w, h) in [(80, 25), (200, 60), (41, 11), (30, 9), (7, 3), (1, 1)] {
                t.a.draw(w, h);
            }
        }
    }
}

#[test]
fn find_goes_to_the_file() {
    let mut t = start();
    fs::write(t.d.path().join("l/src/deep.c"), "int kulcs;").unwrap();
    t.key(Key::alt(K::F(7))).k(K::Tab).typed("KULCS").k(K::Enter);
    assert!(t.screen().contains("1 files found"));
    t.k(K::Enter);
    assert_eq!(t.on(), "deep.c");
}

#[test]
fn compares_directories() {
    let mut t = start();
    fs::copy(t.d.path().join("l/alma.txt"), t.d.path().join("r/alma.txt")).unwrap();
    t.a.exec(Cmd::Reread(1));
    t.a.exec(Cmd::Compare);
    let sel: Vec<&str> = t.a.panels[0].all.iter().filter(|e| e.sel).map(|e| &e.name[..]).collect();
    assert_eq!(sel, ["beta.rs", "level.txt"]);
}

#[test]
fn editor_protects_changes() {
    let mut t = start();
    t.key(Key::alt(K::Char('a'))).k(K::Esc).k(K::F(4)).typed("nagyon ").k(K::Esc);
    assert!(t.screen().contains("made changes"));
    t.k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("l/alma.txt")).unwrap(), "nagyon piros");
    assert!(t.a.modals.is_empty());
    t.k(K::F(4)).typed("x");
    std::thread::sleep(Duration::from_millis(20));
    fs::write(t.d.path().join("l/alma.txt"), "mas").unwrap();
    t.k(K::F(2));
    assert!(t.screen().contains("Another program"));
}

#[test]
fn pasted_text_never_runs() {
    let mut t = start();
    t.a.event(Event::Paste("rm x\nrm y\n".into()));
    assert_eq!(t.a.line.text(), "rm x");
    assert!(!t.a.busy());
}

#[cfg(unix)]
#[test]
fn runs_commands_and_keeps_output() {
    std::env::set_var("SHELL", "/bin/sh");
    let mut t = start();
    t.typed("echo szia > uj.txt; echo kesz").k(K::Enter);
    assert!(t.has("l/uj.txt"));
    assert!(t.screen().contains("uj       txt"));
    t.key(Key::ctrl(K::Char('o')));
    let s = t.screen();
    assert!(s.contains("\nkesz"), "{s}");
    assert!(!s.contains("║"));
    t.key(Key::ctrl(K::Char('o'))).typed("cd src").k(K::Enter);
    assert!(t.a.cwd().ends_with("l/src"));
    t.typed("cd..").k(K::Enter);
    assert!(t.a.cwd().ends_with("l"));
    // The command history steps back over both.
    t.key(Key::ctrl(K::Char('e'))).key(Key::ctrl(K::Char('e')));
    assert_eq!(t.a.line.text(), "cd src");
}

#[test]
fn mouse_works() {
    let mut t = start();
    t.a.event(Event::Mouse(Mouse::Right, 3, 5));
    assert_eq!((t.on().as_str(), t.a.panels[0].all[3].sel), ("alma.txt", true));
    t.a.event(Event::Mouse(Mouse::Left, 50, 24));
    assert!(t.screen().contains("Create the directory"));
    t.k(K::Esc);
    t.a.event(Event::Mouse(Mouse::Left, 3, 4));
    t.a.event(Event::Mouse(Mouse::Left, 3, 4));
    assert!(t.a.cwd().ends_with("l/src"));
    t.a.event(Event::Mouse(Mouse::Left, 20, 0));
    assert!(t.screen().contains("Rename or move"));
}

#[test]
fn compresses_and_decompresses() {
    let mut t = start();
    t.k(K::Char('+')).typed("*.txt").k(K::Enter).key(Key::alt(K::F(5)));
    assert!(t.screen().contains("Compress 2 files to the archive"));
    t.k(K::Enter);
    assert!(t.has("r/l.zip"), "{}", t.screen());
    t.k(K::Tab).k(K::End);
    assert_eq!(t.on(), "l.zip");
    t.key(Key::alt(K::F(6))).k(K::Tab).k(K::Char(' ')).k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("l/l/level.txt")).unwrap(), "kedves");
    // Something that is not an archive.
    t.k(K::Tab).key(Key::alt(K::Char('b'))).k(K::Esc).key(Key::alt(K::F(6))).k(K::Enter);
    assert!(t.screen().contains("not an archive"));
    t.k(K::Enter);
    assert!(t.a.modals.is_empty());
}

#[test]
fn key_bar_follows_modifiers() {
    let mut t = start();
    let mut bar = |c, a, s| {
        t.a.event(Event::Mods(c, a, s));
        t.a.draw(80, 25).row(24)
    };
    assert!(bar(false, true, false).contains("5Comp   6DeComp 7Find"));
    assert!(bar(true, false, false).contains("3Name   4Extens 5Time"));
    assert!(bar(false, false, true).contains("5Copy.. 6RenMov"));
    assert!(bar(false, false, false).contains("5Copy   6RenMov"));
}

/// Makes `l/<name>` with a directory tree in it, seen from the left panel.
fn with_archive(name: &str) -> T {
    let mut t = start();
    let l = t.d.path().join("l");
    fs::create_dir_all(l.join("docs/mély")).unwrap();
    fs::write(l.join("docs/mély/ű.txt"), "mélyen").unwrap();
    fs::write(l.join("docs/olvass.txt"), "olvass el").unwrap();
    let items = ["docs", "alma.txt", "beta.rs"].map(|n| (l.join(n), l.join(name))).to_vec();
    t.a.modals.push(Modal::Job(Work::new(Job::start(Kind::Pack, items, false))));
    t.settle();
    fs::remove_dir_all(l.join("docs")).unwrap();
    assert!(t.a.panels[0].goto(&name.into()));
    t
}

#[test]
fn walks_in_archives_and_copies_out() {
    for name in ["x.zip", "x.7z", "x.tar", "x.tar.gz"] {
        let mut t = with_archive(name);
        let uj = t.d.path().join("r/uj.md").display().to_string();
        t.k(K::Enter);
        let names: Vec<String> = t.a.panels[0].all.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["..", "docs", "alma.txt", "beta.rs"], "{name}");
        assert!(t.screen().contains(name));
        // A directory.
        t.k(K::Down).k(K::F(5));
        assert!(t.screen().contains("Copy \"docs\" to"));
        t.k(K::Enter);
        assert_eq!(fs::read_to_string(t.d.path().join("r/docs/mély/ű.txt")).unwrap(), "mélyen", "{name}");
        assert!(!t.has("r/alma.txt"), "{name}");
        // A file from a deeper place under a new name; the panel stays where it was.
        t.k(K::Enter);
        assert_eq!(t.on(), "..");
        t.k(K::End).k(K::F(5));
        assert_eq!(t.on(), "olvass.txt");
        t.key(Key::ctrl(K::Char('y'))).typed(&uj).k(K::Enter);
        assert_eq!(fs::read_to_string(t.d.path().join("r/uj.md")).unwrap(), "olvass el", "{name}");
        // A second copy asks first.
        t.k(K::F(5));
        t.key(Key::ctrl(K::Char('y'))).typed(&uj).k(K::Enter);
        assert!(t.screen().contains("The following file exists"), "{name}");
        t.k(K::Esc);
        // Back up, and out to the archive itself.
        t.key(Key::ctrl(K::PgUp));
        assert_eq!(t.on(), "docs");
        t.k(K::Home).k(K::Enter);
        assert_eq!(t.on(), name);
        assert!(t.a.panels[0].arc.is_none());
    }
}

#[test]
fn views_files_in_archives() {
    let mut t = with_archive("x.zip");
    t.k(K::Enter).k(K::Down).k(K::Down).k(K::Ins).k(K::Up).k(K::Enter);
    let Some(Modal::View(v)) = t.a.modals.last() else { panic!("{}", t.screen()) };
    let temp = v.temp.as_ref().unwrap().path().to_path_buf();
    assert!(temp.exists());
    let s = t.screen();
    assert!(s.contains("piros") && s.contains("x.zip"), "{s}");
    t.k(K::Esc);
    assert!(!temp.exists());
    // Viewing leaves the selection alone.
    assert!(t.screen().contains("1 selected file"));
}

#[test]
fn changes_archives_from_inside() {
    for name in ["x.zip", "x.7z", "x.tar", "x.tar.gz"] {
        let mut t = with_archive(name);
        t.k(K::Enter).k(K::End);
        assert_eq!(t.on(), "beta.rs");
        // Rename: the cursor follows. The real file with the same name stays.
        t.k(K::F(6));
        t.key(Key::ctrl(K::Char('y')));
        t.k(K::Esc).key(Key::shift(K::F(6))).typed("gamma.rs").k(K::Enter);
        assert_eq!(t.on(), "gamma.rs", "{name} {}", t.screen());
        assert!(t.has("l/beta.rs") && t.a.panels[0].arc.is_some());
        // Make a directory and move a file to it.
        t.k(K::F(7)).typed("új").k(K::Enter);
        assert_eq!(t.on(), "új", "{name}");
        t.a.panels[0].goto(&"gamma.rs".into());
        t.key(Key::shift(K::F(6))).typed("új/").k(K::Enter);
        assert!(!t.a.panels[0].goto(&"gamma.rs".into()), "{name}");
        t.a.panels[0].goto(&"új".into());
        t.k(K::Enter).k(K::End);
        assert_eq!(t.on(), "gamma.rs", "{name}");
        // Edit in place.
        t.k(K::F(4)).typed("// ").k(K::F(2)).k(K::F(10));
        assert!(t.a.modals.is_empty(), "{name} {}", t.screen());
        t.k(K::F(5)).k(K::Enter);
        assert_eq!(fs::read_to_string(t.d.path().join("r/gamma.rs")).unwrap(), "// fn main", "{name}");
        // Copy in from the other panel, then once more: it asks.
        fs::write(t.d.path().join("r/kint.txt"), "kintről").unwrap();
        t.k(K::Tab).key(Key::ctrl(K::Char('r'))).k(K::End).k(K::F(5)).k(K::Enter);
        assert!(t.a.panels[0].all.iter().any(|e| e.name == "kint.txt" && e.size == 8), "{name}");
        t.k(K::F(5)).k(K::Enter);
        assert!(t.screen().contains("The following file exists"), "{name}");
        t.k(K::Esc);
        // Move in: the source goes away.
        t.a.panels[1].goto(&"gamma.rs".into());
        t.k(K::F(6)).k(K::Enter).typed("o");
        assert!(!t.has("r/gamma.rs"), "{name} {}", t.screen());
        // Delete a directory: asks twice, as outside.
        t.k(K::Tab).key(Key::ctrl(K::PgUp));
        t.a.panels[0].goto(&"docs".into());
        t.key(Key::shift(K::F(8))).k(K::Enter);
        assert!(t.screen().contains("NOT empty"), "{name}");
        t.k(K::Enter);
        let names: Vec<String> = t.a.panels[0].all.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["..", "új", "alma.txt"], "{name}");
        // Move out.
        t.k(K::End).k(K::F(6)).k(K::Enter);
        assert!(t.has("r/alma.txt") && !t.a.panels[0].goto(&"alma.txt".into()), "{name}");
        assert_eq!(fs::read_dir(t.d.path().join("l")).unwrap().count(), 5, "{name}");
    }
}

#[test]
fn new_file_and_blocked_commands_in_archives() {
    let mut t = with_archive("x.zip");
    t.k(K::Enter);
    t.k(K::F(2));
    assert!(t.screen().contains("does not work inside"));
    t.k(K::Enter).key(Key::shift(K::F(4)));
    t.key(Key::ctrl(K::Char('y'))).typed("docs/jegyzet.txt").k(K::Enter).typed("szia");
    assert!(t.screen().contains("jegyzet.txt*"), "{}", t.screen());
    t.k(K::F(2)).k(K::F(10));
    t.k(K::Down).k(K::Enter);
    assert!(t.a.panels[0].goto(&"jegyzet.txt".into()));
    // An edited file is kept if the archive has become unusable meanwhile.
    t.k(K::F(4)).typed("!").k(K::F(2));
    fs::write(t.d.path().join("l/x.zip"), "elromlott").unwrap();
    t.k(K::F(10)).k(K::Enter);
    let s = t.screen();
    assert!(s.contains("Your edited file"), "{s}");
    let dir = fs::read_dir(std::env::temp_dir()).unwrap().flatten().find(|e| {
        e.file_name().to_string_lossy().starts_with(&format!(".hc-{}-", std::process::id())) && e.path().join("jegyzet.txt").exists()
    });
    let dir = dir.unwrap().path();
    assert_eq!(fs::read_to_string(dir.join("jegyzet.txt")).unwrap(), "!szia");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn leaves_an_archive_that_changed() {
    let mut t = with_archive("x.zip");
    t.k(K::Enter);
    fs::write(t.d.path().join("l/x.zip"), "nem archívum").unwrap();
    t.a.event(Event::Focus);
    assert_eq!(t.on(), "x.zip");
    assert!(t.a.panels[0].arc.is_none());
    t.k(K::Enter);
    // The message may be broken into lines anywhere.
    let s = t.screen();
    assert!(s.contains(" Error ") && s.contains("tar.gz"), "{s}");
    t.k(K::Enter);
    // Any name can be tried with Ctrl-PgDn; typed absolute paths leave an archive.
    let mut t = with_archive("x.zip");
    fs::rename(t.d.path().join("l/x.zip"), t.d.path().join("l/x.dat")).unwrap();
    t.key(Key::ctrl(K::Char('r'))).k(K::End);
    t.a.panels[0].goto(&"x.dat".into());
    t.key(Key::ctrl(K::PgDn));
    assert!(t.a.panels[0].arc.is_some());
    let r = t.d.path().join("r");
    t.a.run(&format!("cd {}", r.display()));
    assert!(t.a.panels[0].arc.is_none() && t.a.cwd().ends_with("r"), "{}", t.screen());
}

#[test]
fn deletes_to_the_trash() {
    let mut t = start();
    #[cfg(all(unix, not(target_os = "macos")))]
    std::env::set_var("XDG_DATA_HOME", std::env::temp_dir().join("hc-test-data"));
    t.key(Key::alt(K::Char('a'))).k(K::Esc).k(K::F(8));
    assert!(t.screen().contains(&format!("[x] Move to the {}", platform::TRASH)));
    t.k(K::Enter);
    assert!(!t.has("l/alma.txt") && t.has("l/beta.rs"));
}

#[test]
fn attributes_split_and_checksums() {
    let mut t = start();
    t.key(Key::alt(K::Char('a'))).k(K::Esc);
    t.a.exec(Cmd::Attrs);
    assert!(t.screen().contains("Attributes of \"alma.txt\""));
    // Down past the check boxes to the time.
    for _ in platform::ATTRS {
        t.k(K::Down);
    }
    t.typed("2001-02-03 04:05:06").k(K::Enter);
    let m = fs::metadata(t.d.path().join("l/alma.txt")).unwrap().modified().unwrap();
    assert_eq!(chrono::DateTime::<chrono::Local>::from(m).format(TIME).to_string(), "2001-02-03 04:05:06");
    t.a.exec(Cmd::Split);
    t.typed("2").k(K::Enter);
    assert!(t.has("r/alma.txt.003") && t.has("r/alma.txt.crc"));
    t.k(K::Tab).key(Key::alt(K::Char('a'))).k(K::Esc);
    t.a.exec(Cmd::Join);
    t.typed("ujra").k(K::Enter);
    assert!(t.screen().contains("The checksum is right"));
    t.k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("r/ujra")).unwrap(), "piros");
    t.a.exec(Cmd::Sums);
    t.typed("x.b3").k(K::Enter).key(Key::alt(K::Char('x'))).k(K::Esc);
    t.a.exec(Cmd::Verify);
    t.settle();
    assert!(t.screen().contains("files are intact"), "{}", t.screen());
}

/// Runs the original 7-Zip where it is installed, as a second opinion on the files.
fn seven_zip(args: &[&str], dir: &Path) -> Option<bool> {
    let o = std::process::Command::new("7z").args(args).current_dir(dir).stdin(std::process::Stdio::null()).output().ok()?;
    if !o.status.success() {
        eprintln!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
    Some(o.status.success())
}

#[test]
fn archives_with_a_password() {
    for name in ["x.zip", "x.7z"] {
        let mut t = start();
        let l = t.d.path().join("l");
        fs::write(l.join("docs/nagy.bin"), "őszibarack ".repeat(400_000)).unwrap();
        t.k(K::Char('+')).typed("*").k(K::Enter).k(K::Down).k(K::Ins).key(Key::alt(K::F(5)));
        t.key(Key::ctrl(K::Char('y'))).typed(name).k(K::Tab).typed("titok").k(K::Tab).typed("más");
        assert!(!t.screen().contains("titok") && t.screen().contains("*****"), "{}", t.screen());
        t.k(K::Enter);
        assert!(t.screen().contains("not the same"), "{}", t.screen());
        t.k(K::Enter);
        t.key(Key::alt(K::F(5))).key(Key::ctrl(K::Char('y'))).typed(name);
        t.k(K::Tab).typed("titok").k(K::Tab).typed("titok").k(K::Enter);
        assert!(t.a.modals.is_empty() && t.has(&format!("l/{name}")), "{}", t.screen());
        assert!(secret::get(&l.join(name)).is_none());
        assert!(seven_zip(&["t", "-ptitok", name], &l).unwrap_or(true));
        assert!(!seven_zip(&["t", "-prossz", name], &l).unwrap_or(false));

        let ask = "Password of the archive";
        assert!(t.a.panels[0].goto(&name.into()));
        t.k(K::Enter);
        if name == "x.7z" {
            // Even the names need it.
            assert!(t.screen().contains(ask), "{}", t.screen());
            t.typed("rossz").k(K::Enter);
            assert!(t.screen().contains("This password is wrong"), "{}", t.screen());
            t.typed("titok").k(K::Enter);
        }
        assert!(t.a.panels[0].arc.is_some(), "{}", t.screen());
        t.a.panels[0].goto(&"docs".into());
        t.k(K::F(5)).k(K::Enter);
        if name == "x.zip" {
            assert!(t.screen().contains(ask), "{}", t.screen());
            t.typed("rossz").k(K::Enter);
            assert!(t.screen().contains("This password is wrong"), "{}", t.screen());
            t.typed("titok").k(K::Enter);
        }
        assert!(t.a.modals.is_empty(), "{}", t.screen());
        assert!(fs::read(t.d.path().join("r/docs/nagy.bin")).unwrap() == "őszibarack ".repeat(400_000).as_bytes());

        // What is added gets the same password, and the rest keeps it.
        fs::write(t.d.path().join("r/uj.txt"), "új szöveg").unwrap();
        t.k(K::Tab).key(Key::ctrl(K::Char('r')));
        t.a.panels[1].goto(&"uj.txt".into());
        t.k(K::F(5)).k(K::Enter);
        assert!(t.a.panels[0].all.iter().any(|e| e.name == "uj.txt"), "{}", t.screen());
        t.k(K::Tab);
        t.a.panels[0].goto(&"alma.txt".into());
        t.key(Key::shift(K::F(8))).k(K::Enter);
        assert!(!t.a.panels[0].all.iter().any(|e| e.name == "alma.txt"), "{}", t.screen());
        assert!(seven_zip(&["t", "-ptitok", name], &l).unwrap_or(true));
        assert!(!seven_zip(&["t", "-prossz", name, "uj.txt"], &l).unwrap_or(false));

        // Leaving the archive forgets the password.
        t.k(K::Home).k(K::Enter);
        t.a.tick();
        assert!(t.a.panels[0].arc.is_none() && secret::get(&l.join(name)).is_none());
        // Without the password nothing is unpacked, and there is no other question.
        fs::remove_dir_all(t.d.path().join("r/docs")).unwrap();
        t.key(Key::alt(K::F(6))).k(K::Enter);
        assert!(t.screen().contains(ask), "{}", t.screen());
        t.k(K::Esc);
        assert!(t.a.modals.is_empty() && !t.has("r/docs/nagy.bin"), "{}", t.screen());
    }
}

/// Archives of the original program, with each kind of encryption.
#[test]
fn reads_archives_of_7_zip() {
    for (name, args) in [
        ("aes.zip", vec!["-mem=AES256"]),
        ("old.zip", vec!["-mem=ZipCrypto"]),
        ("clear.7z", vec![]),
        ("hidden.7z", vec!["-mhe=on"]),
    ] {
        let mut t = start();
        let l = t.d.path().join("l");
        let args = [&["a", "-ptitok"], &args[..], &[name, "alma.txt", "beta.rs"]].concat();
        if seven_zip(&args, &l) != Some(true) {
            return;
        }
        t.key(Key::ctrl(K::Char('r')));
        t.a.panels[0].goto(&name.into());
        t.key(Key::alt(K::F(6))).k(K::Enter).typed("titok").k(K::Enter);
        assert!(t.a.modals.is_empty(), "{name} {}", t.screen());
        assert_eq!(fs::read_to_string(t.d.path().join("r/alma.txt")).unwrap(), "piros", "{name}");
        // Adding to it keeps the encryption, too.
        t.k(K::Enter);
        if name == "hidden.7z" {
            t.typed("titok").k(K::Enter);
        }
        fs::write(t.d.path().join("r/uj.txt"), "új").unwrap();
        t.k(K::Tab).key(Key::ctrl(K::Char('r')));
        t.a.panels[1].goto(&"uj.txt".into());
        t.k(K::F(5)).k(K::Enter);
        if name != "hidden.7z" {
            t.typed("titok").k(K::Enter);
        }
        assert!(t.a.modals.is_empty(), "{name} {}", t.screen());
        assert_eq!(seven_zip(&["t", "-ptitok", name], &l), Some(true), "{name}");
        assert_eq!(seven_zip(&["t", "-prossz", name, "uj.txt"], &l), Some(false), "{name}");
        // Names are hidden only if they were.
        let open = seven_zip(&["l", "-prossz", name], &l);
        assert_eq!(open, Some(name != "hidden.7z"), "{name}");
    }
}

/// Logs in on the left panel to a server that shows `far`.
fn on_server(asks: bool) -> (T, crate::sftp_server::Server) {
    let mut t = start();
    std::env::set_var("HC_SSH", std::env::temp_dir().join(format!("hc-test-ssh-{}", std::process::id())));
    std::env::remove_var("SSH_AUTH_SOCK");
    let far = t.d.path().join("far");
    fs::create_dir_all(far.join("home/kint")).unwrap();
    fs::write(far.join("home/kint/mély.txt"), "mélyen").unwrap();
    fs::write(far.join("home/távoli.txt"), "messziről").unwrap();
    let s = crate::sftp_server::start(&far, asks);
    t.key(Key::ctrl(K::F(9)));
    if matches!(t.a.modals.last(), Some(Modal::List(..))) {
        t.k(K::End).k(K::Enter);
    }
    t.typed(&format!("joe@localhost:{}", s.port)).k(K::Enter);
    assert!(t.screen().contains("SHA256:"), "{}", t.screen());
    t.typed("y");
    (t, s)
}

#[test]
fn works_on_a_server() {
    let (mut t, s) = on_server(false);
    assert!(t.screen().contains("Password of joe"), "{}", t.screen());
    t.typed("rossz").k(K::Enter);
    assert!(t.screen().contains("did not accept"), "{}", t.screen());
    t.typed("titok").k(K::Enter);
    let names = |t: &T, i: usize| t.a.panels[i].all.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&t, 0), ["..", "kint", "távoli.txt"], "{}", t.screen());
    let base = format!("sftp://joe@localhost:{}", s.port);
    assert_eq!(t.a.base().to_str().unwrap(), format!("{base}/home"));
    assert_eq!(t.a.cfg.hosts[0], format!("joe@localhost:{}", s.port));

    // Down and up; the cursor comes back.
    t.k(K::Down).k(K::Enter);
    assert_eq!(names(&t, 0), ["..", "mély.txt"]);
    t.k(K::Enter);
    assert_eq!(t.on(), "kint");
    // A directory comes here, with its content and time.
    t.k(K::F(5)).k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("r/kint/mély.txt")).unwrap(), "mélyen", "{}", t.screen());
    let time = |p: &str| {
        let m = fs::metadata(t.d.path().join(p)).unwrap().modified().unwrap();
        m.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
    };
    assert_eq!(time("r/kint/mély.txt"), time("far/home/kint/mély.txt"));

    // A big one goes there, over a name that is taken.
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(t.d.path().join("r/távoli.txt"), &big).unwrap();
    t.k(K::Tab).key(Key::ctrl(K::Char('r')));
    t.a.panels[1].goto(&"távoli.txt".into());
    t.k(K::F(5)).k(K::Enter);
    assert!(t.screen().contains("The following file exists"), "{}", t.screen());
    t.typed("o");
    assert!(fs::read(t.d.path().join("far/home/távoli.txt")).unwrap() == big, "{}", t.screen());
    assert!(t.a.panels[0].all.iter().any(|e| e.size == 3_000_000));
    // Moving there takes the source away.
    t.a.panels[1].goto(&"kint".into());
    t.k(K::F(6)).key(Key::ctrl(K::Char('y'))).typed(&format!("{base}/home/új/ág")).k(K::Enter);
    assert!(t.has("far/home/új/ág/mély.txt") && !t.has("r/kint"), "{}", t.screen());

    // On the server: rename, new directory, edit, view, delete.
    t.k(K::Tab);
    t.a.panels[0].goto(&"távoli.txt".into());
    t.key(Key::shift(K::F(6))).typed("kicsi.txt").k(K::Enter);
    assert!(t.has("far/home/kicsi.txt") && !t.has("far/home/távoli.txt"), "{}", t.screen());
    assert_eq!(t.on(), "kicsi.txt");
    t.k(K::F(7)).typed("mappa").k(K::Enter);
    assert!(t.has("far/home/mappa"));
    assert_eq!(t.on(), "mappa");
    t.a.panels[0].goto(&"kicsi.txt".into());
    fs::write(t.d.path().join("far/home/kicsi.txt"), "egy").unwrap();
    t.key(Key::ctrl(K::Char('r'))).k(K::F(4)).typed("kettő ").k(K::F(2)).k(K::F(10));
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    assert_eq!(fs::read_to_string(t.d.path().join("far/home/kicsi.txt")).unwrap(), "kettő egy");
    // Somebody else changes it while it is being edited.
    t.k(K::F(4)).typed("x").k(K::F(2));
    fs::write(t.d.path().join("far/home/kicsi.txt"), "más írta közben").unwrap();
    t.k(K::F(10));
    assert!(t.screen().contains("The following file exists"), "{}", t.screen());
    t.k(K::Enter);
    assert!(t.screen().contains("Your edited file"), "{}", t.screen());
    t.k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("far/home/kicsi.txt")).unwrap(), "más írta közben");
    t.k(K::F(3));
    assert!(t.screen().contains("más írta közben"), "{}", t.screen());
    t.k(K::Esc);

    // The connection breaks and comes back by itself.
    s.cut.store(true, std::sync::atomic::Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(100));
    t.key(Key::shift(K::F(8))).k(K::Enter);
    assert!(!t.has("far/home/kicsi.txt"), "{}", t.screen());
    assert!(!names(&t, 0).contains(&"kicsi.txt".to_string()));

    // Commands go on in the local directory, and above the root is the way back.
    t.typed("cd /").k(K::Enter);
    assert_eq!(names(&t, 0), ["..", "home"], "{}", t.screen());
    t.k(K::Home).k(K::Enter);
    assert!(t.a.panels[0].remote.is_none() && t.a.cwd().ends_with("l"));
}

#[test]
fn servers_and_archives() {
    let (mut t, _s) = on_server(true);
    assert!(t.screen().contains("Two answers") && t.screen().contains("Code:"), "{}", t.screen());
    t.typed("titok").k(K::Tab).typed("123").k(K::Enter);
    assert!(t.a.on_server(), "{}", t.screen());
    // From an archive to the server.
    let r = t.d.path().join("r");
    fs::write(r.join("alma.txt"), "piros").unwrap();
    let job = Job::pack(vec![r.join("alma.txt")], r.join("x.zip"), None);
    t.a.push_job(job);
    t.settle();
    t.k(K::Tab);
    t.a.panels[1].goto(&"x.zip".into());
    t.k(K::Enter).k(K::End);
    assert_eq!(t.on(), "alma.txt");
    t.k(K::F(6)).k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("far/home/alma.txt")).unwrap(), "piros", "{}", t.screen());
    assert_eq!(t.a.panels[1].all.len(), 1);
    // And from the server into the archive.
    t.k(K::Tab);
    t.a.panels[0].goto(&"kint".into());
    t.k(K::F(5)).k(K::Enter);
    assert!(t.a.panels[1].all.iter().any(|e| e.name == "kint"), "{}", t.screen());
    // What cannot work says so.
    t.key(Key::alt(K::F(5)));
    assert!(t.screen().contains("does not work on a server"));
}

/// Compares left and right, checks the window and starts the work.
fn sync(t: &mut T, content: bool) {
    t.key(Key::ctrl(K::F(8)));
    if content {
        t.k(K::Tab).k(K::Tab).k(K::Char(' '));
    }
    t.k(K::Enter);
}

#[test]
fn synchronizes_directories() {
    let mut t = start();
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    let put = |t: &T, p: &str, s: &str, time: Option<std::time::SystemTime>| {
        let p = t.d.path().join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, s).unwrap();
        if let Some(x) = time {
            platform::set_time(&p, x).unwrap();
        }
    };
    fs::remove_dir(t.d.path().join("l/src")).unwrap();
    put(&t, "l/docs/a/új.txt", "új", None);
    put(&t, "r/alma.txt", "régi piros", Some(old));
    put(&t, "r/beta.rs", "fn main() {}", None);
    platform::set_time(&t.d.path().join("l/beta.rs"), old).unwrap();
    put(&t, "r/csak jobb.txt", "jobb", None);
    put(&t, "l/egyforma", "x", Some(old));
    put(&t, "r/egyforma", "x", Some(old));
    put(&t, "l/ütközik", "x", None);
    fs::create_dir_all(t.d.path().join("r/ütközik")).unwrap();
    fs::create_dir_all(t.d.path().join("r/üres")).unwrap();
    sync(&mut t, false);
    let s = t.a.draw(110, 25).dump();
    let line = |n: &str| s.lines().find(|l| l.contains(n)).unwrap_or_else(|| panic!("{n}\n{s}")).to_string();
    assert!(line("docs/a/új.txt").contains("──»") && line("alma.txt").contains("──»"), "{s}");
    assert!(line("beta.rs").contains("«──") && line("csak jobb").contains("«──") && line("üres").contains("«──"));
    assert!(line("ütközik").contains(" ! ") && !s.contains("egyforma"));
    for (w, h) in [(80, 25), (30, 9), (1, 1)] {
        t.a.draw(w, h);
    }
    t.k(K::F(2));
    assert!(t.screen().contains("egyforma"));
    // One file is deleted instead of copied; one stays as it is.
    let Some(Modal::Sync(v)) = t.a.modals.last() else { panic!() };
    let at = |n: &str| v.rows.iter().position(|r| r.name == n).unwrap();
    let (jobb, beta) = (at("csak jobb.txt"), at("beta.rs"));
    t.k(K::Home);
    (0..jobb).for_each(|_| { t.k(K::Down); });
    t.k(K::Right).k(K::Home);
    (0..beta).for_each(|_| { t.k(K::Down); });
    t.k(K::Char(' ')).k(K::F(5));
    assert!(t.screen().contains("1 FILES WILL BE DELETED"), "{}", t.screen());
    t.a.cfg.trash = false;
    // The cursor is on Cancel.
    t.k(K::Enter).k(K::F(5)).k(K::Left).k(K::Enter);
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    let read = |p: &str| fs::read_to_string(t.d.path().join(p)).unwrap();
    assert_eq!((&read("r/docs/a/új.txt")[..], &read("r/alma.txt")[..]), ("új", "piros"));
    assert_eq!((&read("l/beta.rs")[..], &read("r/beta.rs")[..]), ("fn main", "fn main() {}"));
    assert!(t.has("l/üres") && !t.has("r/csak jobb.txt") && !t.has("l/csak jobb.txt"));
    fs::remove_file(t.d.path().join("l/beta.rs")).unwrap();
    fs::remove_file(t.d.path().join("l/ütközik")).unwrap();
    fs::remove_dir(t.d.path().join("r/ütközik")).unwrap();
    fs::remove_file(t.d.path().join("r/beta.rs")).unwrap();
    sync(&mut t, false);
    assert!(t.screen().contains("directories are the same"), "{}", t.screen());
    t.k(K::Enter);
    // The time can differ if the content does not, and the other way round.
    platform::set_time(&t.d.path().join("r/alma.txt"), old).unwrap();
    put(&t, "r/egyforma", "y", Some(old));
    sync(&mut t, true);
    let Some(Modal::Sync(v)) = t.a.modals.last() else { panic!("{}", t.screen()) };
    let v: Vec<_> = v.rows.iter().filter(|r| !r.same).map(|r| (&r.name[..], r.way)).collect();
    assert_eq!(v, [("egyforma", ops::Way::Stay)]);
}

#[test]
fn synchronizing_deletes_only_what_was_seen() {
    let mut t = start();
    for n in ["docs", "src"] {
        fs::remove_dir(t.d.path().join("l").join(n)).unwrap();
    }
    fs::create_dir(t.d.path().join("r/empty")).unwrap();
    fs::write(t.d.path().join("r/old.txt"), "old").unwrap();
    #[cfg(unix)]
    {
        fs::create_dir(t.d.path().join("r/links")).unwrap();
        std::os::unix::fs::symlink("/nowhere", t.d.path().join("r/links/x")).unwrap();
    }
    t.a.cfg.trash = false;
    sync(&mut t, false);
    let Some(Modal::Sync(v)) = t.a.modals.last_mut() else { panic!() };
    assert!(v.rows.iter().all(|r| r.name != "links"));
    v.rows.iter_mut().for_each(|r| r.way = ops::Way::Right);
    // Something arrives while the window is open.
    fs::write(t.d.path().join("r/empty/new.txt"), "new").unwrap();
    fs::write(t.d.path().join("r/old.txt"), "newer").unwrap();
    t.k(K::F(5)).k(K::Left).k(K::Enter);
    assert!(t.screen().contains("has changed since"), "{}", t.screen());
    for _ in 0..2 {
        t.k(K::Right).k(K::Enter);
    }
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    assert!(t.has("r/empty/new.txt") && t.has("r/old.txt") && t.has("r/alma.txt"));
}

#[test]
fn synchronizes_with_a_server() {
    let (mut t, _s) = on_server(false);
    t.typed("titok").k(K::Enter);
    fs::write(t.d.path().join("r/innen.txt"), "innen").unwrap();
    sync(&mut t, false);
    t.k(K::F(5)).k(K::Enter);
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    assert_eq!(fs::read_to_string(t.d.path().join("r/kint/mély.txt")).unwrap(), "mélyen");
    assert_eq!(fs::read_to_string(t.d.path().join("far/home/innen.txt")).unwrap(), "innen");
    sync(&mut t, false);
    assert!(t.screen().contains("directories are the same"), "{}", t.screen());
}

#[test]
fn plugins_open_and_show() {
    let mut t = start();
    fs::write(t.d.path().join("l/x.box"), "QW").unwrap();
    fs::write(t.d.path().join("l/a.show"), "abc").unwrap();
    t.a.reload_all();
    t.goto("a.show").k(K::F(3));
    assert!(t.screen().contains("aabbcc"), "{}", t.screen());
    t.k(K::Esc).key(Key::alt(K::F(3)));
    assert!(t.screen().contains("abc") && !t.screen().contains("aabb"));
    t.k(K::Esc).goto("x.box").k(K::Enter);
    assert!(t.screen().contains("1 files are not shown"), "{}", t.screen());
    t.k(K::Enter);
    assert!(t.screen().contains("empty") && t.screen().contains("big"));
    t.goto("bad").k(K::F(5)).k(K::Enter);
    assert!(t.screen().contains("this one is broken"), "{}", t.screen());
    t.k(K::Esc);
    while !t.a.modals.is_empty() {
        t.k(K::Esc);
    }
    for n in ["dir", "big"] {
        t.goto(n).k(K::Ins);
    }
    t.k(K::F(5)).k(K::Enter);
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    assert_eq!(fs::read(t.d.path().join("r/dir/aa")).unwrap(), b"Q");
    assert_eq!(fs::read(t.d.path().join("r/big")).unwrap().len(), 900_000);
    t.goto("big").k(K::F(8)).k(K::Enter);
    assert!(t.screen().contains("Archives of a plugin can only"), "{}", t.screen());
    while !t.a.modals.is_empty() {
        t.k(K::Esc);
    }
    t.a.exec(Cmd::Plugins);
    assert!(t.screen().contains("does not answer"), "{}", t.screen());
    assert!(t.k(K::End).screen().contains("Toy (toy.wasm)"), "{}", t.screen());
}

/// A PNG of one red pixel.
fn dot() -> Vec<u8> {
    let mut b = std::io::Cursor::new(vec![]);
    image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0])).write_to(&mut b, image::ImageFormat::Png).unwrap();
    b.into_inner()
}

#[test]
fn pictures_and_music() {
    let mut t = start();
    for n in ["a.png", "b.png", "c.png"] {
        fs::write(t.d.path().join("l").join(n), dot()).unwrap();
    }
    fs::write(t.d.path().join("l/x.mp3"), "nothing").unwrap();
    t.a.reload_all();
    t.goto("a.png").k(K::F(3));
    let b = t.a.draw(80, 25);
    assert_eq!(b.pics.len(), 1);
    assert!(b.row(0).contains("PNG  1 x 1  100%"), "{}", b.row(0));
    assert_eq!(b.get(40, 12).ch, PICTURE);
    for (w, h) in [(30, 9), (7, 3), (1, 1)] {
        t.a.draw(w, h).blocks((8, 16), true);
    }
    // Help lies above the picture.
    t.k(K::F(1));
    assert_ne!(t.a.draw(80, 25).get(40, 12).ch, PICTURE);
    t.k(K::Esc).k(K::Right).k(K::Char(' ')).k(K::Char(' '));
    assert!(t.screen().contains("c.png"));
    t.k(K::Esc);
    assert_eq!(t.on(), "c.png");
    t.key(Key::alt(K::F(3)));
    assert!(t.screen().contains("PNG") && t.a.draw(80, 25).pics.is_empty());
    t.k(K::Esc).key(Key::ctrl(K::Char('q')));
    t.goto("a.png");
    t.a.draw(80, 25);
    t.settle();
    assert_eq!(t.a.draw(80, 25).pics.len(), 1);
    t.goto("x.mp3").k(K::F(3));
    std::thread::sleep(Duration::from_millis(50));
    assert!(t.screen().contains("Music"));
    for (w, h) in [(30, 9), (7, 3), (1, 1)] {
        t.a.draw(w, h);
    }
    t.k(K::Esc);
    assert!(t.a.music.is_none() && t.a.modals.is_empty());
    // In the quick view: a key or a click starts and stops, without the window.
    assert!(t.screen().contains("► Play"));
    t.k(K::Char(' '));
    assert!(t.a.music.is_some() && t.a.modals.is_empty() && t.a.line.is_empty());
    assert!(t.screen().contains("■ Stop"));
    t.k(K::Char(' '));
    assert!(t.a.music.is_none());
    let s = t.screen();
    let y = s.lines().position(|l| l.contains("► Play")).unwrap() as i32;
    t.a.event(Event::Mouse(Mouse::Left, 44, y));
    assert!(t.a.music.take().is_some());
    // Elsewhere, and in a command, it is a space.
    t.typed("dir").k(K::Char(' '));
    assert!(t.a.music.is_none() && !t.a.line.is_empty());
    t.k(K::Esc).goto("a.png");
    t.a.draw(80, 25);
    t.k(K::Char(' '));
    assert!(t.a.music.is_none());
}

#[test]
fn quick_view_of_everything() {
    let mut t = start();
    fs::write(t.d.path().join("l/docs/hat.txt"), "123456").unwrap();
    fs::write(t.d.path().join("l/x.box"), "QW").unwrap();
    fs::write(t.d.path().join("l/a.show"), "abc").unwrap();
    fs::write(t.d.path().join("l/docs/a.png"), dot()).unwrap();
    t.a.reload_all();
    t.goto("docs").key(Key::alt(K::F(5))).k(K::Home);
    for _ in 0..300 { t.k(K::Del); }
    t.typed("a.zip").k(K::Enter);
    t.key(Key::ctrl(K::Char('q')));
    let mut look = |n: &str| {
        t.goto(n).screen();
        std::thread::sleep(Duration::from_millis(120));
        t.settle();
        t.screen()
    };
    let s = look("docs");
    assert!(s.contains("2 files") && s.contains("hat.txt"), "{s}");
    assert!(look("a.show").contains("aabbcc"));
    let s = look("a.zip");
    assert!(s.contains("Archive") && s.contains("docs/hat.txt"), "{s}");
    assert!(look("..").contains("The directory above"));
    t.goto("a.zip").k(K::Enter).goto("docs").k(K::Enter);
    let mut look = |n: &str| {
        t.goto(n).screen();
        std::thread::sleep(Duration::from_millis(120));
        t.settle();
        (t.screen(), t.a.draw(80, 25).pics.len())
    };
    assert!(look("hat.txt").0.contains("123456"));
    let (s, n) = look("a.png");
    assert_eq!(n, 1, "{s}");
}

#[test]
fn jobs_in_the_background() {
    let mut t = start();
    let r = t.d.path().join("r");
    fs::write(r.join("alma.txt"), "old").unwrap();
    // The first one asks, so the second has to wait.
    t.goto("alma.txt").k(K::F(5)).k(K::Tab).k(K::Tab).k(K::Tab).k(K::Enter);
    t.goto("beta.rs").k(K::F(5)).k(K::Tab).k(K::Tab).k(K::Tab).k(K::Enter);
    t.a.tick();
    let s = t.screen();
    assert!(t.a.modals.is_empty() && s.contains("2 jobs asks"), "{s}");
    assert!(!r.join("beta.rs").exists());
    // Work goes on meanwhile.
    t.k(K::F(7)).typed("uj").k(K::Enter);
    assert!(t.d.path().join("l/uj").is_dir());
    t.key(Key::ctrl(K::F(10)));
    let s = t.screen();
    assert!(s.contains("Asks: press Enter") && s.contains("Waits for the one before"), "{s}");
    // The window of the job with its question.
    t.k(K::Enter);
    assert!(t.screen().contains("Overwrite"));
    t.k(K::Char('o'));
    assert_eq!(fs::read(r.join("alma.txt")).unwrap(), fs::read(t.d.path().join("l/alma.txt")).unwrap());
    t.a.tick();
    t.settle();
    assert!(r.join("beta.rs").is_file() && t.a.jobs.list.is_empty());
    t.a.tick();
    assert!(t.screen().contains("beta"));
}

#[test]
fn a_waiting_job_can_be_stopped() {
    let mut t = start();
    let r = t.d.path().join("r");
    fs::write(r.join("alma.txt"), "old").unwrap();
    t.goto("alma.txt").k(K::F(5)).k(K::Tab).k(K::Tab).k(K::Tab).k(K::Enter);
    t.goto("beta.rs").k(K::F(5)).k(K::Tab).k(K::Tab).k(K::Tab).k(K::Enter);
    t.key(Key::ctrl(K::F(10))).k(K::Down).k(K::Del);
    while t.a.jobs.list.len() > 1 { t.a.tick(); }
    t.k(K::Del);
    while !t.a.jobs.list.is_empty() { t.a.tick(); }
    assert!(!r.join("beta.rs").exists() && fs::read(r.join("alma.txt")).unwrap() == b"old");
    assert!(t.screen().contains("Nothing is running"));
    t.k(K::Esc);
    assert!(t.a.modals.is_empty());
}

#[test]
fn renames_many_files() {
    let mut t = start();
    let l = t.d.path().join("l");
    for (n, s) in [("1.t", "one"), ("2.t", "two"), ("3.t", "three")] {
        fs::write(l.join(n), s).unwrap();
    }
    t.a.reload_all();
    let read = |n: &str| fs::read_to_string(l.join(n)).unwrap_or_default();
    for n in ["1.t", "2.t", "3.t"] {
        t.goto(n).k(K::Ins);
    }
    // 1 -> 2, 2 -> 3, 3 -> 4: each takes the name of the next one.
    t.key(Key::shift(K::F(2))).key(Key::ctrl(K::Char('y'))).typed("[C]");
    for _ in 0..4 { t.k(K::Tab); }
    t.key(Key::ctrl(K::Char('y'))).typed("2");
    let s = t.screen();
    assert!(s.contains("3 files") && s.contains("4.t"), "{s}");
    t.k(K::Enter);
    assert!(t.a.modals.is_empty());
    assert_eq!((read("1.t"), read("2.t"), read("3.t"), read("4.t")), ("".into(), "one".into(), "two".into(), "three".into()));
    // And back.
    t.goto("2.t").key(Key::shift(K::F(2))).k(K::F(8));
    assert_eq!((read("1.t"), read("2.t"), read("3.t"), read("4.t")), ("one".into(), "two".into(), "three".into(), "".into()));
    // A name in use is refused.
    t.goto("1.t").key(Key::shift(K::F(2))).key(Key::ctrl(K::Char('y'))).typed("2");
    assert!(t.screen().contains("Exists: 2.t"));
    t.k(K::Enter);
    assert!(t.screen().contains("cannot be used"));
    t.k(K::Esc).k(K::Esc);
    // A cycle, as the job itself sees it.
    let p = |a: &str, b: &str| (OsString::from(a), OsString::from(b));
    let done = ops::Renamed::default();
    t.a.push_job(Job::rename(l.clone(), vec![p("1.t", "2.t"), p("2.t", "1.t"), p("3.t", "3.T")], done.clone()));
    t.settle();
    assert_eq!((read("1.t"), read("2.t"), read("3.T")), ("two".into(), "one".into(), "three".into()));
    assert_eq!(done.lock().unwrap().len(), 3);
}

#[test]
fn searches_into_a_panel() {
    let mut t = start();
    let l = t.d.path().join("l");
    fs::write(l.join("docs/a.md"), "egy\nkulcs itt\n").unwrap();
    fs::write(l.join("src/b.md"), "KULCS").unwrap();
    t.a.reload_all();
    t.goto("docs").key(Key::alt(K::F(5))).k(K::Home);
    for _ in 0..300 { t.k(K::Del); }
    t.typed("a.zip").k(K::Enter);
    let find = |t: &mut T, inside: bool| {
        t.key(Key::alt(K::F(7))).key(Key::ctrl(K::Char('y'))).typed("*.md").k(K::Tab).key(Key::ctrl(K::Char('y'))).typed("kulcs");
        if inside {
            for _ in 0..5 { t.k(K::Tab); }
            t.k(K::Char(' '));
        }
        t.k(K::Enter);
    };
    find(&mut t, true);
    let s = t.screen();
    assert!(s.contains("3 files found") && s.contains("a.md:2: kulcs itt"), "{s}");
    // F3 shows the text itself, also from an archive.
    t.k(K::Home).k(K::F(3));
    assert!(matches!(t.a.modals.last(), Some(Modal::View(_))));
    assert!(t.screen().contains("kulcs itt"));
    t.k(K::Esc).k(K::Enter);
    let on = t.a.panels[0].location();
    assert!(on.ends_with("a.zip/docs") || on.ends_with("docs"), "{on:?}");
    assert_eq!(t.on(), "a.md");
    t.a.chdir(&l);
    // As a panel: copying and deleting work from several directories at once.
    find(&mut t, false);
    t.k(K::F(5));
    let s = t.screen();
    assert!(s.contains("Found: *.md kulcs") && t.a.panels[0].all.len() == 4, "{s}");
    t.goto(&["docs", "a.md"].join(std::path::MAIN_SEPARATOR_STR)).k(K::Ins);
    t.goto(&["src", "b.md"].join(std::path::MAIN_SEPARATOR_STR)).k(K::Ins);
    t.k(K::F(5)).k(K::Enter);
    let r = t.d.path().join("r");
    assert!(r.join("a.md").is_file() && r.join("b.md").is_file());
    // The cursor is on the last file: its directory.
    t.goto(&["src", "b.md"].join(std::path::MAIN_SEPARATOR_STR)).key(Key::ctrl(K::PgUp));
    assert_eq!((t.on(), t.a.panels[0].dir.clone()), ("b.md".into(), l.join("src")));
    // `..` leaves the list.
    t.a.chdir(&l);
    find(&mut t, false);
    t.k(K::F(5)).k(K::Home).k(K::Enter);
    assert!(t.a.panels[0].found.is_none() && t.a.panels[0].dir == l);
}

#[test]
fn hex_editor_and_comparison() {
    let mut t = start();
    let (l, r) = (t.d.path().join("l"), t.d.path().join("r"));
    fs::write(l.join("beta.rs"), "abc\nd").unwrap();
    fs::write(r.join("beta.rs"), "abc\nx").unwrap();
    t.a.reload_all();
    t.goto("beta.rs").key(Key::shift(K::F(7)));
    let s = t.screen();
    assert!(s.contains("1 differences") && s.contains("2 d"), "{s}");
    t.k(K::Esc).key(Key::shift(K::F(3))).typed("78");
    let s = t.screen();
    assert!(s.contains("Hex edit") && s.contains("0000000000: 78 62 63 0A"), "{s}");
    // Closing asks first; "Save" closes the window, too.
    t.k(K::Esc);
    assert!(t.screen().contains("Continue editing"));
    t.k(K::Enter);
    assert!(t.a.modals.is_empty());
    assert_eq!(fs::read(l.join("beta.rs")).unwrap(), b"xbc\nd");
    t.key(Key::shift(K::F(3))).k(K::F(5)).typed("4").k(K::Enter).k(K::F(7)).typed("62").k(K::Enter);
    assert!(t.screen().contains("not found"));
    t.k(K::Enter).k(K::Esc);
    fs::copy(l.join("beta.rs"), r.join("beta.rs")).unwrap();
    t.key(Key::shift(K::F(7)));
    assert!(t.screen().contains("are the same"));
    t.k(K::Enter);
    assert!(t.a.modals.is_empty());
}

/// A new container `name` on the left, with its recovery key.
fn in_safe(name: &str) -> (T, String) {
    let mut t = start();
    t.key(Key::ctrl(K::Char('t'))).k(K::Down).k(K::Enter);
    t.typed(name).k(K::Enter);
    assert!(t.screen().contains("The same again"), "{}", t.screen());
    t.typed("titok").k(K::Tab).typed("titkos").k(K::Enter);
    assert!(t.screen().contains("were not the same"), "{}", t.screen());
    t.typed("titok").k(K::Tab).typed("titok").k(K::Enter);
    let s = t.screen();
    let key = s.lines().find(|l| l.matches('-').count() == 7 || l.matches(' ').count() > 7 && l.contains("-")).unwrap_or(&s).to_string();
    assert!(s.contains("recovery key opens"), "{s}");
    t.k(K::Enter);
    (t, key)
}

fn bytes_in(p: &Path, what: &[u8]) -> bool {
    fs::read(p).unwrap().windows(what.len()).any(|w| w == what)
}

#[test]
fn works_in_a_container() {
    let (mut t, _) = in_safe("széf");
    let names = |t: &T, i: usize| t.a.panels[i].all.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
    let file = t.d.path().join("l/széf.hcv");
    assert!(t.a.base().to_str().unwrap().starts_with("hcv://"), "{}", t.screen());
    assert!(t.a.cfg.hosts.iter().all(|h| !h.contains("széf")));
    assert_eq!(names(&t, 0), [".."]);

    // Moved in: gone from the disk, and neither its name nor its content is readable.
    fs::create_dir_all(t.d.path().join("r/iratok/mély")).unwrap();
    fs::write(t.d.path().join("r/iratok/mély/szerződés.txt"), "nagyon titkos szöveg").unwrap();
    t.k(K::Tab).key(Key::ctrl(K::Char('r'))).goto("iratok").k(K::F(6)).k(K::Enter);
    assert!(!t.has("r/iratok"), "{}", t.screen());
    assert_eq!(names(&t, 0), ["..", "iratok"]);

    // Viewed and edited in place.
    t.k(K::Tab).goto("iratok").k(K::Enter).goto("mély").k(K::Enter).goto("szerződés.txt").k(K::F(3));
    assert!(t.screen().contains("nagyon titkos szöveg"), "{}", t.screen());
    assert!(matches!(t.a.modals.last(), Some(Modal::View(v)) if v.temp.is_none()));
    t.k(K::Esc).k(K::F(4)).typed("Ez ").k(K::F(2)).k(K::F(10));
    assert!(t.a.modals.is_empty() && t.a.editing.is_none(), "{}", t.screen());
    assert_eq!(t.on(), "szerződés.txt");
    t.a.exec(Cmd::PanelMode(1, Mode::Quick));
    assert!(t.screen().contains("Ez nagyon titkos"), "{}", t.screen());
    t.a.exec(Cmd::PanelMode(1, Mode::Quick));
    // Rename, new directory, new file, attributes of the program stay away from the disk.
    t.key(Key::shift(K::F(6))).typed("uj.txt").k(K::Enter);
    assert_eq!(t.on(), "uj.txt", "{}", t.screen());
    t.k(K::F(7)).typed("mappa").k(K::Enter);
    assert_eq!(names(&t, 0), ["..", "mappa", "uj.txt"]);
    // Out again.
    t.goto("uj.txt").k(K::F(5)).k(K::Enter);
    assert_eq!(fs::read_to_string(t.d.path().join("r/uj.txt")).unwrap(), "Ez nagyon titkos szöveg", "{}", t.screen());
    t.k(K::F(8));
    assert!(t.screen().contains("not even the password"), "{}", t.screen());
    t.k(K::Enter);
    assert_eq!(names(&t, 0), ["..", "mappa"]);

    // The open container cannot get into itself or be deleted.
    t.k(K::Tab);
    let dir = t.d.path().join("l");
    t.a.chdir(&dir);
    t.goto("széf.hcv").k(K::F(5)).k(K::Enter);
    assert!(t.screen().contains("open in a panel"), "{}", t.screen());
    t.k(K::Esc).key(Key::shift(K::F(8))).k(K::Enter);
    assert!(t.screen().contains("open in a panel") && file.exists(), "{}", t.screen());
    t.k(K::Esc);
    // Things that would need the disk are refused.
    t.k(K::Tab);
    t.a.exec(Cmd::Find);
    assert!(t.screen().contains("does not work"), "{}", t.screen());
    t.k(K::Enter);

    // Above the root is the file of the container, and the container closes.
    t.typed("cd /").k(K::Enter).k(K::Home).k(K::Enter);
    assert_eq!(t.on(), "széf.hcv", "{}", t.screen());
    t.a.tick();
    assert!(t.a.safes.is_empty() && safe::at_file(&file).is_none());
    // Read only now, because Windows locks it while it is open. Deleted files are still in it, encrypted.
    assert!(!bytes_in(&file, "titkos".as_bytes()) && !bytes_in(&file, "szerz".as_bytes()));

    // Again with the password; first with a wrong one.
    t.k(K::Enter).typed("rossz").k(K::Enter);
    assert!(t.screen().contains("does not open it"), "{}", t.screen());
    t.typed("titok").k(K::Enter);
    assert_eq!(names(&t, 0), ["..", "iratok"], "{}", t.screen());
    // Nobody is there for a long time.
    t.a.last_event = Instant::now() - IDLE - Duration::from_secs(1);
    t.a.tick();
    assert!(t.a.safes.is_empty() && !t.a.on_server(), "{}", t.screen());
    t.k(K::Enter);
    // Stopping at the password leaves everything as it was.
    t.k(K::Enter).k(K::Esc);
    assert!(t.a.modals.is_empty() && !t.a.on_server(), "{}", t.screen());
}

#[test]
fn keys_of_a_container() {
    let (mut t, key) = in_safe("kulcsos");
    let key: String = key.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let pick = |t: &mut T, n: usize| {
        t.a.exec(Cmd::Safe);
        for _ in 0..n {
            t.k(K::Down);
        }
        t.k(K::Enter);
    };
    // Another password, then the first is removed.
    pick(&mut t, 1);
    t.typed("másik").k(K::Tab).typed("másik").k(K::Enter);
    pick(&mut t, 0);
    assert!(t.screen().contains("Recovery key (recovery key)"), "{}", t.screen());
    t.k(K::Enter).typed("y");
    assert!(t.a.modals.is_empty(), "{}", t.screen());
    // The own key, which then opens the container.
    let mine = platform::config_dir().join("my.hck");
    let _ = fs::remove_file(&mine);
    pick(&mut t, 8);
    t.typed("enyém").k(K::Tab).typed("enyém").k(K::Enter).typed("Teszt Elek").k(K::Enter);
    assert!(t.screen().contains("Your public key: Teszt Elek.hcvpub"), "{}", t.screen());
    t.k(K::Enter);
    fs::rename(t.d.path().join("l/Teszt Elek.hcvpub"), t.d.path().join("r/te.hcvpub")).unwrap();
    pick(&mut t, 2);
    t.typed("te.hcvpub").k(K::Enter);
    assert!(t.screen().contains("Teszt Elek will be able"), "{}", t.screen());
    t.typed("y");
    for (pass, good) in [("titok", false), (&key[..], true), ("másik", true), ("enyém", true)] {
        t.a.exec(Cmd::Safe);
        for _ in 0..7 {
            t.k(K::Down);
        }
        t.k(K::Enter);
        t.a.tick();
        assert!(t.a.safes.is_empty() && t.on() == "kulcsos.hcv", "{}", t.screen());
        t.k(K::Enter).typed(pass).k(K::Enter);
        if !good {
            assert!(t.screen().contains("does not open it"), "{}", t.screen());
            t.typed("másik").k(K::Enter);
        }
        assert!(t.a.on_server(), "{pass}: {}", t.screen());
    }
    let _ = fs::remove_file(&mine);
    // Space, check, new keys.
    fs::write(t.d.path().join("r/nagy"), vec![7; 200_000]).unwrap();
    t.k(K::Tab).key(Key::ctrl(K::Char('r'))).goto("nagy").k(K::F(5)).k(K::Enter).k(K::Tab).goto("nagy");
    let file = t.d.path().join("l/kulcsos.hcv");
    t.k(K::F(8)).k(K::Enter);
    let before = fs::metadata(&file).unwrap().len();
    pick(&mut t, 4);
    assert!(fs::metadata(&file).unwrap().len() + 200_000 <= before, "{}", t.screen());
    pick(&mut t, 5);
    assert!(t.screen().contains("is whole"), "{}", t.screen());
    t.k(K::Enter);
    pick(&mut t, 6);
    t.typed("y").typed("új").k(K::Tab).typed("új").k(K::Enter);
    assert!(t.screen().contains("recovery key opens"), "{}", t.screen());
    t.k(K::Enter).k(K::F(7)).typed("még").k(K::Enter);
    assert_eq!(t.on(), "még", "{}", t.screen());
    t.a.quit();
    assert!(t.a.requests.contains(&Request::Quit) && safe::at_file(&file).is_none());
}

#[test]
fn containers_and_the_rest() {
    let (mut t, _) = in_safe("sok");
    let r = t.d.path().join("r");
    // More than what is deleted at once after a move.
    fs::create_dir_all(r.join("sok/al")).unwrap();
    for i in 0..600 {
        fs::write(r.join(format!("sok/al/{i}")), format!("{i}. fájl")).unwrap();
    }
    t.k(K::Tab).key(Key::ctrl(K::Char('r'))).goto("sok").k(K::F(6)).k(K::Enter);
    assert!(!t.has("r/sok") && t.a.modals.is_empty(), "{}", t.screen());
    let dir = t.a.panels[0].base();
    let list = vfs::read_dir(&vfs::join(&vfs::join(&dir, "sok"), "al")).unwrap();
    assert!(list.len() == 600 && list.iter().all(|e| e.1.len > 7), "{}", list.len());
    // Between an archive and the container only after a question.
    let mut z = zip::ZipWriter::new(fs::File::create(r.join("z.zip")).unwrap());
    z.start_file("kép.svg", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut z, br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#).unwrap();
    z.finish().unwrap();
    t.key(Key::ctrl(K::Char('r'))).goto("z.zip").k(K::Enter).goto("kép.svg").k(K::F(5)).k(K::Enter);
    assert!(t.screen().contains("not encrypted"), "{}", t.screen());
    t.k(K::Enter);
    assert_eq!(t.a.panels[0].all.len(), 2, "{}", t.screen());
    t.k(K::F(5)).k(K::Enter).typed("y");
    assert_eq!(t.a.panels[0].all.len(), 3, "{}", t.screen());
    // Pictures without a temporary file, and synchronizing out.
    t.k(K::Tab).goto("kép.svg").k(K::F(3));
    assert!(matches!(t.a.modals.last(), Some(Modal::Picture(p)) if p.temp.is_none()), "{}", t.screen());
    t.k(K::Esc);
    assert_eq!(t.on(), "kép.svg");
    t.k(K::Tab).key(Key::ctrl(K::PgUp)).k(K::Tab).key(Key::ctrl(K::F(8))).k(K::Enter);
    assert!(matches!(t.a.modals.last(), Some(Modal::Sync(_))), "{}", t.screen());
    t.k(K::Enter).k(K::Enter);
    assert!(t.has("r/sok/al/599") && t.has("r/kép.svg"), "{}", t.screen());
}

/// From outside: what it is, and how to open it.
#[test]
fn quick_view_of_a_container() {
    let (mut t, _) = in_safe("menu");
    let dir = t.d.path().join("l");
    t.a.chdir(&dir);
    t.a.tick();
    assert!(t.a.safes.is_empty());
    t.goto("menu.hcv").key(Key::ctrl(K::Char('q')));
    let look = |t: &mut T| {
        t.screen();
        t.settle();
        t.screen()
    };
    let s = look(&mut t);
    assert!(s.contains("Encrypted container") && s.contains("version 1") && s.contains("recovery key") && s.contains("Enter opens it"), "{s}");
    fs::write(dir.join("rossz.hcv"), b"HCVAULT1").unwrap();
    t.a.reload_all();
    let s = look(t.goto("rossz.hcv"));
    assert!(s.contains("cannot be opened"), "{s}");
    // In a command the key deletes a word.
    t.typed("dir").k(K::Home).key(Key::ctrl(K::Char('t')));
    assert!(t.a.modals.is_empty());
}

/// A container is chosen like a drive, for either panel.
#[test]
fn containers_among_the_drives() {
    let (mut t, _) = in_safe("menu");
    let shows = |t: &T, i: usize| t.a.panels[i].base().to_string_lossy().starts_with("hcv://menu");
    // Chooses by the line of the menu, as Enter does.
    let pick = |t: &mut T, panel: usize, what: &str| {
        t.a.drives(panel);
        let at = match t.a.modals.last() {
            Some(Modal::List(_, ListAct::Drive(_, p)) | Modal::Dialog(_, Act::Drive(_, p))) => p.iter().position(|p| p == Path::new(what)),
            _ => None,
        };
        let at = at.unwrap_or_else(|| panic!("{}", t.screen()));
        if let Some(Modal::List(l, _)) = t.a.modals.last_mut() {
            l.cur = at;
            t.k(K::Enter);
        } else {
            t.a.modals.clear();
            t.a.go_drive(panel, what.into());
        }
        t.settle();
        at
    };
    // The open one, by name, in the other panel.
    assert!(pick(&mut t, 1, "hcv://menu/") > 0);
    assert!(shows(&t, 0) && shows(&t, 1), "{}", t.screen());
    // Both panels leave it, so it closes, but the menu still knows it.
    let dir = t.d.path().join("r");
    for i in 0..2 {
        let look = t.a.look();
        t.a.panels[i].chdir(&dir, look).unwrap();
    }
    t.a.tick();
    assert!(t.a.safes.is_empty());
    pick(&mut t, 1, CONTAINERS);
    assert!(t.screen().contains("menu.hcv") && t.screen().contains("Another container..."), "{}", t.screen());
    t.k(K::Enter).typed("titok").k(K::Enter);
    assert!(!shows(&t, 0) && shows(&t, 1), "{}", t.screen());
    // By its path, from the last lines of the list.
    t.a.panels[1].chdir(&dir, t.a.look()).unwrap();
    t.a.tick();
    pick(&mut t, 0, CONTAINERS);
    t.k(K::End).k(K::Up).k(K::Enter).typed("../l/menu").k(K::Enter);
    assert!(t.screen().contains("assword"), "{}", t.screen());
    t.typed("titok").k(K::Enter);
    assert!(shows(&t, 0), "{}", t.screen());
    t.a.close_safes(true);
    t.a.panels[0].chdir(&dir, t.a.look()).unwrap();
    pick(&mut t, 0, CONTAINERS);
    t.k(K::End).k(K::Up).k(K::Enter).typed("nothing").k(K::Enter);
    // The message is broken where the path ends, so only its title is sure.
    assert!(t.screen().contains(" Error ") && !t.a.on_server(), "{}", t.screen());
}

fn sample(kind: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/samples/a").with_extension(kind)).unwrap()
}

#[test]
fn documents_as_pages() {
    let mut t = start();
    for k in ["pdf", "docx", "xls"] {
        fs::write(t.d.path().join("l/level").with_extension(k), sample(k)).unwrap();
    }
    t.a.reload_all();
    t.goto("level.xls").k(K::F(3));
    let s = t.screen();
    assert!(s.contains("Számlák  Page 1/3") && s.contains("7Prev   8Next"), "{s}");
    assert_eq!(t.a.draw(80, 25).pics.len(), 1);
    assert!(t.k(K::F(8)).screen().contains("Page 2/3"));
    assert!(t.k(K::End).screen().contains("Page 3/3"));
    // Going down past the end of a page turns it.
    t.k(K::Home).screen();
    for _ in 0..9 {
        t.k(K::PgDn).screen();
    }
    assert!(t.screen().contains("Page 3/3"));
    t.k(K::F(6)).typed("2").k(K::Enter);
    assert!(t.screen().contains("Page 2/3"));
    // The text, and back.
    let s = t.k(K::F(4)).screen();
    assert!(s.contains("Főkönyvi kivonat"), "{s}");
    let s = t.k(K::Esc).screen();
    assert!(s.contains("Page 2/3"), "{s}");
    t.k(K::Esc);
    for n in ["level.pdf", "level.docx"] {
        assert!(t.goto(n).k(K::F(3)).screen().contains("Page 1/1"));
        t.k(K::Esc);
    }
    // The quick view shows the page; a damaged file only gives a message.
    fs::write(t.d.path().join("l/rossz.pdf"), "abc").unwrap();
    t.a.reload_all();
    t.goto("level.pdf").key(Key::ctrl(K::Char('q')));
    let look = |t: &mut T| {
        t.screen();
        t.settle();
        t.a.draw(80, 25)
    };
    assert_eq!(look(&mut t).pics.len(), 1);
    t.goto("rossz.pdf");
    assert!(look(&mut t).dump().contains("This is not a PDF"));
}

/// Nothing of a document in a container gets on the disk.
#[test]
fn documents_in_a_container() {
    let (mut t, _) = in_safe("iratok");
    fs::write(t.d.path().join("r/a.docx"), sample("docx")).unwrap();
    t.k(K::Tab).key(Key::ctrl(K::Char('r'))).goto("a.docx").k(K::F(5)).k(K::Enter).k(K::Tab);
    let s = t.goto("a.docx").k(K::F(3)).screen();
    assert!(s.contains("Page 1/1"), "{s}");
    let s = t.k(K::F(4)).screen();
    assert!(s.contains("Árvíztűrő tükörfúrógép"), "{s}");
    assert!(t.a.modals.iter().all(|m| !matches!(m, Modal::View(v) if v.temp.is_some())));
}

#[test]
fn dirinfo_from_the_info_panel() {
    let mut t = start();
    t.key(Key::ctrl(K::Char('l')));
    let s = t.screen();
    assert!(s.contains("No 'dirinfo' file") && s.contains("Create dirinfo") && s.contains("Tab, F4"), "{s}");
    t.k(K::Tab).k(K::F(4)).typed("Ez a munka").k(K::F(2)).k(K::Esc);
    assert!(t.a.modals.is_empty());
    assert_eq!(fs::read_to_string(t.d.path().join("l/dirinfo")).unwrap().trim(), "Ez a munka");
    let s = t.screen();
    assert!(s.contains("Ez a munka") && s.contains("Edit dirinfo"), "{s}");
    // With the mouse, too, and an old file in the letters of Windows.
    fs::write(t.d.path().join("l/dirinfo"), b"\xE1rv\xEDz").unwrap();
    assert!(t.screen().contains("árvíz"));
    let r = t.a.info_button;
    t.a.event(Event::Mouse(Mouse::Left, r.x, r.y));
    assert!(matches!(t.a.modals.last(), Some(Modal::Edit(_))));
    t.k(K::Esc).k(K::Tab);
    assert_eq!(t.a.active, 0);
}
