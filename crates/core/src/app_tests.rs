use super::*;
use std::fs;

struct T {
    a: App,
    d: tempfile::TempDir,
}

/// A commander with `l` on the left and `r` on the right.
fn start() -> T {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("NC2_CONFIG", std::env::temp_dir().join("nc2-test-config-none"));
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
    t.k(K::F(8)).k(K::Enter);
    assert!(t.screen().contains("NOT empty"));
    t.k(K::Esc);
    assert!(t.has("l/új könyvtár/f"));
    t.k(K::F(8)).k(K::Enter).k(K::Enter);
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
