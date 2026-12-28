//! Settings, the user menu (hc.mnu) and the extension file (hc.ext).
use crate::cell::{Palette, VGA};
use crate::panel::{Mode, Sort};
use crate::platform;
use crate::theme;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Config {
    pub hidden: bool,
    pub align_ext: bool,
    pub key_bar: bool,
    pub clock: bool,
    pub ins_down: bool,
    pub auto_save: bool,
    /// F8 offers the trash first.
    pub trash: bool,
    /// Command used instead of the built-in editor, e.g. `code`.
    pub editor: String,
    pub viewer: String,
    pub mode: [Mode; 2],
    pub sort: [Sort; 2],
    pub dir: [Option<PathBuf>; 2],
    /// Servers used lately, the last one first.
    pub hosts: Vec<String>,
    pub active: usize,
    /// Of the music, from 0 to 100.
    pub volume: u32,
    pub theme: String,
    /// The user's own colours, kept while another theme is in use.
    pub colors: Palette,
}

const MODES: [(&str, Mode); 5] = [
    ("brief", Mode::Brief),
    ("full", Mode::Full),
    ("info", Mode::Info),
    ("tree", Mode::Tree),
    ("quick", Mode::Quick),
];
const SORTS: [(&str, Sort); 5] =
    [("name", Sort::Name), ("ext", Sort::Ext), ("time", Sort::Time), ("size", Sort::Size), ("none", Sort::None)];

fn name_of<T: PartialEq>(t: &[(&'static str, T)], v: T) -> &'static str {
    t.iter().find(|x| x.1 == v).map_or("", |x| x.0)
}

impl Config {
    pub fn load() -> Config {
        Config::parse(&std::fs::read_to_string(platform::config_dir().join("hc.ini")).unwrap_or_default())
    }
    fn parse(s: &str) -> Config {
        let m: BTreeMap<&str, &str> =
            s.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
        let flag = |k: &str, d: bool| m.get(k).map_or(d, |v| *v == "1");
        let text = |k: &str| m.get(k).map(|s| s.to_string()).unwrap_or_default();
        let mode = |k: &str| MODES.iter().find(|x| Some(&x.0) == m.get(k)).map_or(Mode::Brief, |x| x.1);
        let sort = |k: &str| SORTS.iter().find(|x| Some(&x.0) == m.get(k)).map_or(Sort::Name, |x| x.1);
        let dir = |k: &str| m.get(k).filter(|s| !s.is_empty()).map(PathBuf::from);
        Config {
            hidden: flag("show_hidden", true),
            align_ext: flag("align_extensions", true),
            key_bar: flag("key_bar", true),
            clock: flag("clock", true),
            ins_down: flag("ins_moves_down", true),
            auto_save: flag("auto_save", true),
            trash: flag("delete_to_trash", true),
            editor: text("editor"),
            viewer: text("viewer"),
            mode: [mode("left_mode"), mode("right_mode")],
            sort: [sort("left_sort"), sort("right_sort")],
            dir: [dir("left_dir"), dir("right_dir")],
            hosts: text("servers").split_whitespace().map(String::from).collect(),
            active: (m.get("active") == Some(&"right")) as usize,
            volume: text("volume").parse().unwrap_or(80).min(100),
            theme: text("theme"),
            colors: theme::parse(&text("colors")).unwrap_or(VGA),
        }
    }
    fn format(&self) -> String {
        let b = |v: bool| if v { "1" } else { "0" };
        let d = |i: usize| self.dir[i].as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        format!(
            "show_hidden={}\nalign_extensions={}\nkey_bar={}\nclock={}\nins_moves_down={}\nauto_save={}\ndelete_to_trash={}\n\
             editor={}\nviewer={}\nleft_mode={}\nright_mode={}\nleft_sort={}\nright_sort={}\n\
             left_dir={}\nright_dir={}\nservers={}\nactive={}\nvolume={}\ntheme={}\ncolors={}\n",
            b(self.hidden),
            b(self.align_ext),
            b(self.key_bar),
            b(self.clock),
            b(self.ins_down),
            b(self.auto_save),
            b(self.trash),
            self.editor,
            self.viewer,
            name_of(&MODES, self.mode[0]),
            name_of(&MODES, self.mode[1]),
            name_of(&SORTS, self.sort[0]),
            name_of(&SORTS, self.sort[1]),
            d(0),
            d(1),
            self.hosts.join(" "),
            if self.active == 1 { "right" } else { "left" },
            self.volume,
            self.theme,
            theme::format(&self.colors),
        )
    }
    pub fn save(&self) -> std::io::Result<()> {
        let d = platform::config_dir();
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("hc.ini"), self.format())
    }
}

pub struct UserItem {
    pub hot: String,
    pub title: String,
    pub commands: Vec<String>,
}

pub const MENU: [&str; 2] = ["hc.mnu", "nc.mnu"];
pub const EXT: [&str; 2] = ["hc.ext", "nc.ext"];

/// The text of a menu or extension file. The file of the original is read if there is none of our own.
pub fn read(dir: &Path, names: [&str; 2]) -> Option<String> {
    names.iter().find_map(|n| std::fs::read(dir.join(n)).ok()).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Menu format of the original: `F2: Title` or `X: Title` at the line start, indented commands below.
pub fn parse_menu(s: &str) -> Vec<UserItem> {
    let mut v: Vec<UserItem> = vec![];
    for l in s.lines() {
        if l.trim().is_empty() || l.starts_with(['\'', '#']) {
            continue;
        }
        if l.starts_with([' ', '\t']) {
            if let Some(i) = v.last_mut() {
                i.commands.push(l.trim().to_string());
            }
        } else if let Some((h, t)) = l.split_once(':') {
            v.push(UserItem { hot: h.trim().to_uppercase(), title: t.trim().into(), commands: vec![] });
        }
    }
    v
}

/// Command for a file from the extension file (`txt,log: less !.!`).
pub fn parse_ext(s: &str, name: &str) -> Option<String> {
    s.lines().filter(|l| !l.starts_with(['\'', '#'])).find_map(|l| {
        let (exts, cmd) = l.split_once(':')?;
        let hit = exts.split(',').map(str::trim).filter(|e| !e.is_empty()).any(|e| {
            let mask = if e.contains(['*', '?', '.']) { e.to_string() } else { format!("*.{e}") };
            crate::panel::wild(&mask, name)
        });
        (hit && !cmd.trim().is_empty()).then(|| cmd.trim().to_string())
    })
}

/// Expands the macros of the original menu file: `!.!` file name, `!` name without extension,
/// `!:` drive, `!\` directory, `!@` list file of the selected files, `!!` a plain `!`.
pub fn macros(cmd: &str, name: &str, dir: &Path, list: &mut dyn FnMut() -> std::io::Result<PathBuf>) -> std::io::Result<String> {
    let at = name.rfind(std::path::is_separator).map_or(0, |i| i + 1);
    let base = match name.rfind('.') {
        Some(i) if i > at => &name[..i],
        _ => name,
    };
    let d = dir.to_string_lossy();
    let drive = if cfg!(windows) && d.as_bytes().get(1) == Some(&b':') { &d[..2] } else { "" };
    let mut out = String::new();
    let mut rest = cmd;
    while let Some(i) = rest.find('!') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix(".!") {
            out.push_str(&platform::quote(name));
            rest = r;
        } else if let Some(r) = rest.strip_prefix('!') {
            out.push('!');
            rest = r;
        } else if let Some(r) = rest.strip_prefix(':') {
            out.push_str(drive);
            rest = r;
        } else if let Some(r) = rest.strip_prefix('\\') {
            let sep = std::path::MAIN_SEPARATOR;
            let mut p = d[drive.len()..].to_string();
            if !p.ends_with(sep) {
                p.push(sep);
            }
            out.push_str(&platform::quote(&p));
            rest = r;
        } else if let Some(r) = rest.strip_prefix('@') {
            out.push_str(&platform::quote(&list()?.to_string_lossy()));
            rest = r;
        } else {
            out.push_str(&platform::quote(base));
        }
    }
    out.push_str(rest);
    Ok(out)
}

pub const MENU_TEMPLATE: &str = "\
' Hortobágy Commander user menu. A menu line starts at the first column: hot key, colon, title.
' The indented lines under it are the commands.
'   !.!  file under the cursor      !   its name without extension
'   !:   drive      !\\  directory   !@  file with the list of selected files
'   !!   an exclamation mark
' A file named hc.mnu in the current directory is used instead of this one.

";
#[cfg(windows)]
pub const MENU_EXAMPLE: &str = "\
F1: Directory listing
    dir /o
F2: Disk check (read only)
    chkdsk !:
F3: Compress file to ZIP
    tar -a -c -f !.zip !.!
G:  Git status
    git status
";
#[cfg(not(windows))]
pub const MENU_EXAMPLE: &str = "\
F1: Directory listing
    ls -la
F2: Size of directories
    du -sh -- *
F3: Compress file to tar.gz
    tar -czf !.tar.gz !.!
G:  Git status
    git status
";
pub const EXT_TEMPLATE: &str = "\
' Hortobágy Commander extension file: which command starts for a file when you press Enter.
' Without a match, programs run and other files open with the system's own application.
'   ext,ext2: command        (the macros of the user menu work here too)
'
' log,out: less !.!
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_menu_files_still_work() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(read(d.path(), MENU), None);
        std::fs::write(d.path().join("nc.mnu"), "old").unwrap();
        assert_eq!(read(d.path(), MENU).unwrap(), "old");
        std::fs::write(d.path().join("hc.mnu"), "new").unwrap();
        assert_eq!(read(d.path(), MENU).unwrap(), "new");
    }

    #[test]
    fn config_round_trip() {
        let mut c = Config::parse("");
        assert!(c.hidden && c.mode[0] == Mode::Brief);
        c.hidden = false;
        c.mode[1] = Mode::Full;
        c.sort[0] = Sort::Time;
        c.dir[1] = Some("/a = b".into());
        c.active = 1;
        c.hosts = vec!["a@b:22".into(), "c".into()];
        assert_eq!(Config::parse(&c.format()).format(), c.format());
        assert_eq!(Config::parse(&c.format()).hosts, c.hosts);
        assert_eq!(Config::parse(&c.format()).dir[1], Some("/a = b".into()));
    }

    #[test]
    fn menu_and_macros() {
        let m = parse_menu(&format!("{MENU_TEMPLATE}{MENU_EXAMPLE}"));
        assert_eq!((m.len(), &m[3].hot[..], &m[3].commands[..]), (4, "G", &["git status".to_string()][..]));
        let mut l = || Ok("/tmp/l".into());
        let x = macros("a !.! !.bak !!ok !@", "x y.txt", Path::new("/d"), &mut l).unwrap();
        assert_eq!(x, if cfg!(windows) { "a \"x y.txt\" \"x y\".bak !ok /tmp/l" } else { "a 'x y.txt' 'x y'.bak !ok /tmp/l" });
        assert_eq!(parse_ext("' c\ntxt,md: less !.!", "A.MD"), Some("less !.!".into()));
        assert_eq!(parse_ext("txt: x", "a.rs"), None);
    }
}
