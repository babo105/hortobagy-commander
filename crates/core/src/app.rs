//! The commander itself: ties panels, command line, dialogs and jobs together.
use crate::brake::Brake;
use crate::cell::*;
use crate::config::{self, Config};
use crate::console::Console;
use crate::dialog::*;
use crate::edit::LineEdit;
use crate::editor::{EdOut, Editor};
use crate::find::{Find, Hit, Query};
use crate::diff::Diff;
use crate::hexedit::HexEdit;
use crate::jobs::{self, Jobs, JobsOut, Work};
use crate::key::*;
use crate::ops::{self, Answer, Ask, Change, Dest, Fail, Job, Kind, Listing, SafeTask};
use crate::panel::{self, *};
use crate::music::{self, Music, MusicOut};
use crate::peek::{self, Peek};
use crate::document::{self, Document};
use crate::picture::{self, Picture};
use crate::platform::{self, TempDir};
use crate::rename::Rename;
use crate::secret;
use crate::window::{Window, Wish};
use crate::{plugin, remote, safe, ssh, vfs};
use crate::syncview::{SyncOut, SyncView};
use crate::theme::{self, Colors};
use crate::tree::Tree;
use crate::viewer::Viewer;
use crate::{NAME, VERSION};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the core asks from the terminal or window around it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Request {
    Quit,
    /// Alt-F9: switch between 25 and more lines.
    Lines,
    /// Alt-Enter
    FullScreen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Help,
    UserMenu,
    View,
    /// F3 and F4 with the built-in viewer and editor, whatever is set in the configuration.
    ViewIn,
    Edit,
    EditIn,
    Hex,
    /// Compares the contents of two files.
    Diff,
    EditNew,
    Pack,
    Unpack,
    Copy,
    CopyHere,
    Move,
    MoveHere,
    Mkdir,
    Delete,
    /// Shift-F8: past the trash.
    Wipe,
    Attrs,
    Split,
    Join,
    Sums,
    Verify,
    /// Opens a directory of an SFTP server.
    Connect,
    /// Everything about encrypted containers.
    Safe,
    /// Makes the two directories the same.
    Sync,
    Plugins,
    Music,
    Jobs,
    /// Many files by a pattern.
    Rename,
    PullDown,
    Quit,
    Drive(usize),
    OnOff(usize),
    PanelMode(usize, Mode),
    SortBy(usize, Sort),
    Reread(usize),
    Filter(usize),
    BothOnOff,
    OtherOnOff,
    Swap,
    Find,
    History,
    Lines,
    Tree,
    Compare,
    Select(bool),
    Invert,
    MenuEdit,
    ExtEdit,
    Hidden,
    AlignExt,
    KeyBar,
    Clock,
    InsDown,
    AutoSave,
    Trash,
    SaveSetup,
    Colors,
}

/// The file with a text about its directory, as in the original.
const DIRINFO: &str = "dirinfo";

/// What an open dialog was asking about.
enum Act {
    None,
    /// The window under the dialog gets the answer.
    Window,
    Quit,
    Transfer(Kind, Source),
    Delete(PathBuf, Vec<OsString>),
    /// Directory, names, the attributes and the time shown at first.
    Attrs(PathBuf, Vec<OsString>, u32, String),
    Split(PathBuf),
    Join(PathBuf),
    Sums(PathBuf, Vec<OsString>),
    Pack(PathBuf, Vec<OsString>),
    Unpack(PathBuf, Vec<OsString>),
    /// Names in an archive to delete.
    Remove(PathBuf, Vec<String>),
    Mkdir,
    EditNew,
    Select(bool),
    Filter(usize),
    Find,
    Page,
    ViewSearch,
    EditSearch,
    EditLeave,
    EditOverwrite,
    /// Answers in the order of the buttons.
    Job(&'static [Answer]),
    /// A server asks a job something.
    Prompt(ops::Reply, usize),
    Connect(usize),
    /// Opens the container whose path was typed.
    Container(usize),
    Compare([PathBuf; 2]),
    SyncStart,
    /// A job needs the password of an archive.
    Password(PathBuf),
    /// A panel needs it to show the archive, perhaps again.
    Unlock(usize, PathBuf, bool),
    Drive(usize, Vec<PathBuf>),
}

/// Files to copy or move.
struct Source {
    /// Directory shown in the panel, also when it is inside an archive.
    dir: PathBuf,
    names: Vec<OsString>,
    /// The archive and the names in it, in the order of `names`.
    packed: Option<(PathBuf, Vec<String>)>,
}

#[derive(Clone, Copy)]
enum Safe {
    Open,
    New,
    MyKey,
    Keys,
    Password,
    Person,
    Recovery,
    Compact,
    Verify,
    Rekey,
    Close,
}

enum ListAct {
    Drive(usize, Vec<PathBuf>),
    /// Files of containers; two more lines are for another and for a new one.
    Containers(usize, Vec<PathBuf>),
    /// Known servers; the last line is for another one.
    Servers(usize),
    /// What can be done with containers; the name is that of the open one.
    Safe(String, Vec<Safe>),
    /// Keys of a container, one of them to be removed.
    SafeKeys(String, Vec<usize>),
    History,
    UserMenu(Vec<config::UserItem>),
    Help,
}

struct Search {
    find: Option<Find>,
    root: PathBuf,
    query: Query,
    hits: Vec<Hit>,
    /// Files that could not be read.
    unread: u64,
    list: ListBox,
}

/// An archive whose list of files is being read in the background.
struct Reading {
    panel: usize,
    path: PathBuf,
    stamp: Option<Stamp>,
    cancel: Arc<Brake>,
    result: Receiver<Result<Listing, Fail>>,
    since: Instant,
    /// The archive is open already and has changed.
    again: bool,
}

/// Where a file in a temporary directory comes from.
enum Home {
    /// Archive and name in it.
    Archive(PathBuf, String),
    /// A file on a server, and what it was like.
    Server(PathBuf, Option<ops::Info>),
}

/// Directories of servers on their way to the panels.
struct Visit {
    found: ops::Arrivals,
    /// The panels are there already.
    again: bool,
}

/// A file of an archive or a server on its way to the viewer or the editor.
struct Viewing {
    dir: TempDir,
    name: OsString,
    /// The path shown in the title.
    shown: PathBuf,
    /// Set if the file will be edited.
    edit: Option<Home>,
    /// No plugin is asked.
    raw: bool,
}

/// A file of an archive or a server that is being edited in a temporary directory.
struct Editing {
    dir: TempDir,
    file: PathBuf,
    stamp: Option<Stamp>,
    home: Home,
}

const NOT_INSIDE: &str = "This does not work inside an archive.";
const FIRST_HERE: &str = "Make it on this computer first, then copy it to the server or container (F5).";
/// Line of the containers among the drives.
const CONTAINERS: &str = "hcv:/";
const NOT_THERE: &str = "This does not work on a server or in an encrypted container. Copy the files out first (F5).";
/// Open containers are closed after this time without a key.
const IDLE: Duration = Duration::from_secs(15 * 60);

enum Modal {
    Dialog(Dialog, Act),
    List(ListBox, ListAct),
    Menu(Menu<Cmd>),
    Tree(Tree),
    Find(Search),
    View(Box<Viewer>),
    Picture(Box<Picture>),
    /// The window of `App::music`.
    Music,
    Edit(Box<Editor>),
    Job(Work),
    /// The window of `App::jobs`.
    Jobs,
    Reading(Reading),
    Sync(Box<SyncView>),
    Window(Box<dyn Window>),
}

pub struct App {
    pub panels: [Panel; 2],
    pub active: usize,
    pub cfg: Config,
    pub requests: Vec<Request>,
    line: LineEdit,
    history: Vec<String>,
    hist_pos: usize,
    console: Console,
    /// Ctrl-O: both panels are away and the output is visible.
    hidden_both: bool,
    run_since: Option<Instant>,
    modals: Vec<Modal>,
    viewing: Option<Viewing>,
    /// The next file is shown without a plugin (Alt-F3).
    raw: bool,
    visiting: Option<Visit>,
    /// The comparison of two directories, when it is ready.
    comparing: Option<(ops::Rows, [PathBuf; 2])>,
    editing: Option<Editing>,
    /// The edited file is being written back to its place.
    saving: Option<Editing>,
    /// The cursor goes here after the next reading of the active panel.
    land: Option<OsString>,
    quick: Option<String>,
    trees: [Option<Tree>; 2],
    peek: Option<Peek>,
    /// The place of the button in the info panel.
    info_button: Rect,
    music: Option<Music>,
    jobs: Jobs,
    /// Results of background jobs, shown when no window is open.
    reports: Vec<Vec<String>>,
    /// A background job has ended: the panels are read again when no window is open.
    stale: bool,
    /// The last search; its settings are offered again.
    query: Query,
    /// The next viewer starts at this text.
    needle: Option<String>,
    /// The cursor goes to this name in the next archive.
    deep: Option<String>,
    /// Directory and names of the last renaming.
    renamed: Option<(PathBuf, ops::Renamed)>,
    /// Pixels of a character in the window version; a terminal keeps the usual size.
    pub cell: (i32, i32),
    drive_dirs: HashMap<PathBuf, PathBuf>,
    esc: bool,
    mods: (bool, bool, bool),
    size: (i32, i32),
    last_click: Option<(Instant, i32, i32)>,
    drag_select: Option<usize>,
    clip: String,
    /// Archives with a password in memory.
    unlocked: Vec<PathBuf>,
    /// Containers opened since the start, for the menu of the drives. Never written to the disk, where they would
    /// tell that the containers exist.
    safe_files: Vec<PathBuf>,
    /// Names of the open encrypted containers.
    safes: Vec<String>,
    last_event: Instant,
    last_minute: String,
}

const TIME: &str = "%Y-%m-%d %H:%M:%S";
const HELP: &str = include_str!("help.txt");

fn quoted(names: &[OsString]) -> String {
    match names {
        [n] => format!("\"{}\"", cut(&n.to_string_lossy(), 44)),
        n => format!("{} files", n.len()),
    }
}

impl App {
    pub fn new(start: Option<PathBuf>) -> App {
        let cfg = Config::load();
        let cwd = std::env::current_dir().unwrap_or_else(|_| platform::home());
        let mut dirs = cfg.dir.clone().map(|d| d.filter(|d| d.is_dir()).unwrap_or_else(|| cwd.clone()));
        if let Some(s) = start {
            dirs[cfg.active] = platform::normalize(&cwd.join(s));
        }
        let [l, r] = dirs;
        let mut a = App {
            panels: [Panel::new(l, cfg.mode[0], cfg.sort[0]), Panel::new(r, cfg.mode[1], cfg.sort[1])],
            active: cfg.active,
            cfg,
            requests: vec![],
            line: LineEdit::default(),
            history: vec![],
            hist_pos: 0,
            console: Console::default(),
            hidden_both: false,
            run_since: None,
            modals: vec![],
            viewing: None,
            raw: false,
            visiting: None,
            comparing: None,
            editing: None,
            saving: None,
            land: None,
            quick: None,
            trees: [None, None],
            peek: None,
            info_button: Rect::default(),
            music: None,
            jobs: Jobs::default(),
            reports: vec![],
            stale: false,
            query: Query::default(),
            needle: None,
            deep: None,
            renamed: None,
            cell: (8, 16),
            drive_dirs: HashMap::new(),
            esc: false,
            mods: (false, false, false),
            size: (80, 25),
            last_click: None,
            drag_select: None,
            clip: String::new(),
            unlocked: vec![],
            safes: vec![],
            safe_files: vec![],
            last_event: Instant::now(),
            last_minute: String::new(),
        };
        if !a.panels[a.active].is_list() {
            a.active = 1 - a.active;
        }
        a.reload_all();
        a
    }

    fn look(&self) -> Look {
        Look { hidden: self.cfg.hidden, align_ext: self.cfg.align_ext }
    }
    fn reload_all(&mut self) {
        self.reload_panels();
        self.peek = None;
        self.trees = [None, None];
    }
    fn reload_panels(&mut self) {
        self.reload_local();
        self.visit_again(&[0, 1]);
        if let Some(n) = self.land.take() {
            self.cur().goto(&n);
            // An archive or a server may still be on its way.
            if self.visiting.is_some() || self.modals.iter().any(|m| matches!(m, Modal::Reading(_))) {
                self.land = Some(n);
            }
        }
    }
    fn reload_local(&mut self) {
        for i in 0..2 {
            if self.panels[i].remote.is_none() {
                self.reload_panel(i);
            }
        }
    }
    fn reload_panel(&mut self, i: usize) {
        if self.panels[i].remote.is_some() {
            return self.visit_again(&[i]);
        }
        match &self.panels[i].arc {
            Some(a) if a.changed() && a.path.is_file() => {
                let path = a.path.clone();
                self.read_archive(i, path, true);
            }
            _ => {
                let look = self.look();
                self.panels[i].reload(look);
            }
        }
    }
    fn cur(&mut self) -> &mut Panel {
        &mut self.panels[self.active]
    }
    /// The local directory: commands run here even if the panel shows a server.
    fn cwd(&self) -> PathBuf {
        self.panels[self.active].dir.clone()
    }
    /// The directory of the files in the panel, perhaps on a server.
    fn base(&self) -> PathBuf {
        self.panels[self.active].base()
    }
    fn on_server(&self) -> bool {
        self.panels[self.active].remote.is_some()
    }

    // ---------------------------------------------------------------- servers

    /// Reads directories of servers in the background, then shows them.
    fn visit(&mut self, goals: Vec<(usize, PathBuf)>, again: bool) {
        let found = ops::Arrivals::default();
        self.visiting = Some(Visit { found: found.clone(), again });
        self.push_job(Job::visit(goals, again, found));
    }

    /// Work on a container that ends with showing it.
    fn enter_safe(&mut self, i: usize, t: SafeTask) {
        let found = ops::Arrivals::default();
        self.visiting = Some(Visit { found: found.clone(), again: false });
        self.push_job(Job::safe(t, i, found));
    }

    /// Containers for a panel: those opened before, those in the panels, another one, a new one.
    fn containers(&mut self, i: usize) {
        let mut files: Vec<PathBuf> = self.safe_files.iter().filter(|f| hc_vault::is_vault(f)).cloned().collect();
        for p in self.panels.iter().filter(|p| p.arc.is_none() && p.remote.is_none()) {
            for e in p.all.iter().filter(|e| !e.dir && e.split().1.eq_ignore_ascii_case("hcv")) {
                let f = p.dir.join(&e.os);
                let real = f.canonicalize().unwrap_or_else(|_| f.clone());
                if !files.contains(&real) && hc_vault::is_vault(&f) {
                    files.push(real);
                }
            }
        }
        let mut lines: Vec<String> = files.iter().map(|f| cut_left(&platform::shown(f).to_string_lossy(), 60)).collect();
        lines.extend(["Another container...".into(), "New container...".into()]);
        self.modals.push(Modal::List(ListBox::new("Encrypted containers", lines), ListAct::Containers(i, files)));
    }

    fn ask_container(&mut self, i: usize) {
        let items = vec![Item::Text("File of the container".into()), Item::Input(LineEdit::default())];
        self.ask("Open a container", items, &["Open", "Cancel"], Act::Container(i));
    }

    fn open_container(&mut self, i: usize, text: &str) {
        let text = text.trim().trim_matches('"');
        if text.is_empty() {
            return;
        }
        let mut p = self.panels[i].dir.join(text);
        if !p.exists() && p.extension().is_none() {
            p.set_extension("hcv");
        }
        if !hc_vault::is_vault(&p) {
            return self.error(format!("{} is not an encrypted container", p.display()));
        }
        self.enter_safe(i, SafeTask::Open(p));
    }

    fn new_container(&mut self, i: usize) {
        if self.panels[i].arc.is_some() || self.panels[i].remote.is_some() {
            return self.error(FIRST_HERE);
        }
        self.enter_safe(i, SafeTask::Create(self.panels[i].dir.clone()));
    }

    /// Name of the container in a panel.
    fn safe_of(&self, i: usize) -> Option<String> {
        let dir = &self.panels[i].remote.as_ref()?.dir;
        safe::is(dir).then(|| remote::split(dir)).flatten().map(|s| s.0)
    }

    fn safe_menu(&mut self) {
        let mut v = vec![];
        let name = self.safe_of(self.active).unwrap_or_default();
        if let Some((_, waste)) = safe::space(&name) {
            v.extend([
                ("Keys, remove a key...".to_string(), Safe::Keys),
                ("Add a password...".into(), Safe::Password),
                ("Add a person by their public key...".into(), Safe::Person),
                ("Add a new recovery key".into(), Safe::Recovery),
                (format!("Free the space of deleted files ({} bytes)", commas(waste)), Safe::Compact),
                ("Check every file".into(), Safe::Verify),
                ("Encrypt everything again with new keys...".into(), Safe::Rekey),
                ("Close the container".into(), Safe::Close),
            ]);
        } else {
            v.extend([("Open a container...".to_string(), Safe::Open), ("New container...".into(), Safe::New)]);
        }
        v.push(("My own public key...".into(), Safe::MyKey));
        let (lines, acts) = v.into_iter().unzip();
        let title = if name.is_empty() { "Encrypted container".into() } else { cut(&name, 40) };
        self.modals.push(Modal::List(ListBox::new(&title, lines), ListAct::Safe(name, acts)));
    }

    fn safe_do(&mut self, n: String, what: Safe) {
        let t = match what {
            Safe::Open => return self.containers(self.active),
            Safe::New => return self.new_container(self.active),
            Safe::Close => return self.leave_safe(self.active),
            Safe::Keys => {
                let slots = safe::get(&n).map(|v| v.slots()).unwrap_or_default();
                let lines = slots.iter().map(|s| format!("{} ({})", cut(&s.label, 40), s.kind)).collect();
                let act = ListAct::SafeKeys(n, slots.iter().map(|s| s.number).collect());
                return self.modals.push(Modal::List(ListBox::new("Enter removes a key", lines), act));
            }
            Safe::MyKey => SafeTask::MyKey(self.cwd()),
            Safe::Password => SafeTask::AddPassword(n),
            Safe::Person => SafeTask::AddPerson(n, self.other_dir()),
            Safe::Recovery => SafeTask::AddRecovery(n),
            Safe::Compact => SafeTask::Compact(n),
            Safe::Verify => SafeTask::Verify(n),
            Safe::Rekey => SafeTask::Rekey(n),
        };
        self.push_job(Job::safe(t, self.active, ops::Arrivals::default()));
    }

    /// The panel goes back to the directory with the file of the container.
    fn leave_safe(&mut self, i: usize) {
        let file = self.safe_of(i).and_then(|n| safe::get(&n)).map(|v| v.path.clone());
        let look = self.look();
        let p = &mut self.panels[i];
        let to = file.as_deref().and_then(|f| f.parent()).map_or_else(|| p.dir.clone(), platform::shown);
        let old = p.dir.clone();
        if p.chdir(&to, look).or_else(|_| p.chdir(&old, look)).is_ok() {
            if let Some(n) = file.as_deref().and_then(|f| f.file_name()) {
                p.goto(&n.to_os_string());
            }
        }
        self.peek = None;
    }

    /// Closes the containers that no panel and no music needs; `all`: every one. False: something
    /// could not be written, and the user sees why.
    fn close_safes(&mut self, all: bool) -> bool {
        let song = self.music.as_ref().filter(|m| safe::is(&m.path)).and_then(|m| remote::split(&m.path)).map(|s| s.0);
        let used = [self.safe_of(0), self.safe_of(1), song];
        let (stay, go): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.safes).into_iter().partition(|n| !all && used.iter().flatten().any(|u| u == n));
        self.safes = stay;
        let mut good = true;
        for n in go {
            if let Err(e) = safe::close(&n) {
                self.error(format!("The last changes in {n} could not be saved: {e}"));
                good = false;
            }
        }
        good
    }

    /// Nobody is at the computer: the containers close, unless something is still to be saved.
    fn lock_safes(&mut self) {
        let busy = self.modals.iter().any(|m| match m {
            Modal::Edit(e) => e.dirty(),
            Modal::Window(w) => w.unsaved(),
            Modal::Job(_) | Modal::Reading(_) => true,
            _ => false,
        });
        if busy || self.editing.is_some() || !self.jobs.list.is_empty() || self.music.as_ref().is_some_and(|m| m.moving()) {
            return;
        }
        self.modals.clear();
        self.music = None;
        for i in 0..2 {
            if self.safe_of(i).is_some() {
                self.leave_safe(i);
            }
        }
        if self.close_safes(true) {
            self.message("Encrypted container", "The container was closed, because the program was not used for 15 minutes.");
        }
    }

    fn visit_again(&mut self, panels: &[usize]) {
        let dir = |i: &usize| self.panels[*i].remote.as_ref().map(|r| (*i, r.dir.clone()));
        let goals: Vec<_> = panels.iter().filter_map(dir).collect();
        if !goals.is_empty() {
            self.visit(goals, true);
        }
    }

    fn arrive(&mut self, v: Visit) {
        let look = self.look();
        for a in std::mem::take(&mut *v.found.lock().unwrap()) {
            if let Some((name, _)) = remote::split(&a.dir).filter(|s| safe::is(&a.dir) && !self.safes.contains(&s.0)) {
                if let Some(f) = safe::get(&name).map(|v| v.path.clone()) {
                    self.safe_files.retain(|x| *x != f);
                    self.safe_files.insert(0, f);
                }
                self.safes.push(name);
            }
            let p = &mut self.panels[a.panel];
            if v.again {
                p.renew_remote(a.dir, a.list, look);
                continue;
            }
            if let Some((host, _)) = remote::split(&a.dir).filter(|_| !safe::is(&a.dir)) {
                self.cfg.hosts.retain(|h| *h != host);
                self.cfg.hosts.insert(0, host);
                self.cfg.hosts.truncate(10);
            }
            p.open_remote(a.dir, a.list, look);
            p.visible = true;
        }
        if let Some(n) = self.land.take() {
            self.cur().goto(&n);
        }
        self.peek = None;
    }

    /// Lets the user choose a server for a panel.
    fn connect(&mut self, i: usize) {
        let mut v = self.cfg.hosts.clone();
        v.extend(ssh::hosts().into_iter().filter(|h| !self.cfg.hosts.contains(h)));
        if v.is_empty() {
            return self.ask_server(i);
        }
        v.push("Another server...".into());
        self.modals.push(Modal::List(ListBox::new("SFTP servers", v), ListAct::Servers(i)));
    }

    fn ask_server(&mut self, i: usize) {
        let items = vec![
            Item::Text("Connect to the SFTP server".into()),
            Item::Input(LineEdit::default()),
            Item::Text(String::new()),
            Item::Text("user@host   user@host:port   user@host/directory".into()),
        ];
        self.ask("SFTP", items, &["Connect", "Cancel"], Act::Connect(i));
    }

    fn go_server(&mut self, i: usize, name: &str) {
        let name = name.trim();
        let full = if name.contains("://") { name.to_string() } else { format!("sftp://{name}") };
        match remote::typed(Path::new(""), &full) {
            Some(p) => self.visit(vec![(i, p)], false),
            None => self.error("The address must look like user@host or sftp://user@host/directory"),
        }
    }

    /// Goes to another place if the way starts or ends on a server. False: the way is local.
    fn chdir_far(&mut self, to: &Path) -> bool {
        let base = self.base();
        let goal = if remote::is(to) {
            remote::typed(&base, &to.to_string_lossy())
        } else if !remote::is(&base) || to.has_root() || to.is_absolute() {
            return false;
        } else if to == Path::new("..") {
            match remote::parent(&base) {
                Some(p) => Some(p),
                None if safe::is(&base) => {
                    self.leave_safe(self.active);
                    return true;
                }
                None => {
                    // Above the root of the server is the local directory.
                    let (dir, look) = (self.cwd(), self.look());
                    if let Err(e) = self.cur().chdir(&dir, look) {
                        self.error(e);
                    }
                    return true;
                }
            }
        } else if to.components().count() == 1 {
            Some(vfs::join(&base, to))
        } else {
            remote::typed(&base, &to.to_string_lossy())
        };
        match goal {
            Some(g) => {
                self.visit(vec![(self.active, g)], false);
                true
            }
            None => false,
        }
    }

    /// The job that is running, under the windows on top of it.
    fn job(&self) -> Option<&Job> {
        self.modals.iter().rev().find_map(|m| if let Modal::Job(j) = m { Some(&j.job) } else { None })
    }

    /// True while something runs that changes the screen by itself.
    pub fn busy(&self) -> bool {
        self.console.running()
            || self.modals.iter().any(|m| match m {
                Modal::Job(j) => !j.job.held(),
                Modal::Reading(_) => true,
                Modal::Find(s) => s.find.is_some(),
                Modal::Picture(p) => p.reading(),
                Modal::Music => self.music.as_ref().is_some_and(|m| m.moving()),
                Modal::Window(v) => v.busy(),
                _ => false,
            })
            || self.peek.as_ref().is_some_and(|p| p.busy())
            || self.jobs.busy()
    }

    fn message(&mut self, title: &str, text: &str) {
        let lines = wrap(text, 60).into_iter().map(Item::Text).collect();
        self.modals.push(Modal::Dialog(Dialog::new(title, lines, &["Ok"]).red(), Act::None));
    }
    fn error(&mut self, e: impl std::fmt::Display) {
        self.message("Error", &e.to_string());
    }
    fn ask(&mut self, title: &str, items: Vec<Item>, buttons: &[&str], act: Act) {
        self.modals.push(Modal::Dialog(Dialog::new(title, items, buttons), act));
    }

    // ---------------------------------------------------------------- events

    /// Handles one event. The caller redraws afterwards.
    pub fn event(&mut self, e: Event) {
        if !matches!(e, Event::Resize(..)) {
            self.last_event = Instant::now();
        }
        match e {
            Event::Resize(w, h) => self.size = (w.max(1), h.max(1)),
            Event::Mods(c, a, s) => self.mods = (c, a, s),
            Event::Focus => {
                if !self.busy() {
                    // Servers are not asked each time.
                    self.reload_local();
                }
            }
            Event::Paste(s) => self.paste(&s),
            Event::Key(k) => self.key(k),
            Event::Mouse(m, x, y) => self.mouse(m, x, y),
        }
    }

    fn paste(&mut self, s: &str) {
        if self.console.running() {
            return self.console.paste(s);
        }
        match self.modals.last_mut() {
            Some(Modal::Dialog(d, _)) => d.paste(s),
            Some(Modal::Edit(e)) => e.insert(s, false),
            Some(Modal::Window(v)) => v.paste(s),
            Some(_) => {}
            // Line ends are dropped: pasted text never starts a command by itself.
            None => self.line.insert(s.lines().next().unwrap_or("")),
        }
    }

    fn key(&mut self, key: Key) {
        if self.console.running() {
            return self.console.key(key);
        }
        if key == Key::alt(K::Enter) {
            return self.requests.push(Request::FullScreen);
        }
        let key = match self.after_esc(key) {
            Some(k) => k,
            None => return,
        };
        if !self.modals.is_empty() {
            return self.modal_key(key);
        }
        if self.quick.is_some() && self.quick_key(key) {
            return;
        }
        self.main_key(key);
    }

    /// `Esc 1`..`Esc 0` stand for F1..F10 and `Esc x` for Alt-x, for keyboards that lack them.
    fn after_esc(&mut self, key: Key) -> Option<Key> {
        let plain = self.modals.is_empty() && self.quick.is_none();
        if std::mem::take(&mut self.esc) && plain && !key.ctrl && !key.alt {
            if let K::Char(c) = key.k {
                return Some(match c.to_digit(10) {
                    Some(d) => Key { k: K::F(if d == 0 { 10 } else { d as u8 }), ..key },
                    None => Key::alt(K::Char(c)),
                });
            }
        }
        if plain && key == Key::plain(K::Esc) {
            self.esc = self.line.is_empty();
            self.line.clear();
            return None;
        }
        Some(key)
    }

    fn quick_key(&mut self, key: Key) -> bool {
        let Some(s) = self.quick.clone() else { return false };
        match key.k {
            K::Char(c) if !key.ctrl => {
                let s = format!("{s}{c}");
                if self.quick_find(&s) {
                    self.quick = Some(s);
                }
                true
            }
            K::Backspace => {
                let mut s = s;
                s.pop();
                self.quick_find(&s);
                self.quick = Some(s);
                true
            }
            // Ctrl-Enter: next match.
            K::Enter if key.ctrl => {
                let p = self.cur();
                let n = p.all.len();
                let low = s.to_lowercase();
                let hit = (1..=n).map(|k| (p.cur + k) % n).find(|i| p.all[*i].name.to_lowercase().starts_with(&low));
                if let Some(i) = hit {
                    p.cur = i;
                }
                true
            }
            K::Esc => {
                self.quick = None;
                true
            }
            _ => {
                self.quick = None;
                false
            }
        }
    }

    fn quick_find(&mut self, s: &str) -> bool {
        let p = self.cur();
        let mask = format!("{s}*");
        // The search text may itself contain wildcards, as in the original.
        let n = p.all.len();
        let hit = (0..n).map(|k| (p.cur + k) % n).find(|i| wild(&mask, &p.all[*i].name));
        if let Some(i) = hit {
            p.cur = i;
        }
        hit.is_some()
    }

    fn command_of(&self, key: Key) -> Option<Cmd> {
        let a = self.active;
        Some(match (key.ctrl, key.alt, key.shift, key.k) {
            (false, false, false, K::F(n)) => match n {
                1 => Cmd::Help,
                2 => Cmd::UserMenu,
                3 => Cmd::View,
                4 => Cmd::Edit,
                5 => Cmd::Copy,
                6 => Cmd::Move,
                7 => Cmd::Mkdir,
                8 => Cmd::Delete,
                9 => Cmd::PullDown,
                10 => Cmd::Quit,
                _ => return None,
            },
            (false, false, true, K::F(n)) => match n {
                2 => Cmd::Rename,
                3 => Cmd::Hex,
                4 => Cmd::EditNew,
                7 => Cmd::Diff,
                5 => Cmd::CopyHere,
                6 => Cmd::MoveHere,
                8 => Cmd::Wipe,
                9 => Cmd::SaveSetup,
                _ => return None,
            },
            (false, true, _, K::F(n)) => match n {
                1 => Cmd::Drive(0),
                2 => Cmd::Drive(1),
                3 => Cmd::ViewIn,
                4 => Cmd::EditIn,
                5 => Cmd::Pack,
                6 => Cmd::Unpack,
                7 => Cmd::Find,
                8 => Cmd::History,
                9 => Cmd::Lines,
                10 => Cmd::Tree,
                _ => return None,
            },
            (true, false, _, K::F(n)) => match n {
                1 => Cmd::OnOff(0),
                2 => Cmd::OnOff(1),
                3 => Cmd::SortBy(a, Sort::Name),
                4 => Cmd::SortBy(a, Sort::Ext),
                5 => Cmd::SortBy(a, Sort::Time),
                6 => Cmd::SortBy(a, Sort::Size),
                7 => Cmd::SortBy(a, Sort::None),
                8 => Cmd::Sync,
                9 => Cmd::Connect,
                10 => Cmd::Jobs,
                _ => return None,
            },
            (true, false, _, K::Char(c)) => match c {
                'o' => Cmd::BothOnOff,
                'p' => Cmd::OtherOnOff,
                'u' => Cmd::Swap,
                'l' => Cmd::PanelMode(1 - a, Mode::Info),
                'q' => Cmd::PanelMode(1 - a, Mode::Quick),
                'r' => Cmd::Reread(a),
                'b' => Cmd::KeyBar,
                // In a command it deletes a word, as it always did.
                't' if self.line.is_empty() => Cmd::Safe,
                _ => return None,
            },
            _ => return None,
        })
    }

    fn main_key(&mut self, key: Key) {
        if let Some(c) = self.command_of(key) {
            return self.exec(c);
        }
        let shown = !self.hidden_both && self.panels[self.active].visible;
        if shown && self.panel_key(key) {
            return;
        }
        if !shown {
            match key.k {
                K::PgUp => return self.console.scroll += (self.size.1 / 2) as usize,
                K::PgDn => {
                    self.console.scroll = self.console.scroll.saturating_sub((self.size.1 / 2) as usize);
                    return;
                }
                K::Up => return self.recall(-1),
                K::Down => return self.recall(1),
                _ => {}
            }
        }
        match (key.ctrl, key.k) {
            (true, K::Char('e')) => self.recall(-1),
            (true, K::Char('x')) => self.recall(1),
            (true, K::Char('v')) | (false, K::Ins) if key.ctrl || key.shift => {
                let s = self.clipboard();
                self.paste(&s);
            }
            (_, K::Enter) if !key.alt => {
                let s = self.line.text();
                if !s.trim().is_empty() {
                    self.line.clear();
                    self.run(s.trim());
                } else {
                    self.console.print(&self.prompt(), 7);
                }
            }
            (false, K::Tab) => {
                let o = 1 - self.active;
                if !self.hidden_both && self.panels[o].visible {
                    self.active = o;
                }
            }
            _ => {
                self.line.key(key);
            }
        }
    }

    /// Keys that belong to the active panel. False: the command line gets the key.
    fn panel_key(&mut self, key: Key) -> bool {
        let look = self.look();
        let empty = self.line.is_empty();
        if key.alt {
            if let K::Char(c) = key.k {
                self.quick = Some(String::new());
                if self.panels[self.active].is_list() && self.quick_find(&c.to_string()) {
                    self.quick = Some(c.to_string());
                }
                if !self.panels[self.active].is_list() {
                    self.quick = None;
                }
                return true;
            }
            return false;
        }
        if key.ctrl {
            match key.k {
                // From a list of found files to the place of this one.
                K::PgUp if self.cur().found.is_some() && self.cur().current().is_some_and(|e| !e.up()) => {
                    if let Some(p) = self.cur().current_path() {
                        self.go_file(&p);
                    }
                }
                K::PgUp => self.chdir(Path::new("..")),
                K::PgDn => {
                    let Some(e) = self.cur().current().cloned() else { return true };
                    if e.dir {
                        self.chdir(Path::new(&e.os));
                    } else if self.panels[self.active].arc.is_some() || self.on_server() {
                        self.enter();
                    } else {
                        // Any archive, whatever its name is.
                        let p = self.cwd().join(&e.os);
                        if hc_vault::is_vault(&p) {
                            self.enter_safe(self.active, SafeTask::Open(p));
                        } else {
                            self.open_archive(p);
                        }
                    }
                }
                K::Char('\\') | K::Home => {
                    let r = remote::root(&self.base()).unwrap_or_else(|| platform::root(&self.cwd()));
                    self.chdir(&r);
                }
                K::Enter | K::Char('j') => {
                    if let Some(n) = self.cur().current().map(|e| platform::quote(&e.os.to_string_lossy())) {
                        self.line.insert(&format!("{n} "));
                    }
                }
                _ => return false,
            }
            return true;
        }
        if key == Key::plain(K::Char(' ')) && empty && self.play_peek() {
            return true;
        }
        match self.panels[self.active].mode {
            Mode::Tree if empty || !matches!(key.k, K::Enter) => {
                let i = self.active;
                if key.k == K::Enter {
                    let d = self.trees[i].as_ref().map(|t| t.current().to_path_buf());
                    if let Some(d) = d {
                        if let Err(e) = self.panels[1 - i].chdir(&d, look) {
                            self.error(e);
                        }
                    }
                    return true;
                }
                if key.typed().is_some_and(|c| !(empty && matches!(c, '+' | '-'))) || key.k == K::Backspace {
                    return false;
                }
                return self.trees[i].as_mut().is_some_and(|t| t.key(key));
            }
            Mode::Quick => {
                let moves =
                    matches!(key.k, K::Up | K::Down | K::PgUp | K::PgDn | K::Home | K::End | K::Left | K::Right);
                return moves && self.peek.as_mut().is_some_and(|p| p.key(key));
            }
            Mode::Info | Mode::Tree => return false,
            _ => {}
        }
        let ins_down = self.cfg.ins_down;
        let p = &mut self.panels[self.active];
        match key.k {
            K::Up | K::Down if key.shift => {
                p.toggle(p.cur);
                p.step(if key.k == K::Up { -1 } else { 1 });
            }
            K::Up => p.step(-1),
            K::Down => p.step(1),
            K::Left => p.left(),
            K::Right => p.right(),
            K::PgUp => p.page_up(),
            K::PgDn => p.page_down(),
            K::Home => p.home(),
            K::End => p.end(),
            K::Ins if !key.shift => {
                p.toggle(p.cur);
                if ins_down {
                    p.step(1);
                }
            }
            K::Enter if empty => self.enter(),
            K::GreyPlus | K::Char('+') if empty => self.exec(Cmd::Select(true)),
            K::GreyMinus | K::Char('-') if empty => self.exec(Cmd::Select(false)),
            K::GreyStar | K::Char('*') if empty => p.invert(),
            _ => return false,
        }
        true
    }

    fn chdir(&mut self, to: &Path) {
        if self.chdir_far(to) {
            return;
        }
        let look = self.look();
        let old = self.cwd();
        if let Err(e) = self.cur().chdir(to, look) {
            return self.error(format!("{}: {e}", to.display()));
        }
        self.drive_dirs.insert(platform::root(&old), old);
        let now = self.cwd();
        self.drive_dirs.insert(platform::root(&now), now);
    }

    fn recall(&mut self, d: isize) {
        let n = self.hist_pos.saturating_add_signed(d).min(self.history.len());
        self.hist_pos = n;
        self.line.set(&self.history.get(n).cloned().unwrap_or_default());
    }

    fn clipboard(&mut self) -> String {
        arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_else(|_| self.clip.clone())
    }
    fn set_clipboard(&mut self, s: String) {
        if let Ok(mut c) = arboard::Clipboard::new() {
            let _ = c.set_text(s.clone());
        }
        self.clip = s;
    }

    // ---------------------------------------------------------------- running programs

    fn prompt(&self) -> String {
        let d = cut_left(&self.panels[self.active].dir.to_string_lossy(), (self.size.0 / 2).max(10));
        format!("{d}{}", if cfg!(windows) { ">" } else { "$ " })
    }

    /// Enter on a file or directory.
    fn enter(&mut self) {
        let Some(e) = self.cur().current().cloned() else { return };
        if e.dir {
            return self.chdir(Path::new(&e.os));
        }
        if self.panels[self.active].arc.is_some() {
            if ops::Format::opens(&e.name) {
                return self.message("Archive", "This archive is inside another one. Copy it out first (F5).");
            }
            return self.open_packed(false);
        }
        if self.on_server() {
            if ops::Format::opens(&e.name) {
                return self.message("Archive", "This archive is on a server or in a container. Copy it out first (F5).");
            }
            return self.open_packed(false);
        }
        let path = self.cwd().join(&e.os);
        let ext = config::read(&platform::config_dir(), config::EXT).unwrap_or_default();
        if let Some(c) = config::parse_ext(&ext, &e.name) {
            return self.run_macros(&[c]);
        }
        if e.split().1.eq_ignore_ascii_case("hcv") && hc_vault::is_vault(&path) {
            return self.enter_safe(self.active, SafeTask::Open(path));
        }
        if ops::Format::opens(&e.name) {
            return self.open_archive(path);
        }
        if e.exec && !platform::is_gui_program(&path) {
            let n = platform::quote(&e.os.to_string_lossy());
            return self.run(&if cfg!(windows) { n } else { format!("./{n}") });
        }
        if let Err(e) = platform::open(&path) {
            self.error(e);
        }
    }

    /// Reads the names in an archive, then shows them in the active panel.
    fn open_archive(&mut self, path: PathBuf) {
        self.deep = None;
        self.read_archive(self.active, path, false);
    }

    fn read_archive(&mut self, panel: usize, path: PathBuf, again: bool) {
        let cancel = Arc::new(Brake::default());
        let (tx, result) = channel();
        let (p, c) = (path.clone(), cancel.clone());
        let stamp = panel::stamp(&path);
        std::thread::spawn(move || drop(tx.send(ops::list(&p, &c))));
        let r = Reading { panel, path, stamp, cancel, result, since: Instant::now(), again };
        // Most archives are ready at once. A big tar.gz has to be decompressed to the end.
        match r.result.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => self.show_archive(r, l),
            Err(_) => self.modals.push(Modal::Reading(r)),
        }
    }

    fn show_archive(&mut self, r: Reading, list: Result<Listing, Fail>) {
        let look = self.look();
        let list = match list {
            Ok(l) => l,
            Err(Fail::Password { wrong }) => return self.ask_password(&r.path, wrong, Act::Unlock(r.panel, r.path.clone(), r.again)),
            // It is not the archive that was opened: the panel goes back to the directory.
            Err(_) if r.again => return self.panels[r.panel].reload(look),
            Err(e) => return self.error(format!("{}: {e}", r.path.display())),
        };
        if r.again {
            self.panels[r.panel].renew_archive(list, r.stamp, look);
            if let Some(n) = self.land.take_if(|_| r.panel == self.active) {
                self.cur().goto(&n);
            }
            self.peek = None;
            return;
        }
        let mut notes = vec![];
        if let Some(e) = &list.damage {
            notes.push(format!("The archive is damaged; only the files before the error are shown ({e})."));
        }
        if list.refused > 0 {
            notes.push(format!("{} files are not shown: their names point outside the archive.", list.refused));
        }
        self.panels[r.panel].open_archive(r.path, list, r.stamp, look);
        if let Some(k) = self.deep.take() {
            let (dir, name) = k.rsplit_once('/').unwrap_or(("", &k));
            if !dir.is_empty() {
                let _ = self.panels[r.panel].chdir(Path::new(dir), look);
            }
            self.panels[r.panel].goto(&name.into());
        }
        self.peek = None;
        if !notes.is_empty() {
            self.error(notes.join(" "));
        }
    }

    fn ask_password(&mut self, path: &Path, wrong: bool, act: Act) {
        let items = vec![
            Item::Text(if wrong { "This password is wrong. Password of the archive:" } else { "Password of the archive:" }.into()),
            Item::Text(cut_left(&path.to_string_lossy(), 60)),
            Item::Secret(LineEdit::default()),
        ];
        let buttons: &[&str] = if let Act::Password(_) = act { &["Ok", "Skip", "Cancel"] } else { &["Ok", "Cancel"] };
        self.ask("Password", items, buttons, act);
    }

    /// Unpacks the file under the cursor to a temporary directory to view or edit it.
    fn open_packed(&mut self, edit: bool) {
        let p = &self.panels[self.active];
        if let Some(e) = p.current().filter(|e| !e.dir && p.is_list()) {
            let name = e.name.clone();
            self.open_inside(&name, edit);
        }
    }

    fn open_inside(&mut self, name: &str, edit: bool) {
        if self.on_server() {
            return self.open_far(name, edit);
        }
        let p = &self.panels[self.active];
        let Some(a) = &p.arc else { return };
        let key = a.key(name);
        let (archive, there) = (a.path.clone(), a.has_file(&key));
        self.open_from(archive, key, there, edit);
    }

    /// `there`: the file is in the archive; a new one can only be edited.
    fn open_from(&mut self, archive: PathBuf, key: String, there: bool, edit: bool) {
        let name = OsString::from(key.rsplit('/').next().unwrap_or(&key));
        let dir = match TempDir::new() {
            Ok(d) => d,
            Err(e) => return self.error(e),
        };
        let picks = vec![(key.clone(), dir.path().join(&name))];
        let job = Job::extract(archive.clone(), picks, false, false);
        let v = Viewing { dir, name, shown: archive.join(&key), edit: edit.then_some(Home::Archive(archive, key)), raw: self.raw };
        if edit && !there {
            return self.view_ready(v, true);
        }
        self.viewing = Some(v);
        self.push_job(job);
    }

    /// Fetches a file of the shown directory of a server.
    fn open_far(&mut self, name: &str, edit: bool) {
        let p = &self.panels[self.active];
        let e = p.all.iter().find(|e| e.name == name);
        if e.is_some_and(|e| e.dir) || name.contains('/') {
            return self.error("This name cannot be used");
        }
        let path = vfs::join(&p.base(), e.map_or(name.as_ref(), |e| e.os.as_os_str()));
        if safe::is(&path) {
            return if edit { self.edit_inside(&path) } else { self.view_safe(&path) };
        }
        let old = e.map(|e| (e.size, e.time));
        let dir = match TempDir::new() {
            Ok(d) => d,
            Err(e) => return self.error(e),
        };
        let name = ops::local_name(name.as_ref());
        let file = dir.path().join(&name);
        let v = Viewing { dir, name, shown: path.clone(), edit: edit.then(|| Home::Server(path.clone(), old)), raw: self.raw };
        if old.is_none() {
            return self.view_ready(v, true);
        }
        self.viewing = Some(v);
        self.push_job(Job::fetch(path, file));
    }

    /// Shows a file of a container. Nothing of it gets on the disk, so other programs do not get it.
    fn view_safe(&mut self, p: &Path) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if !self.raw && music::plays(&name) {
            return self.play(p, self.like(p, music::plays));
        }
        if !self.raw && self.view_pages(p, p, None).is_ok() {
            return;
        }
        if !self.raw && plugin::viewer(&name).is_some() {
            return self.view_text(p);
        }
        if !self.raw && picture::shows(&name) {
            let files = self.like(p, picture::shows);
            return self.modals.push(Modal::Picture(Box::new(Picture::open(p, Duration::ZERO).among(files))));
        }
        self.view_inside(p);
    }

    /// Shows the pages of a document. It keeps `temp`, or gives it back if no plugin draws this kind of file.
    fn view_pages(&mut self, file: &Path, shown: &Path, temp: Option<TempDir>) -> Result<(), Option<TempDir>> {
        let Some(p) = document::plugin(&file.file_name().unwrap_or_default().to_string_lossy()) else { return Err(temp) };
        let mut p = Picture::document(shown, Document::open(p, file, Duration::ZERO));
        p.temp = temp;
        self.modals.push(Modal::Picture(Box::new(p)));
        Ok(())
    }

    /// The text that a plugin finds in a file of a container.
    fn view_text(&mut self, p: &Path) {
        let Some(plugin) = plugin::viewer(&p.file_name().unwrap_or_default().to_string_lossy()) else { return };
        match document::text(&plugin, p) {
            Ok(t) => self.modals.push(Modal::View(Box::new(Viewer::text(p, t)))),
            Err(e) => self.error(format!("{}: {e}", p.display())),
        }
    }

    /// A plugin turns `file` into something that the viewer can show.
    fn render(&mut self, dir: TempDir, file: PathBuf, shown: PathBuf) {
        let name = OsString::from(".view");
        let to = dir.path().join(&name);
        self.viewing = Some(Viewing { dir, name, shown, edit: None, raw: true });
        self.push_job(Job::render(file, to));
    }

    /// The temporary file is ready, unless unpacking failed or was stopped.
    fn view_ready(&mut self, v: Viewing, new: bool) {
        let file = v.dir.path().join(&v.name);
        if let Some(home) = v.edit {
            if new || file.exists() {
                match Editor::open(&file) {
                    Ok(mut e) => {
                        e.shown = Some(v.shown);
                        let stamp = panel::stamp(&file);
                        self.editing = Some(Editing { dir: v.dir, file, stamp, home });
                        self.modals.push(Modal::Edit(Box::new(e)));
                    }
                    Err(e) => self.error(format!("{}: {e}", v.shown.display())),
                }
            }
            return;
        }
        if std::fs::symlink_metadata(&file).is_err() {
            return;
        }
        let mut v = v;
        if !v.raw {
            match self.view_pages(&file, &v.shown, Some(v.dir)) {
                Err(Some(d)) => v.dir = d,
                _ => return,
            }
        }
        if !v.raw && plugin::viewer(&v.name.to_string_lossy()).is_some() {
            return self.render(v.dir, file, v.shown);
        }
        if !v.raw && music::plays(&v.name.to_string_lossy()) {
            self.play(&file, vec![]);
            if let Some(m) = &mut self.music {
                m.shown = v.shown;
                m.temp = Some(Arc::new(v.dir));
            }
            return;
        }
        if !v.raw && picture::shows(&v.name.to_string_lossy()) {
            let mut p = Picture::open(&file, Duration::ZERO);
            p.path = v.shown;
            p.temp = Some(v.dir);
            return self.modals.push(Modal::Picture(Box::new(p)));
        }
        match Viewer::open(&file) {
            Ok(mut w) => {
                w.path = v.shown;
                w.temp = Some(v.dir);
                self.modals.push(Modal::View(Box::new(w)));
                self.seek_needle();
            }
            Err(e) => self.error(format!("{}: {e}", v.shown.display())),
        }
    }

    fn run_macros(&mut self, cmds: &[String]) {
        let dir = self.cwd();
        let name = self.cur().current().map(|e| e.os.to_string_lossy().into_owned()).unwrap_or_default();
        let names: Vec<String> = self.cur().targets().iter().map(|e| e.os.to_string_lossy().into_owned()).collect();
        let mut list = || {
            let p = platform::temp_beside(&std::env::temp_dir().join("list"));
            std::fs::write(&p, names.join("\n") + "\n").map(|()| p)
        };
        let r: std::io::Result<Vec<String>> = cmds.iter().map(|c| config::macros(c, &name, &dir, &mut list)).collect();
        match r {
            Ok(v) => self.run(&v.join(if cfg!(windows) { " & " } else { "\n" })),
            Err(e) => self.error(e),
        }
    }

    /// Runs a command line; `cd`, `X:` and `cls` belong to the commander itself.
    pub fn run(&mut self, cmd: &str) {
        self.history.retain(|h| h != cmd);
        self.history.push(cmd.into());
        self.hist_pos = self.history.len();
        self.console.print(&format!("{}{}", self.prompt(), cmd.replace('\n', "; ")), 7);
        if self.builtin(cmd) {
            return;
        }
        let (w, h) = self.size;
        match self.console.start(cmd, &self.cwd(), w, h) {
            Ok(()) => self.run_since = Some(Instant::now()),
            Err(e) => self.error(e),
        }
    }

    fn builtin(&mut self, cmd: &str) -> bool {
        let low = cmd.to_lowercase();
        if low == "cls" || low == "clear" {
            self.console.log.clear();
            return true;
        }
        let b = cmd.as_bytes();
        if cfg!(windows) && b.len() == 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
            self.go_drive(self.active, PathBuf::from(format!("{}:\\", b[0].to_ascii_uppercase() as char)));
            return true;
        }
        let rest = if low.starts_with("chdir") && cfg!(windows) {
            &cmd[5..]
        } else if low.starts_with("cd") {
            &cmd[2..]
        } else {
            return false;
        };
        // `cd..` and `cd\` need no space, as in DOS.
        if !rest.is_empty() && !rest.starts_with([' ', '\t', '.', '\\', '/']) || rest.contains(['&', '|', ';', '$', '`']) {
            return false;
        }
        let mut arg = rest.trim();
        if cfg!(windows) {
            arg = arg.strip_prefix("/d").or_else(|| arg.strip_prefix("/D")).unwrap_or(arg).trim();
        }
        let far = remote::root(&self.base());
        let arg = arg.trim_matches(if cfg!(windows) { &['"'][..] } else { &['"', '\''][..] });
        if let Some(root) = far {
            // On a server these mean its own directories.
            if arg == "~" && safe::is(&root) {
                self.chdir(&root);
                return true;
            }
            if arg == "~" || arg.is_empty() && !cfg!(windows) {
                let host = remote::split(&root).unwrap_or_default().0;
                self.go_server(self.active, &host);
                return true;
            }
            if arg.starts_with('/') {
                let p = remote::typed(&root, arg.trim_start_matches('/')).filter(|_| arg.len() > 1).unwrap_or(root);
                self.chdir(&p);
                return true;
            }
        }
        if arg.is_empty() && cfg!(windows) {
            let d = self.base().to_string_lossy().into_owned();
            self.console.print(&d, 7);
            return true;
        }
        let to = match arg.strip_prefix('~') {
            Some(r) if r.is_empty() || r.starts_with(['/', '\\']) => {
                platform::home().join(r.trim_start_matches(['/', '\\']))
            }
            None if arg.is_empty() => platform::home(),
            _ => PathBuf::from(arg),
        };
        self.chdir(&to);
        true
    }

    /// Moves background work forward. Returns true if the screen has to be drawn again.
    pub fn tick(&mut self) -> bool {
        let mut dirty = self.busy();
        let open = self.modals.iter().any(|m| matches!(m, Modal::Music));
        if self.music.as_mut().is_some_and(|m| !m.tick()) && !open {
            // The end of the last song. An open window shows it, or the error.
            let failed = self.music.as_ref().is_some_and(|m| m.failed());
            if failed && self.modals.is_empty() {
                self.modals.push(Modal::Music);
            } else if !failed {
                self.music = None;
            }
            dirty = true;
        }
        dirty |= self.peek_music();
        if self.console.running() && self.console.poll() {
            self.run_since = None;
            self.reload_all();
            dirty = true;
        }
        for w in self.jobs.tick() {
            let r = std::mem::take(&mut *w.job.report.lock().unwrap());
            if !r.is_empty() {
                self.reports.push(r);
            }
            self.stale = true;
            dirty = true;
        }
        if self.modals.is_empty() && !self.console.running() {
            if std::mem::take(&mut self.stale) {
                self.reload_all();
            }
            if self.modals.is_empty() && !self.reports.is_empty() {
                let r = self.reports.remove(0);
                self.show_report(r);
            }
        }
        let mut reload = false;
        let mut question = None;
        let mut wish = None;
        let mut read = None;
        let mut whole = false;
        let mut report = vec![];
        if let Some(p) = &mut self.peek {
            p.tick();
        }
        for (i, m) in self.modals.iter_mut().enumerate() {
            match m {
                Modal::Picture(p) => p.poll(),
                Modal::Window(v) => match v.tick() {
                    Wish::Nothing => {}
                    w => wish = Some(w),
                },
                Modal::Reading(r) if read.is_none() => match r.result.try_recv() {
                    Ok(l) => read = Some((i, l)),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => read = Some((i, Err(Fail::from("The archive cannot be read")))),
                },
                Modal::Job(w) => {
                    let j = &w.job;
                    if let Some(q) = w.ask.take() {
                        question = Some(q);
                    } else if let Ok(q) = j.asks.try_recv() {
                        question = Some(q);
                    } else if j.finished() {
                        reload = true;
                        whole = j.succeeded();
                        report = std::mem::take(&mut *j.report.lock().unwrap());
                    }
                }
                Modal::Find(s) => {
                    let Some(f) = &s.find else { continue };
                    let done = f.finished();
                    while let Ok(h) = f.hits.try_recv() {
                        s.list.items.push(h.text(&s.root));
                        s.list.hot.push(None);
                        s.hits.push(h);
                    }
                    s.unread = f.unread.load(std::sync::atomic::Ordering::Relaxed);
                    if done {
                        s.find = None;
                    }
                }
                _ => {}
            }
        }
        if let Some(w) = wish {
            self.grant(w);
        }
        if let Some((i, l)) = read {
            if let Modal::Reading(r) = self.modals.remove(i) {
                self.show_archive(r, l);
            }
        }
        if let Some(q) = question {
            self.job_question(q);
        } else if let Some(v) = self.visiting.take_if(|_| reload) {
            self.modals.retain(|m| !matches!(m, Modal::Job(..) | Modal::Dialog(_, Act::Job(_) | Act::Password(_) | Act::Prompt(..))));
            self.arrive(v);
        } else if let Some((rows, sides)) = self.comparing.take_if(|_| reload) {
            self.modals.retain(|m| !matches!(m, Modal::Job(..) | Modal::Dialog(_, Act::Job(_) | Act::Password(_) | Act::Prompt(..))));
            let rows = rows.lock().unwrap().take();
            match rows {
                None => {}
                Some(r) if r.iter().all(|r| r.same) => {
                    self.ask("Synchronize", vec![Item::Text("The directories are the same.".into())], &["Ok"], Act::None);
                }
                Some(r) => {
                    let title = sides.map(|p| p.to_string_lossy().into_owned());
                    self.modals.push(Modal::Sync(Box::new(SyncView::new(r, title))));
                }
            }
        } else if let Some(v) = self.viewing.take_if(|_| reload) {
            self.modals.retain(|m| !matches!(m, Modal::Job(..) | Modal::Dialog(_, Act::Job(_) | Act::Password(_) | Act::Prompt(..))));
            self.view_ready(v, false);
        } else if reload {
            // A question of the job may still be on top when it was stopped.
            self.modals.retain(|m| !matches!(m, Modal::Job(..) | Modal::Dialog(_, Act::Job(_) | Act::Password(_) | Act::Prompt(..))));
            for p in &mut self.panels {
                p.all.iter_mut().for_each(|e| e.sel = false);
            }
            self.reload_all();
            if let Some(s) = self.saving.take().filter(|_| !whole) {
                // The changes of the user must not be lost with the temporary directory.
                std::mem::forget(s.dir);
                self.error(format!("The file was not saved in its place. Your edited file is here: {}", s.file.display()));
            }
        }
        if !report.is_empty() {
            self.show_report(report);
        }
        if self.modals.is_empty() && self.jobs.list.is_empty() && !self.unlocked.is_empty() {
            let open: Vec<&Path> = self.panels.iter().filter_map(|p| p.arc.as_ref()).map(|a| a.path.as_path()).collect();
            secret::keep(&mut self.unlocked, &open);
        }
        if !self.safes.is_empty() {
            if self.modals.is_empty() && self.jobs.list.is_empty() {
                self.close_safes(false);
                if let Some(e) = safe::troubles(&self.safes) {
                    self.error(e);
                }
            }
            if self.last_event.elapsed() > IDLE {
                self.lock_safes();
                dirty = true;
            }
        }
        let now = chrono::Local::now().format("%H:%M").to_string();
        if now != self.last_minute {
            self.last_minute = now;
            dirty = true;
        }
        dirty
    }

    fn show_report(&mut self, lines: Vec<String>) {
        if lines.len() < 8 {
            let items = lines.into_iter().map(|l| Item::Text(cut(&l, 66))).collect();
            return self.ask("Result", items, &["Ok"], Act::None);
        }
        let mut l = ListBox::new("Result", lines);
        l.plain = true;
        self.modals.push(Modal::List(l, ListAct::Help));
    }

    fn job_question(&mut self, q: Ask) {
        if let Ask::Password { path, wrong } = &q {
            return self.ask_password(path, *wrong, Act::Password(path.clone()));
        }
        if let Ask::Prompt { title, text, fields, reply } = q {
            let mut v: Vec<Item> = wrap(&text, 60).into_iter().filter(|_| !text.is_empty()).map(Item::Text).collect();
            for (label, show) in &fields {
                v.extend(wrap(label.trim(), 60).into_iter().map(Item::Text));
                v.push(if *show { Item::Input(LineEdit::default()) } else { Item::Secret(LineEdit::default()) });
            }
            return self.ask(&cut(&title, 50), v, &["Ok", "Cancel"], Act::Prompt(reply, fields.len()));
        }
        let name = |p: &Path| Item::Text(cut_left(&p.to_string_lossy(), 60));
        let info = |size: u64, time: Option<std::time::SystemTime>| {
            let t = time.map(|t| {
                chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string()
            });
            Item::Text(format!("{} bytes  {}", commas(size), t.unwrap_or_default()))
        };
        let packing = self.modals.iter().any(|m| matches!(m, Modal::Job(j) if j.job.kind == Kind::Pack));
        use Answer::*;
        let (title, items, buttons, answers): (_, _, &[&str], &'static [Answer]) = match &q {
            Ask::Exists { src, dst, size, time, old } => (
                "Overwrite",
                {
                    let mut v = vec![
                        Item::Text("The following file exists:".into()),
                        name(dst),
                        info(old.0, old.1),
                    ];
                    if packing {
                        v.push(Item::Text("Do you wish to replace it with the new archive?".into()));
                    } else {
                        v.push(Item::Text("Do you wish to write over it with:".into()));
                        v.extend([name(src), info(*size, *time)]);
                    }
                    v
                },
                &["Overwrite", "All", "Skip", "No to all", "Cancel"],
                &[Yes, All, Skip, SkipAll, Cancel],
            ),
            Ask::DelDir(p) => (
                "Delete",
                vec![Item::Text("The following directory is NOT empty:".into()), name(p), Item::Text(String::new()), Item::Text("Delete it with everything in it?".into())],
                &["Delete", "All", "Skip", "Cancel"],
                &[Yes, All, Skip, Cancel],
            ),
            Ask::ReadOnly(p) => (
                "Read-only file",
                vec![Item::Text("The following file is marked Read-Only:".into()), name(p), Item::Text("Do you still wish to change it?".into())],
                &["Yes", "All", "Skip", "No to all", "Cancel"],
                &[Yes, All, Skip, SkipAll, Cancel],
            ),
            Ask::Error { path, what } => {
                let mut v = vec![name(path)];
                v.extend(wrap(what, 60).into_iter().map(Item::Text));
                ("Error", v, &["Retry", "Skip", "No to all", "Cancel"], &[Yes, Skip, SkipAll, Cancel])
            }
            Ask::Password { .. } | Ask::Prompt { .. } => return,
            Ask::Confirm { title, text } => {
                (title.as_str(), wrap(text, 60).into_iter().map(Item::Text).collect(), &["Yes", "No"], &[Yes, Cancel])
            }
            Ask::Broken { path, what } => {
                let mut v = vec![name(path)];
                v.extend(wrap(what, 60).into_iter().map(Item::Text));
                ("Error", v, &["Continue", "Skip all errors", "Cancel"], &[Skip, SkipAll, Cancel])
            }
        };
        let mut d = Dialog::new(title, items, buttons).red();
        if let Ask::Exists { .. } | Ask::ReadOnly(_) = q {
            // Enter must not destroy anything by accident: the cursor starts on Skip.
            d.key(Key::plain(K::Right));
            d.key(Key::plain(K::Right));
        }
        if let Ask::Confirm { .. } = q {
            d.key(Key::plain(K::Right));
        }
        self.modals.push(Modal::Dialog(d, Act::Job(answers)));
    }

    // ---------------------------------------------------------------- commands

    fn names(&mut self) -> Vec<OsString> {
        let p = self.cur();
        if p.is_list() { p.targets().iter().map(|e| e.os.clone()).collect() } else { vec![] }
    }

    fn transfer(&mut self, kind: Kind, here: bool) {
        let names = self.names();
        if names.is_empty() {
            return;
        }
        let (p, o) = (&self.panels[self.active], &self.panels[1 - self.active]);
        let to = if here || p.location() == o.location() && p.found.is_none() {
            if let [n] = &names[..] { n.to_string_lossy().into_owned() } else { String::new() }
        } else if o.arc.is_some() {
            // The slash at the end tells an archive from a file to be overwritten.
            format!("{}{}", o.location().display(), std::path::MAIN_SEPARATOR)
        } else {
            o.base().to_string_lossy().into_owned()
        };
        let (title, verb) = if kind == Kind::Copy { ("Copy", "Copy") } else { ("Rename", "Rename or move") };
        let items = vec![
            Item::Text(format!("{verb} {} to", quoted(&names))),
            Item::Input(LineEdit::new(&to)),
            Item::Text(String::new()),
            Item::Check("Only newer files".into(), false),
        ];
        let source = Source {
            packed: p.arc.as_ref().map(|a| (a.path.clone(), names.iter().map(|n| a.key(&n.to_string_lossy())).collect())),
            dir: p.location(),
            names,
        };
        self.ask(title, items, &[title, "Queue", "Cancel"], Act::Transfer(kind, source));
    }

    fn ask_rename(&mut self) {
        if self.panels[self.active].arc.is_some() {
            return self.message("Rename", "Many files at once can be renamed only outside of archives.");
        }
        let names = self.names();
        if names.is_empty() {
            return;
        }
        let p = &self.panels[self.active];
        let dir = p.location();
        let files = p.all.iter().filter(|e| names.contains(&e.os)).cloned().collect();
        let undo = self.renamed.as_ref().is_some_and(|(d, v)| *d == dir && !v.lock().unwrap().is_empty());
        self.modals.push(Modal::Window(Box::new(Rename::new(dir, files, &p.all, undo))));
    }

    /// Two selected files, or the one under the cursor and its pair in the other panel.
    fn ask_diff(&mut self) {
        let (p, o) = (&self.panels[self.active], &self.panels[1 - self.active]);
        let far = |p: &Panel| p.arc.is_some() || p.remote.as_ref().is_some_and(|r| !safe::is(&r.dir));
        if far(p) || far(o) {
            return self.message("Compare files", "Only files of this computer can be compared. Copy them out first (F5).");
        }
        let path = |p: &Panel, e: &Entry| vfs::join(&p.base(), &e.os);
        let sel: Vec<&Entry> = p.all.iter().filter(|e| e.sel && !e.dir).collect();
        let pair = if let [a, b] = sel[..] {
            Some((path(p, a), path(p, b)))
        } else {
            let file = |p: &Panel| p.current().filter(|e| !e.dir && p.is_list()).cloned();
            let a = file(p);
            let same = a.as_ref().and_then(|a| o.all.iter().find(|e| !e.dir && e.name == a.name)).cloned();
            a.zip(same.or_else(|| file(o))).map(|(a, b)| (path(p, &a), path(o, &b)))
        };
        match pair.filter(|(a, b)| a != b) {
            Some((a, b)) => match Diff::open([a, b]) {
                Ok(d) => self.modals.push(Modal::Window(Box::new(d))),
                Err(e) => self.error(e),
            },
            None => self.message("Compare files", "Select two files, or put the cursor on a file in both panels."),
        }
    }

    /// Directory offered as a target: the other panel's.
    fn other_dir(&self) -> PathBuf {
        self.panels[1 - self.active].dir.clone()
    }

    /// One file gives its name to a new archive, more files the name of their directory.
    fn base_name(&self, names: &[OsString]) -> String {
        match names {
            [n] => {
                let e = self.panels[self.active].all.iter().find(|e| e.os == *n);
                e.map(|e| e.split().0.to_string()).unwrap_or_default()
            }
            _ => self.cwd().file_name().map_or("archive".into(), |n| n.to_string_lossy().into_owned()),
        }
    }

    /// Moves the job with the open window to the list.
    fn put_behind(&mut self, queued: bool) {
        let bound = self.viewing.is_some() || self.visiting.is_some() || self.comparing.is_some() || self.saving.is_some();
        if bound || !matches!(self.modals.last(), Some(Modal::Job(_))) {
            return;
        }
        if let Some(Modal::Job(w)) = self.modals.pop() {
            self.jobs.add(w, queued);
            self.cur().all.iter_mut().for_each(|e| e.sel = false);
        }
    }

    fn jobs_out(&mut self, o: JobsOut) {
        match o {
            JobsOut::Open => {}
            JobsOut::Close => drop(self.modals.pop()),
            JobsOut::Front(w) => {
                self.modals.pop();
                self.modals.push(Modal::Job(*w));
            }
        }
    }

    fn push_job(&mut self, j: Job) {
        self.modals.push(Modal::Job(Work::new(j)));
    }

    fn ask_delete(&mut self, trash: bool) {
        let names = self.names();
        if names.is_empty() {
            return;
        }
        let (what, it) = if names.len() == 1 { ("", "it") } else { ("You have selected ", "them") };
        let mut items = vec![Item::Text(format!("{what}{}", quoted(&names)))];
        let arc = self.panels[self.active].arc.as_ref();
        let act = match arc {
            Some(a) => {
                items.push(Item::Text(format!("Do you wish to delete {it} for good?")));
                Act::Remove(a.path.clone(), names.iter().map(|n| a.key(&n.to_string_lossy())).collect())
            }
            None if safe::is(&self.base()) => {
                items.push(Item::Text(format!("Do you wish to delete {it} for good?")));
                items.push(Item::Text(format!("The key is destroyed: not even the password brings {it} back.")));
                Act::Delete(self.base(), names)
            }
            None if self.on_server() => {
                items.push(Item::Text(format!("Do you wish to delete {it} on the server for good?")));
                Act::Delete(self.base(), names)
            }
            None => {
                items.push(Item::Text(format!("Do you wish to delete {it}?")));
                items.push(Item::Text(String::new()));
                items.push(Item::Check(format!("Move to the {}", platform::TRASH), trash));
                Act::Delete(self.cwd(), names)
            }
        };
        let mut d = Dialog::new("Delete", items, &["Delete", "Cancel"]);
        d.focus_button();
        self.modals.push(Modal::Dialog(d, act));
    }

    fn ask_attrs(&mut self) {
        let names = self.names();
        let base = self.base();
        let Some(first) = names.first() else { return };
        let seen = self.cur().all.iter().find(|e| e.os == *first).map(|e| (e.mode, e.time));
        let first = base.join(first);
        let (old, time) = match seen {
            Some((Some(m), t)) => (m, t),
            _ if self.on_server() => return self.error("The server does not tell the attributes"),
            _ => match platform::attrs(&first) {
                Ok(a) => (a, std::fs::metadata(&first).and_then(|m| m.modified()).ok()),
                Err(e) => return self.error(e),
            },
        };
        let time = time.map(|t| chrono::DateTime::<chrono::Local>::from(t).format(TIME).to_string()).unwrap_or_default();
        let mut items = vec![Item::Text(format!("Attributes of {}", quoted(&names)))];
        if names.len() > 1 {
            items.push(Item::Text("Only what you change here is changed in the files.".into()));
        }
        items.extend(vfs::attr_names(&base).iter().map(|(n, bit)| Item::Check(n.to_string(), old & bit != 0)));
        items.push(Item::Text("Date and time".into()));
        items.push(Item::Input(LineEdit::new(&time)));
        items.push(Item::Check("Everything in the directories too".into(), false));
        self.ask("Attributes", items, &["Set", "Cancel"], Act::Attrs(base, names, old, time));
    }

    fn start_attrs(&mut self, d: &Dialog, dir: PathBuf, names: Vec<OsString>, old: u32, time: String) {
        let list = vfs::attr_names(&dir);
        let mut a = ops::Attrs { deep: d.check(list.len()), ..Default::default() };
        for (i, (_, bit)) in list.iter().enumerate() {
            match (old & bit != 0, d.check(i)) {
                (false, true) => a.set |= bit,
                (true, false) => a.clear |= bit,
                _ => {}
            }
        }
        let text = d.input(0);
        if text.trim() != time {
            use chrono::TimeZone;
            let t = chrono::NaiveDateTime::parse_from_str(text.trim(), TIME)
                .ok()
                .and_then(|t| chrono::Local.from_local_datetime(&t).earliest());
            let Some(t) = t else { return self.error("The time must look like 2026-12-28 13:05:00") };
            a.time = Some(t.into());
        }
        self.push_job(Job::attrs(names.iter().map(|n| vfs::join(&dir, n)).collect(), a));
    }

    fn ask_pack(&mut self) {
        let names = self.names();
        if names.is_empty() {
            return;
        }
        let dir = self.cwd();
        let base = self.base_name(&names);
        let to = self.other_dir().join(format!("{base}.zip"));
        let items = vec![
            Item::Text(format!("Compress {} to the archive", quoted(&names))),
            Item::Input(LineEdit::new(&to.to_string_lossy())),
            Item::Text(String::new()),
            Item::Text("The name sets the type: .zip  .7z  .tar.gz  .tar".into()),
            Item::Text(String::new()),
            Item::Text("Password (AES-256; in a zip the names stay readable)".into()),
            Item::Secret(LineEdit::default()),
            Item::Text("The password again".into()),
            Item::Secret(LineEdit::default()),
        ];
        self.ask("Compress", items, &["Compress", "Cancel"], Act::Pack(dir, names));
    }

    fn ask_unpack(&mut self) {
        let names = self.names();
        if names.is_empty() {
            return;
        }
        let items = vec![
            Item::Text(format!("Decompress {} to the directory", quoted(&names))),
            Item::Input(LineEdit::new(&self.other_dir().to_string_lossy())),
            Item::Text(String::new()),
            Item::Check("Make a directory with the name of the archive".into(), false),
        ];
        let dir = self.cwd();
        self.ask("Decompress", items, &["Decompress", "Cancel"], Act::Unpack(dir, names));
    }

    pub fn exec(&mut self, c: Cmd) {
        let look = self.look();
        if self.panels[self.active].arc.is_some() {
            use Cmd::*;
            match c {
                View | ViewIn => {
                    self.raw = matches!(c, ViewIn);
                    self.open_packed(false);
                    return self.raw = false;
                }
                Edit | EditIn => return self.open_packed(true),
                Unpack => return self.transfer(Kind::Copy, false),
                // These would reach files of the real directory that happen to have the same name.
                Pack | UserMenu | Find | Attrs | Split | Join | Sums | Verify => return self.message("Archive", NOT_INSIDE),
                _ => {}
            }
        }
        if self.on_server() {
            use Cmd::*;
            match c {
                View | ViewIn => {
                    self.raw = matches!(c, ViewIn);
                    self.open_packed(false);
                    return self.raw = false;
                }
                Edit | EditIn => return self.open_packed(true),
                Pack | Unpack | UserMenu | Find | Split | Join | Sums | Verify => return self.message("Server", NOT_THERE),
                _ => {}
            }
        }
        match c {
            Cmd::Help => {
                let mut l = ListBox::new("Help", HELP.lines().map(String::from).collect());
                l.plain = true;
                self.modals.push(Modal::List(l, ListAct::Help));
            }
            Cmd::UserMenu => self.user_menu(),
            Cmd::View => {
                if let Some(p) = self.file_under_cursor() {
                    self.view(&p);
                }
            }
            Cmd::Edit | Cmd::EditNew if self.panels[self.active].mode == Mode::Info => self.edit_dirinfo(1 - self.active),
            Cmd::Edit => {
                if let Some(p) = self.file_under_cursor() {
                    self.edit(&p);
                }
            }
            Cmd::ViewIn => {
                if let Some(p) = self.file_under_cursor() {
                    self.view_inside(&p);
                }
            }
            Cmd::Hex => match self.file_under_cursor() {
                _ if self.panels[self.active].arc.is_some() || self.on_server() => {
                    self.message("Hex editor", "Only files of this computer can be edited here. Copy the file out first (F5).");
                }
                Some(p) => match HexEdit::open(&p) {
                    Ok(e) => self.modals.push(Modal::Window(Box::new(e))),
                    Err(e) => self.error(format!("{}: {e}", p.display())),
                },
                None => {}
            },
            Cmd::Diff => self.ask_diff(),
            Cmd::EditIn => {
                if let Some(p) = self.file_under_cursor() {
                    self.edit_inside(&p);
                }
            }
            Cmd::Pack => self.ask_pack(),
            Cmd::Unpack => self.ask_unpack(),
            Cmd::EditNew => {
                let n = self.cur().current().filter(|e| !e.dir).map(|e| e.os.to_string_lossy().into_owned()).unwrap_or_default();
                let items = vec![Item::Text("Edit the file:".into()), Item::Input(LineEdit::new(&n))];
                self.ask("Edit", items, &["Edit", "Cancel"], Act::EditNew);
            }
            Cmd::Copy => self.transfer(Kind::Copy, false),
            Cmd::CopyHere => self.transfer(Kind::Copy, true),
            Cmd::Move => self.transfer(Kind::Move, false),
            Cmd::MoveHere => self.transfer(Kind::Move, true),
            Cmd::Mkdir => {
                let items = vec![Item::Text("Create the directory".into()), Item::Input(LineEdit::default())];
                self.ask("Make directory", items, &["Ok", "Cancel"], Act::Mkdir);
            }
            Cmd::Delete => self.ask_delete(self.cfg.trash),
            Cmd::Wipe => self.ask_delete(false),
            Cmd::Attrs => self.ask_attrs(),
            Cmd::Split => {
                if let Some(p) = self.file_under_cursor() {
                    let items = vec![
                        Item::Text(format!("Split {} into parts of", quoted(&[p.file_name().unwrap_or_default().into()]))),
                        Item::Input(LineEdit::new("100M")),
                        Item::Text("for example 1.44M  650M  4095M".into()),
                        Item::Text("in the directory".into()),
                        Item::Input(LineEdit::new(&self.other_dir().to_string_lossy())),
                    ];
                    self.ask("Split file", items, &["Split", "Cancel"], Act::Split(p));
                }
            }
            Cmd::Join => {
                let Some(p) = self.file_under_cursor() else { return };
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let Some(n) = ops::joined_name(&name) else {
                    return self.message("Join files", "Put the cursor on the first part: its name ends in .001");
                };
                let to = self.other_dir().join(n);
                let items = vec![
                    Item::Text("Join the parts to the file".into()),
                    Item::Input(LineEdit::new(&to.to_string_lossy())),
                ];
                self.ask("Join files", items, &["Join", "Cancel"], Act::Join(p));
            }
            Cmd::Sums => {
                let names = self.names();
                if names.is_empty() {
                    return;
                }
                let items = vec![
                    Item::Text(format!("Write the checksums of {} to", quoted(&names))),
                    Item::Input(LineEdit::new(&format!("{}.sha256", self.base_name(&names)))),
                    Item::Text(String::new()),
                    Item::Text("The name sets the kind: .sha256 .sha512 .b3 .sha1 .md5 .sfv".into()),
                ];
                let dir = self.cwd();
                self.ask("Checksums", items, &["Ok", "Cancel"], Act::Sums(dir, names));
            }
            Cmd::Verify => {
                let Some(p) = self.file_under_cursor() else { return };
                if ops::Hash::of_name(&p.to_string_lossy()).is_none() {
                    return self.message(
                        "Verify checksums",
                        "Put the cursor on a checksum file: .sha256 .sha512 .b3 .sha1 .md5 .sfv",
                    );
                }
                self.push_job(Job::verify(p));
            }
            Cmd::Connect => self.connect(self.active),
            Cmd::Safe => self.safe_menu(),
            Cmd::Sync => self.ask_sync(),
            Cmd::Plugins => self.show_plugins(),
            Cmd::Colors => self.modals.push(Modal::Window(Box::new(Colors::new(&self.cfg.theme, self.cfg.colors)))),
            Cmd::Rename => self.ask_rename(),
            Cmd::Jobs => self.modals.push(Modal::Jobs),
            Cmd::Music => {
                if self.music.is_some() {
                    self.modals.push(Modal::Music);
                } else {
                    self.message("Music", "Nothing is playing. F3 on a sound file starts it.");
                }
            }
            Cmd::PullDown => self.pull_down(),
            Cmd::Quit => {
                if !self.jobs.list.is_empty() {
                    return self.close_request();
                }
                let items = vec![Item::Text("Do you want to quit the Commander?".into())];
                self.ask(NAME, items, &["Yes", "No"], Act::Quit);
            }
            Cmd::Drive(i) => self.drives(i),
            Cmd::OnOff(i) => {
                if self.hidden_both {
                    self.hidden_both = false;
                    self.panels[1 - i].visible = false;
                    self.panels[i].visible = true;
                } else {
                    self.panels[i].visible = !self.panels[i].visible;
                }
                self.fix_active();
            }
            Cmd::BothOnOff => {
                if !self.panels[0].visible && !self.panels[1].visible {
                    self.panels.iter_mut().for_each(|p| p.visible = true);
                    self.hidden_both = false;
                } else {
                    self.hidden_both = !self.hidden_both;
                }
                self.console.scroll = 0;
            }
            Cmd::OtherOnOff => {
                let o = 1 - self.active;
                self.panels[o].visible = !self.panels[o].visible;
            }
            Cmd::PanelMode(i, m) => {
                let p = &mut self.panels[i];
                // Choosing Info, Tree or Quick view again brings the files back.
                p.mode = if p.visible && p.mode == m && !p.is_list() { p.list_mode } else { m };
                if p.is_list() {
                    p.list_mode = p.mode;
                }
                p.visible = true;
                self.peek = None;
                self.trees[i] = None;
                if !self.panels[self.active].is_list() && self.panels[self.active].mode != Mode::Tree {
                    self.active = 1 - self.active;
                }
            }
            Cmd::SortBy(i, s) => self.panels[i].set_sort(s, look),
            Cmd::Reread(i) => {
                self.reload_panel(i);
                self.trees = [None, None];
                self.peek = None;
            }
            Cmd::Filter(i) => {
                let f = self.panels[i].filter.clone();
                let items = vec![
                    Item::Text("Show only these files (empty: all files)".into()),
                    Item::Input(LineEdit::new(&f)),
                ];
                self.ask("Filter", items, &["Ok", "Cancel"], Act::Filter(i));
            }
            Cmd::Swap => {
                self.panels.swap(0, 1);
                self.trees.swap(0, 1);
                self.active = 1 - self.active;
            }
            Cmd::Find => {
                let q = &self.query;
                let items = vec![
                    Item::Text("File names, like *.rs;*.toml".into()),
                    Item::Input(LineEdit::new(if q.mask.is_empty() { "*" } else { &q.mask })),
                    Item::Text("Containing text".into()),
                    Item::Input(LineEdit::new(&q.text)),
                    Item::Text(String::new()),
                    Item::Check("Search the entire disk".into(), false),
                    Item::Check("Case sensitive".into(), q.case),
                    Item::Check("Whole words".into(), q.words),
                    Item::Check("Regular expression".into(), q.regex),
                    Item::Check("Search in archives, too".into(), q.inside),
                ];
                self.ask("Find File", items, &["Find", "Cancel"], Act::Find);
            }
            Cmd::History => {
                let mut l = ListBox::new("History", self.history.clone());
                l.cur = self.history.len().saturating_sub(1);
                if !self.history.is_empty() {
                    self.modals.push(Modal::List(l, ListAct::History));
                }
            }
            Cmd::Lines => self.requests.push(Request::Lines),
            Cmd::Tree => self.modals.push(Modal::Tree(Tree::new(&self.cwd(), self.cfg.hidden))),
            Cmd::Compare => self.compare(),
            Cmd::Select(on) => {
                let title = if on { "Select" } else { "Deselect" };
                let items = vec![Item::Text(format!("{title} the files")), Item::Input(LineEdit::new("*.*"))];
                self.ask(title, items, &["Ok", "Cancel"], Act::Select(on));
            }
            Cmd::Invert => self.cur().invert(),
            Cmd::MenuEdit => self.edit_config(config::MENU, &format!("{}{}", config::MENU_TEMPLATE, config::MENU_EXAMPLE)),
            Cmd::ExtEdit => self.edit_config(config::EXT, config::EXT_TEMPLATE),
            Cmd::Hidden => {
                self.cfg.hidden = !self.cfg.hidden;
                self.reload_all();
            }
            Cmd::AlignExt => self.cfg.align_ext = !self.cfg.align_ext,
            Cmd::KeyBar => self.cfg.key_bar = !self.cfg.key_bar,
            Cmd::Clock => self.cfg.clock = !self.cfg.clock,
            Cmd::InsDown => self.cfg.ins_down = !self.cfg.ins_down,
            Cmd::AutoSave => self.cfg.auto_save = !self.cfg.auto_save,
            Cmd::Trash => self.cfg.trash = !self.cfg.trash,
            Cmd::SaveSetup => {
                if let Err(e) = self.save_setup() {
                    self.error(e);
                }
            }
        }
    }

    fn fix_active(&mut self) {
        if !self.panels[self.active].visible && self.panels[1 - self.active].visible
            && self.panels[1 - self.active].is_list()
        {
            self.active = 1 - self.active;
        }
    }

    pub fn save_setup(&mut self) -> std::io::Result<()> {
        for i in 0..2 {
            self.cfg.mode[i] = self.panels[i].mode;
            self.cfg.sort[i] = self.panels[i].sort;
            self.cfg.dir[i] = Some(self.panels[i].dir.clone());
        }
        self.cfg.active = self.active;
        self.cfg.save()
    }

    fn quit(&mut self) {
        if self.cfg.auto_save {
            // Leaving must work even where the settings cannot be written.
            let _ = self.save_setup();
        }
        self.jobs.stop_all();
        // The second try leaves, even if the changes are lost.
        if !self.close_safes(true) {
            return;
        }
        self.console.kill();
        self.requests.push(Request::Quit);
    }

    /// The window's close button.
    pub fn close_request(&mut self) {
        // Saved to the temporary file is not in the archive yet.
        let waiting = self.editing.as_ref().is_some_and(|e| panel::stamp(&e.file) != e.stamp);
        let unsaved = waiting || self.modals.iter().any(|m| match m {
            Modal::Edit(e) => e.dirty(),
            Modal::Window(w) => w.unsaved(),
            _ => false,
        });
        if unsaved || self.busy() || !self.jobs.list.is_empty() {
            if !matches!(self.modals.last(), Some(Modal::Dialog(_, Act::Quit))) {
                let text = if unsaved { "A file is being edited and is not saved." } else { "Something is still running." };
                let items = vec![Item::Text(text.into()), Item::Text("Do you want to quit the Commander?".into())];
                self.modals.push(Modal::Dialog(Dialog::new(NAME, items, &["Yes", "No"]).red(), Act::Quit));
            }
        } else {
            self.quit();
        }
    }

    fn file_under_cursor(&mut self) -> Option<PathBuf> {
        let p = self.cur();
        p.current().filter(|e| !e.dir && p.is_list())?;
        p.current_path()
    }

    fn external(&mut self, prog: &str, p: &Path) {
        let line = format!("{prog} {}", platform::quote(&p.to_string_lossy()));
        self.run(&line);
    }

    fn view(&mut self, p: &Path) {
        if p.is_file() && self.view_pages(p, p, None).is_ok() {
            return;
        }
        if p.is_file() && plugin::viewer(&p.file_name().unwrap_or_default().to_string_lossy()).is_some() {
            return match TempDir::new() {
                Ok(dir) => self.render(dir, p.into(), p.into()),
                Err(e) => self.error(e),
            };
        }
        let ext = self.cfg.viewer.clone();
        if !ext.is_empty() && self.modals.is_empty() {
            return self.external(&ext, p);
        }
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if music::plays(&name) {
            return self.play(p, self.like(p, music::plays));
        }
        if picture::shows(&name) {
            let files = self.like(p, picture::shows);
            return self.modals.push(Modal::Picture(Box::new(Picture::open(p, Duration::ZERO).among(files))));
        }
        self.view_inside(p);
    }

    fn view_inside(&mut self, p: &Path) {
        match Viewer::open(p) {
            Ok(v) => self.modals.push(Modal::View(Box::new(v))),
            Err(e) => self.error(format!("{}: {e}", p.display())),
        }
    }

    /// Files of the same kind in the directory of the active panel, in the order of the panel.
    fn like(&self, p: &Path, kind: fn(&str) -> bool) -> Vec<PathBuf> {
        let panel = &self.panels[self.active];
        let dir = panel.base();
        if panel.arc.is_some() || vfs::parent(p).as_ref() != Some(&dir) {
            return vec![];
        }
        panel.all.iter().filter(|e| !e.dir && kind(&e.name)).map(|e| vfs::join(&dir, &e.os)).collect()
    }

    /// Starts or stops the song of the quick view. The window of the player stays closed.
    fn play_peek(&mut self) -> bool {
        let shown = !self.hidden_both && self.panels.iter().any(|p| p.visible && p.mode == Mode::Quick);
        let Some(p) = self.peek.as_ref().filter(|_| shown) else { return false };
        let (Some(song), Some(path)) = (p.song.clone(), p.path.clone()) else { return false };
        if self.music.as_ref().is_some_and(|m| m.shown == path) {
            self.music = None;
        } else {
            let mut m = Music::play(&song.file, vec![], self.cfg.volume);
            (m.shown, m.temp) = (path, song.temp);
            self.music = Some(m);
        }
        true
    }

    /// Tells the quick view what is playing. True: something has changed there.
    fn peek_music(&mut self) -> bool {
        let Some(p) = &mut self.peek else { return false };
        let m = self.music.as_ref().filter(|m| p.song.is_some() && Some(&m.shown) == p.path.as_ref());
        let now = m.map(|m| m.time());
        std::mem::replace(&mut p.playing, now.clone()) != now
    }

    fn play(&mut self, p: &Path, files: Vec<PathBuf>) {
        self.music = Some(Music::play(p, files, self.cfg.volume));
        self.modals.push(Modal::Music);
    }

    fn edit(&mut self, p: &Path) {
        let ext = self.cfg.editor.clone();
        if !ext.is_empty() {
            return self.external(&ext, p);
        }
        self.edit_inside(p);
    }

    fn edit_inside(&mut self, p: &Path) {
        match Editor::open(p) {
            Ok(v) => self.modals.push(Modal::Edit(Box::new(v))),
            Err(e) => self.error(format!("{}: {e}", p.display())),
        }
    }

    /// Opens the text that the info panel shows of the directory in the panel `i`, and creates it if there is none.
    fn edit_dirinfo(&mut self, i: usize) {
        let old = std::mem::replace(&mut self.active, i);
        if self.cur().arc.is_some() || self.on_server() {
            self.open_inside(DIRINFO, true);
        } else {
            let p = self.cwd().join(DIRINFO);
            self.edit(&p);
        }
        self.active = old;
    }

    fn edit_config(&mut self, names: [&str; 2], template: &str) {
        let d = platform::config_dir();
        let p = d.join(names[0]);
        if !p.exists() {
            // The file of the original goes on under the new name.
            let old = config::read(&d, names);
            let template = old.as_deref().unwrap_or(template);
            if let Err(e) = std::fs::create_dir_all(&d).and_then(|()| std::fs::write(&p, template)) {
                return self.error(e);
            }
        }
        self.edit(&p);
    }

    fn user_menu(&mut self) {
        let text = config::read(&self.cwd(), config::MENU)
            .or_else(|| config::read(&platform::config_dir(), config::MENU))
            .unwrap_or_else(|| config::MENU_EXAMPLE.into());
        let v = config::parse_menu(&text);
        if v.is_empty() {
            return self.message("User Menu", "The menu file has no items.");
        }
        let mut l = ListBox::new("User Menu", v.iter().map(|i| format!("{:<3} {}", i.hot, i.title)).collect());
        l.hot = v.iter().map(|i| if i.hot.chars().count() == 1 { i.hot.chars().next() } else { None }).collect();
        self.modals.push(Modal::List(l, ListAct::UserMenu(v)));
    }

    fn drives(&mut self, i: usize) {
        let mut v = platform::drives();
        v.push(("SFTP".into(), "sftp:/".into()));
        v.extend(self.safes.iter().map(|n| (cut(n, 12), safe::root(n))));
        v.push(("Container...".into(), CONTAINERS.into()));
        let title = if i == 0 { "Choose left drive" } else { "Choose right drive" };
        let root = self.safe_of(i).map_or_else(|| platform::root(&self.panels[i].dir), |n| safe::root(&n));
        let at = v.iter().position(|d| d.1 == root).unwrap_or(0);
        let paths: Vec<PathBuf> = v.iter().map(|d| d.1.clone()).collect();
        if cfg!(windows) {
            let names: Vec<&str> = v.iter().map(|d| d.0.as_str()).collect();
            let mut d = Dialog::new("Drive letter", vec![Item::Text(format!("{title}:"))], &names);
            (0..at).for_each(|_| { d.key(Key::plain(K::Right)); });
            self.modals.push(Modal::Dialog(d, Act::Drive(i, paths)));
        } else {
            let mut l = ListBox::new(title, v.iter().map(|d| d.0.clone()).collect());
            l.cur = at;
            self.modals.push(Modal::List(l, ListAct::Drive(i, paths)));
        }
    }

    fn go_drive(&mut self, i: usize, p: PathBuf) {
        if p == Path::new(CONTAINERS) {
            return self.containers(i);
        }
        if safe::is(&p) {
            return self.visit(vec![(i, p)], false);
        }
        if remote::is(&p) {
            return self.connect(i);
        }
        // Each drive remembers its current directory, as in DOS.
        let look = self.look();
        let old = self.panels[i].dir.clone();
        self.drive_dirs.insert(platform::root(&old), old);
        let to = match self.drive_dirs.get(&p) {
            Some(d) if cfg!(windows) && d.is_dir() => d.clone(),
            _ => p,
        };
        if let Err(e) = self.panels[i].chdir(&to, look) {
            self.error(format!("{}: {e}", to.display()));
        }
        self.panels[i].visible = true;
        self.trees[i] = None;
    }

    /// Selects in both panels the files that are missing from the other one or newer there.
    fn compare(&mut self) {
        if !self.panels.iter().all(Panel::is_list) {
            return self.message("Compare directories", "Both panels must show files.");
        }
        let mark = |a: &Panel, b: &Panel| -> Vec<bool> {
            let key = |n: &str| if cfg!(any(windows, target_os = "macos")) { n.to_lowercase() } else { n.to_string() };
            let other: HashMap<String, &Entry> = b.all.iter().filter(|e| !e.dir).map(|e| (key(&e.name), e)).collect();
            a.all
                .iter()
                .map(|e| {
                    !e.dir
                        && other.get(&key(&e.name)).is_none_or(|o| {
                            // FAT keeps time in steps of two seconds.
                            let newer = match (e.time, o.time) {
                                (Some(x), Some(y)) => x.duration_since(y).is_ok_and(|d| d > Duration::from_secs(2)),
                                _ => false,
                            };
                            newer || e.size != o.size
                        })
                })
                .collect()
        };
        let m = [mark(&self.panels[0], &self.panels[1]), mark(&self.panels[1], &self.panels[0])];
        for (p, m) in self.panels.iter_mut().zip(&m) {
            p.all.iter_mut().zip(m).for_each(|(e, s)| e.sel = *s);
        }
        if m.iter().flatten().all(|s| !s) {
            self.ask("Compare directories", vec![Item::Text("The files are the same.".into())], &["Ok"], Act::None);
        }
    }

    fn show_plugins(&mut self) {
        // The first directory counts first.
        let mut lines: Vec<String> = plugin::dirs().iter().map(|d| format!("Directory: {}", d.display())).collect();
        lines.push(String::new());
        let head = lines.len();
        for (path, p) in plugin::all() {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            match p {
                Ok(p) => {
                    lines.push(format!("{} ({file})", p.name));
                    let none = String::new();
                    let what = if p.pages == p.views {
                        [("opens", &p.archives), ("shows", &p.views), ("", &none)]
                    } else {
                        [("opens", &p.archives), ("shows the pages of", &p.pages), ("shows the text of", &p.views)]
                    };
                    for (what, masks) in what {
                        if !masks.is_empty() {
                            lines.push(format!("    {what} {masks}"));
                        }
                    }
                }
                Err(e) => {
                    lines.push(format!("{file} cannot be used:"));
                    lines.extend(wrap(&e, 60).into_iter().map(|l| format!("    {l}")));
                }
            }
        }
        if lines.len() == head {
            lines.push("There are no plugins. Copy .wasm files to one of these directories.".into());
        }
        let mut l = ListBox::new("Plugins", lines);
        l.plain = true;
        self.modals.push(Modal::List(l, ListAct::Help));
    }

    fn ask_sync(&mut self) {
        if self.panels.iter().any(|p| p.arc.is_some()) {
            return self.message("Synchronize", NOT_INSIDE);
        }
        let sides = [self.panels[0].base(), self.panels[1].base()];
        let real = |p: &PathBuf| if remote::is(p) { p.clone() } else { p.canonicalize().unwrap_or(p.clone()) };
        let (l, r) = (real(&sides[0]), real(&sides[1]));
        if l.starts_with(&r) || r.starts_with(&l) {
            return self.message("Synchronize", "The two panels must show different directories, and neither can be inside the other.");
        }
        let items = vec![
            Item::Text("Compare the directories of the two panels".into()),
            Item::Text("Files".into()),
            Item::Input(LineEdit::new("*.*")),
            Item::Text(String::new()),
            Item::Check("Subdirectories too".into(), true),
            Item::Check("By content (slower, but time does not matter)".into(), false),
        ];
        self.ask("Synchronize", items, &["Compare", "Cancel"], Act::Compare(sides));
    }

    fn sync_key(&mut self, key: Key) {
        let Some(Modal::Sync(v)) = self.modals.last_mut() else { return };
        match v.key(key) {
            SyncOut::Open => {}
            SyncOut::Close => drop(self.modals.pop()),
            SyncOut::Start => {
                let s = v.sum();
                let n = |s: (u64, u64)| format!("{} files, {} bytes", commas(s.0), commas(s.1));
                if s.copy[0].0 + s.copy[1].0 + s.delete == 0 {
                    return self.message("Synchronize", "There is nothing to do. Give a direction with the left and right arrows.");
                }
                let mut items = vec![
                    Item::Text(format!("To the right: {}", n(s.copy[0]))),
                    Item::Text(format!("To the left: {}", n(s.copy[1]))),
                ];
                if s.delete > 0 {
                    items.push(Item::Text(format!("{} FILES WILL BE DELETED", commas(s.delete))));
                }
                items.push(Item::Text("Do you wish to start?".into()));
                let mut d = Dialog::new("Synchronize", items, &["Start", "Cancel"]);
                if s.delete > 0 {
                    d = d.red();
                    d.key(Key::plain(K::Right));
                }
                self.modals.push(Modal::Dialog(d, Act::SyncStart));
            }
        }
    }

    fn pull_down(&mut self) {
        let it = |label, key, cmd| MenuItem { label, key, checked: false, cmd: Some(cmd) };
        let ck = |label, key, cmd, checked| MenuItem { label, key, checked, cmd: Some(cmd) };
        let sep = || MenuItem { label: "", key: "", checked: false, cmd: None };
        let side = |i: usize| {
            let p = &self.panels[i];
            let m = |label, key, m| ck(label, key, Cmd::PanelMode(i, m), p.mode == m);
            let s = |label, key, s| ck(label, key, Cmd::SortBy(i, s), p.sort == s);
            vec![
                m("Brief", "", Mode::Brief),
                m("Full", "", Mode::Full),
                m("Info", "Ctrl-L", Mode::Info),
                m("Tree", "", Mode::Tree),
                m("Quick view", "Ctrl-Q", Mode::Quick),
                ck("On/Off", if i == 0 { "Ctrl-F1" } else { "Ctrl-F2" }, Cmd::OnOff(i), p.visible),
                sep(),
                s("Name", "Ctrl-F3", Sort::Name),
                s("eXtension", "Ctrl-F4", Sort::Ext),
                s("tiMe", "Ctrl-F5", Sort::Time),
                s("Size", "Ctrl-F6", Sort::Size),
                s("Unsorted", "Ctrl-F7", Sort::None),
                sep(),
                it("Re-read", "Ctrl-R", Cmd::Reread(i)),
                ck("fiLter...", "", Cmd::Filter(i), !p.filter.is_empty()),
                it("Drive...", if i == 0 { "Alt-F1" } else { "Alt-F2" }, Cmd::Drive(i)),
            ]
        };
        let files = vec![
            it("Help", "F1", Cmd::Help),
            it("User menu", "F2", Cmd::UserMenu),
            it("View", "F3", Cmd::View),
            it("Edit", "F4", Cmd::Edit),
            it("heX edit", "Shift-F3", Cmd::Hex),
            it("Copy", "F5", Cmd::Copy),
            it("Rename or move", "F6", Cmd::Move),
            it("reName many files", "Shift-F2", Cmd::Rename),
            it("Make directory", "F7", Cmd::Mkdir),
            it("Delete", "F8", Cmd::Delete),
            it("file Attributes", "", Cmd::Attrs),
            sep(),
            it("comPress", "Alt-F5", Cmd::Pack),
            it("decOmpress", "Alt-F6", Cmd::Unpack),
            it("encrYpted container...", "Ctrl-T", Cmd::Safe),
            sep(),
            it("select Group", "Gray +", Cmd::Select(true)),
            it("deselecT group", "Gray -", Cmd::Select(false)),
            it("Invert selection", "Gray *", Cmd::Invert),
            sep(),
            it("Quit", "F10", Cmd::Quit),
        ];
        let commands = vec![
            it("directory tRee", "Alt-F10", Cmd::Tree),
            it("Find file", "Alt-F7", Cmd::Find),
            it("History", "Alt-F8", Cmd::History),
            it("Lines 25/50", "Alt-F9", Cmd::Lines),
            sep(),
            it("Swap panels", "Ctrl-U", Cmd::Swap),
            it("Panels on/off", "Ctrl-O", Cmd::BothOnOff),
            it("Compare directories", "", Cmd::Compare),
            it("compare files by cOntent", "Shift-F7", Cmd::Diff),
            it("sYnchronize directories", "Ctrl-F8", Cmd::Sync),
            it("Background jobs", "Ctrl-F10", Cmd::Jobs),
            it("mUsic player", "", Cmd::Music),
            it("pluGins", "", Cmd::Plugins),
            it("connecT to SFTP server", "Ctrl-F9", Cmd::Connect),
            sep(),
            it("splIt file", "", Cmd::Split),
            it("joiN files", "", Cmd::Join),
            it("checKsums", "", Cmd::Sums),
            it("Verify checksums", "", Cmd::Verify),
            sep(),
            it("Menu file edit", "", Cmd::MenuEdit),
            it("Extension file edit", "", Cmd::ExtEdit),
        ];
        let c = &self.cfg;
        let options = vec![
            ck("show Hidden files", "", Cmd::Hidden, c.hidden),
            ck("aligned Extensions", "", Cmd::AlignExt, c.align_ext),
            ck("Ins moves down", "", Cmd::InsDown, c.ins_down),
            ck("Key bar", "Ctrl-B", Cmd::KeyBar, c.key_bar),
            ck("Clock", "", Cmd::Clock, c.clock),
            ck(if cfg!(windows) { "delete to Recycle Bin" } else { "delete to Trash" }, "", Cmd::Trash, c.trash),
            sep(),
            it("cOlors", "", Cmd::Colors),
            ck("Auto save setup", "", Cmd::AutoSave, c.auto_save),
            it("Save setup", "Shift-F9", Cmd::SaveSetup),
        ];
        self.modals.push(Modal::Menu(Menu {
            heads: vec!["Left", "Files", "Commands", "Options", "Right"],
            lists: vec![side(0), files, commands, options, side(1)],
            head: if self.active == 0 { 0 } else { 4 },
            cur: 0,
            open: true,
        }));
    }

    // ---------------------------------------------------------------- modal windows

    fn modal_key(&mut self, key: Key) {
        match self.modals.last_mut().unwrap() {
            Modal::Dialog(d, _) => {
                if (key.ctrl && key.k == K::Char('v')) || (key.shift && key.k == K::Ins) {
                    let s = self.clipboard();
                    return self.paste(&s);
                }
                let o = d.key(key);
                self.dialog_out(o);
            }
            Modal::List(l, act) => {
                if matches!(act, ListAct::UserMenu(_)) && key == Key::plain(K::F(4)) {
                    self.modals.pop();
                    return self.exec(Cmd::MenuEdit);
                }
                let o = l.key(key);
                self.list_out(o, key.ctrl);
            }
            Modal::Menu(m) => {
                let o = m.key(key);
                self.menu_out(o);
            }
            Modal::Tree(t) => match key.k {
                K::Esc | K::F(10) => drop(self.modals.pop()),
                K::Enter if !key.ctrl => {
                    let d = t.current().to_path_buf();
                    self.modals.pop();
                    self.chdir(&d);
                }
                _ => drop(t.key(key)),
            },
            Modal::Find(s) => match key.k {
                K::Esc | K::F(10) => match s.find.take() {
                    // The first Esc stops the search, the second closes the window.
                    Some(_) => {}
                    None => drop(self.modals.pop()),
                },
                K::Enter => self.go_found(),
                K::F(3) => {
                    if let Some(h) = s.hits.get(s.list.cur).cloned() {
                        // The viewer opens at the text.
                        let line = h.line.as_ref().map(|l| l.1.chars().take(80).collect());
                        self.needle = if s.query.regex { line } else { Some(s.query.text.clone()) }.filter(|t| !t.is_empty());
                        match h.inside {
                            Some(key) => self.open_from(h.path, key, true, false),
                            None => self.view(&h.path),
                        }
                        self.seek_needle();
                    }
                }
                K::F(5) => self.found_to_panel(),
                _ => drop(s.list.key(key)),
            },
            Modal::Music => {
                let Some(m) = &mut self.music else { return drop(self.modals.pop()) };
                if key.k == K::F(1) {
                    return self.exec(Cmd::Help);
                }
                let out = m.key(key);
                self.cfg.volume = m.volume();
                match out {
                    MusicOut::Open => {}
                    MusicOut::Hide => drop(self.modals.pop()),
                    MusicOut::Stop => {
                        self.modals.pop();
                        self.music = None;
                    }
                }
            }
            Modal::Picture(p) => match key.k {
                K::Esc | K::F(10) | K::F(3) => {
                    let Some(Modal::Picture(p)) = self.modals.pop() else { return };
                    // The cursor goes to the picture seen last.
                    if self.modals.is_empty() && p.temp.is_none() && vfs::parent(&p.path) == Some(self.base()) {
                        if let Some(n) = p.path.file_name().map(OsString::from) {
                            self.cur().goto(&n);
                        }
                    }
                }
                K::F(1) => self.exec(Cmd::Help),
                K::F(4) if p.doc().is_some() => {
                    let (file, shown) = (p.doc().map(|d| d.file.clone()).unwrap_or_default(), p.path.clone());
                    if safe::is(&file) {
                        return self.view_text(&file);
                    }
                    match TempDir::new() {
                        Ok(dir) => self.render(dir, file, shown),
                        Err(e) => self.error(e),
                    }
                }
                K::F(6) if p.doc().is_some() => {
                    let items = vec![Item::Text("Go to page".into()), Item::Input(LineEdit::new(""))];
                    self.ask("Document", items, &["Go", "Cancel"], Act::Page);
                }
                K::F(4) if p.temp.is_none() => {
                    let path = p.path.clone();
                    self.view_inside(&path);
                }
                _ => drop(p.key(key, self.size, self.cell)),
            },
            Modal::View(v) => match key.k {
                K::Esc | K::F(10) | K::F(3) => drop(self.modals.pop()),
                K::F(1) => self.exec(Cmd::Help),
                K::F(7) => {
                    if key.shift && !v.needle.is_empty() {
                        if !v.search() {
                            self.message("Search", "The text was not found.");
                        }
                        return;
                    }
                    let items = vec![Item::Text("Search for the text".into()), Item::Input(LineEdit::new(&v.needle))];
                    self.ask("Search", items, &["Search", "Cancel"], Act::ViewSearch);
                }
                _ => drop(v.key(key)),
            },
            Modal::Edit(e) => {
                if key.k == K::F(1) {
                    return self.exec(Cmd::Help);
                }
                match e.key(key) {
                    EdOut::Open => {}
                    EdOut::Close if e.dirty() => {
                        let items = vec![Item::Text("You've made changes since the last save.".into())];
                        self.ask("Editor", items, &["Save", "Don't save", "Continue editing"], Act::EditLeave);
                    }
                    EdOut::Close => self.edit_close(),
                    EdOut::Save => drop(self.edit_save(false)),
                    EdOut::Search => {
                        let items = vec![Item::Text("Search for the text".into()), Item::Input(LineEdit::new(&e.needle))];
                        self.ask("Search", items, &["Search", "Cancel"], Act::EditSearch);
                    }
                    EdOut::Copy(s) => self.set_clipboard(s),
                    EdOut::Paste => {
                        let s = self.clipboard();
                        self.paste(&s);
                    }
                }
            }
            Modal::Sync(_) => self.sync_key(key),
            Modal::Window(v) => {
                if (key.ctrl && key.k == K::Char('v')) || (key.shift && key.k == K::Ins) {
                    let s = self.clipboard();
                    return self.paste(&s);
                }
                let wish = v.key(key);
                self.grant(wish);
            }
            Modal::Jobs => {
                let o = self.jobs.key(key);
                self.jobs_out(o);
            }
            Modal::Job(w) => {
                match key.k {
                    K::Char('p' | 'P' | ' ') => w.job.hold(!w.job.held()),
                    K::Char('b' | 'B') => self.put_behind(false),
                    _ => {}
                }
                if let (K::Esc | K::F(10), Some(Modal::Job(w))) = (key.k, self.modals.last()) {
                    w.job.stop();
                    // Nobody has to wait for a server that does not answer.
                    if w.job.kind != Kind::Safe && self.visiting.take().is_some() {
                        self.modals.pop();
                    }
                }
            }
            Modal::Reading(r) => {
                if matches!(key.k, K::Esc | K::F(10)) {
                    r.cancel.stop();
                    let (i, again) = (r.panel, r.again);
                    self.modals.pop();
                    if again {
                        let look = self.look();
                        self.panels[i].reload(look);
                    }
                }
            }
        }
    }

    /// Does what a window asked for.
    fn grant(&mut self, w: Wish) {
        match w {
            Wish::Nothing => {}
            Wish::Close => drop(self.modals.pop()),
            Wish::Help => self.exec(Cmd::Help),
            Wish::Message(t, s) => self.message(&t, &s),
            Wish::End(t, s) => {
                self.modals.pop();
                self.message(&t, &s);
            }
            Wish::Ask(q) => {
                let mut items: Vec<Item> = q.text.into_iter().map(Item::Text).collect();
                items.extend(q.input.map(|t| Item::Input(LineEdit::new(&t))));
                self.ask(&q.title, items, q.buttons, Act::Window);
            }
            Wish::Colors(name, own) => {
                self.modals.pop();
                (self.cfg.theme, self.cfg.colors) = (name, own);
                if let Err(e) = self.cfg.save() {
                    self.error(e);
                }
            }
            Wish::Rename(dir, pairs) => {
                self.modals.pop();
                let done = ops::Renamed::default();
                self.renamed = Some((dir.clone(), done.clone()));
                self.push_job(Job::rename(dir, pairs, done));
            }
            Wish::Undo => {
                self.modals.pop();
                if let Some((dir, done)) = self.renamed.take() {
                    let back = done.lock().unwrap().iter().map(|(a, b)| (b.clone(), a.clone())).collect();
                    self.push_job(Job::rename(dir, back, ops::Renamed::default()));
                }
            }
        }
    }

    fn edit_close(&mut self) {
        self.modals.pop();
        if let Some(e) = self.editing.take() {
            if panel::stamp(&e.file) != e.stamp {
                match &e.home {
                    Home::Archive(archive, key) => {
                        let to = Dest { archive: archive.clone(), inner: key.clone(), slash: false };
                        let from = vec![e.file.clone()];
                        self.start_change(Change::Add { from, to, delete: false, replace: true }, false);
                    }
                    Home::Server(p, old) => self.push_job(Job::send_back(e.file.clone(), p.clone(), *old)),
                }
                self.saving = Some(e);
            }
            return;
        }
        self.reload_panels();
        self.peek = None;
    }

    fn edit_save(&mut self, force: bool) -> bool {
        let Some(Modal::Edit(e)) = self.modals.last_mut() else { return false };
        if !force && e.changed_on_disk() {
            let items = vec![
                Item::Text("Another program has changed this file on the disk.".into()),
                Item::Text("Do you wish to write over it?".into()),
            ];
            self.modals.push(Modal::Dialog(
                Dialog::new("Save", items, &["Overwrite", "Cancel"]).red(),
                Act::EditOverwrite,
            ));
            return false;
        }
        match e.save() {
            Ok(()) => true,
            Err(x) => {
                self.error(x);
                false
            }
        }
    }

    fn go_found(&mut self) {
        let Some(Modal::Find(s)) = self.modals.last() else { return };
        let Some(h) = s.hits.get(s.list.cur).cloned() else { return };
        self.modals.pop();
        self.go_file(&h.path);
        if h.inside.is_some() {
            self.deep = h.inside;
            self.read_archive(self.active, h.path, false);
        }
    }

    /// The directory of a file, with the cursor on it.
    fn go_file(&mut self, p: &Path) {
        if let (Some(d), Some(n)) = (p.parent(), p.file_name()) {
            if !self.panels[self.active].is_list() {
                self.panels[self.active].mode = self.panels[self.active].list_mode;
            }
            self.chdir(d);
            self.cur().goto(&n.to_os_string());
        }
    }

    /// The files found become the contents of the active panel.
    fn found_to_panel(&mut self) {
        let Some(Modal::Find(s)) = self.modals.last() else { return };
        let mut seen = HashSet::new();
        let paths: Vec<PathBuf> = s.hits.iter().filter_map(|h| h.path.strip_prefix(&s.root).ok()).filter(|p| seen.insert(*p)).map(PathBuf::from).collect();
        if paths.is_empty() {
            return;
        }
        let what = [&s.query.mask, &s.query.text].into_iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" ");
        let found = FoundView { title: format!("Found: {what}"), paths };
        let (root, look) = (s.root.clone(), self.look());
        self.modals.pop();
        let p = self.cur();
        if !p.is_list() {
            p.mode = p.list_mode;
        }
        p.show_found(root, found, look);
        p.step(1);
        self.peek = None;
    }

    fn seek_needle(&mut self) {
        if let Some(Modal::View(v)) = self.modals.last_mut() {
            if let Some(n) = self.needle.take() {
                v.needle = n;
                v.search();
            }
        }
    }

    fn menu_out(&mut self, o: MenuOut<Cmd>) {
        match o {
            MenuOut::Open => {}
            MenuOut::Close => drop(self.modals.pop()),
            MenuOut::Run(c) => {
                self.modals.pop();
                self.exec(c);
            }
        }
    }

    fn list_out(&mut self, o: Out, ctrl: bool) {
        if o == Out::Open {
            return;
        }
        let Some(Modal::List(l, act)) = self.modals.pop() else { return };
        let Out::Pick(i) = o else { return };
        match act {
            ListAct::Help => {}
            ListAct::Drive(p, paths) => self.go_drive(p, paths[i].clone()),
            ListAct::Containers(p, files) => match i.checked_sub(files.len()) {
                None => self.enter_safe(p, SafeTask::Open(files[i].clone())),
                Some(0) => self.ask_container(p),
                Some(_) => self.new_container(p),
            },
            ListAct::Safe(n, acts) => self.safe_do(n, acts[i]),
            ListAct::SafeKeys(n, slots) => self.push_job(Job::safe(SafeTask::RemoveKey(n, slots[i]), self.active, ops::Arrivals::default())),
            ListAct::Servers(p) if i + 1 == l.items.len() => self.ask_server(p),
            ListAct::Servers(p) => self.go_server(p, &l.items[i]),
            // Ctrl-Enter only copies the command to the command line.
            ListAct::History if ctrl => self.line.set(&l.items[i]),
            ListAct::History => self.run(&l.items[i].clone()),
            ListAct::UserMenu(v) => self.run_macros(&v[i].commands),
        }
    }

    fn start_change(&mut self, c: Change, newer_only: bool) {
        self.push_job(Job::change(c, newer_only));
    }

    fn start_transfer(&mut self, kind: Kind, s: Source, text: &str, newer_only: bool) {
        let text = text.trim();
        if text.is_empty() {
            return self.error("No target was given");
        }
        let delete = kind == Kind::Move;
        let far = ops::resolve(&s.dir, text);
        let slash = text.ends_with('/') || (cfg!(windows) && text.ends_with('\\'));
        if remote::is(&far) {
            if s.names.len() == 1 && delete && vfs::parent(&far).as_ref() == Some(&s.dir) {
                self.land = far.file_name().map(OsString::from);
            }
            return self.push_job(match s.packed {
                Some((archive, keys)) => Job::unpack_far(archive, keys, s.names, (far, slash), newer_only, delete),
                None => Job::far(kind, s.dir, s.names, far, slash, newer_only),
            });
        }
        if remote::is(&s.dir) {
            let from = s.names.iter().map(|n| vfs::join(&s.dir, n)).collect();
            return self.push_job(match ops::archive_target(&s.dir, text) {
                Some(to) => Job::add_far(from, to, delete, newer_only),
                None => Job::far(kind, s.dir, s.names, far, slash, newer_only),
            });
        }
        if let Some(to) = ops::archive_target(&s.dir, text) {
            // After renaming in place the cursor follows the new name.
            if let ([_], true, false) = (&s.names[..], delete, to.slash) {
                self.land = to.inner.rsplit('/').next().map(OsString::from);
            }
            let from = s.names.iter().map(|n| s.dir.join(n)).collect();
            return self.start_change(
                match s.packed {
                    Some((archive, keys)) => Change::Shift { archive, keys, to, delete },
                    None => Change::Add { from, to, delete, replace: false },
                },
                newer_only,
            );
        }
        let items = match ops::plan(&s.dir, &s.names, text) {
            Ok(i) => i,
            Err(e) => return self.error(e),
        };
        let job = match s.packed {
            Some((archive, keys)) => {
                let picks = keys.into_iter().zip(items).map(|(k, i)| (k, i.1)).collect();
                Job::extract(archive, picks, newer_only, delete)
            }
            None => {
                if let ([(_, dst)], true) = (&items[..], delete) {
                    if dst.parent() == Some(&s.dir) {
                        self.land = dst.file_name().map(OsString::from);
                    }
                }
                Job::start(kind, items, newer_only)
            }
        };
        self.push_job(job);
    }

    fn dialog_out(&mut self, o: Out) {
        if o == Out::Open {
            return;
        }
        let Some(Modal::Dialog(d, act)) = self.modals.pop() else { return };
        // In every dialog of this program a button named Cancel or No is the last one.
        let last = d.buttons.len() - 1;
        let pick = match o {
            Out::Pick(i) if !(i == last && matches!(&d.buttons[i][..], "Cancel" | "No")) => Some(i),
            _ => None,
        };
        if let Act::Job(answers) = act {
            let a = pick.map_or(Answer::Cancel, |i| answers[i]);
            if let Some(j) = self.job() {
                if a == Answer::Cancel { j.stop() } else { let _ = j.answers.send(a); }
            }
            return;
        }
        if let Act::Prompt(reply, n) = act {
            let ok = pick == Some(0);
            if ok {
                reply.set((0..n).map(|i| d.input(i)).collect());
            }
            if let Some(j) = self.job() {
                if ok { let _ = j.answers.send(Answer::Yes); } else { j.stop() }
            }
            return;
        }
        if let Act::Password(path) = act {
            if pick == Some(0) {
                secret::set(&path, secret::secret(d.input(0)));
                self.unlocked.push(path);
            }
            if let Some(j) = self.job() {
                match pick {
                    None => j.stop(),
                    Some(i) => {
                        let _ = j.answers.send(if i == 0 { Answer::Yes } else { Answer::Skip });
                    }
                }
            }
            return;
        }
        if let (Act::Unlock(panel, _, true), None) = (&act, pick) {
            let look = self.look();
            return self.panels[*panel].reload(look);
        }
        if let Act::Window = act {
            if let Some(Modal::Window(w)) = self.modals.last_mut() {
                let wish = w.answer(pick, d.input(0));
                self.grant(wish);
            }
            return;
        }
        let Some(pick) = pick else { return };
        let text = d.input(0);
        let look = self.look();
        match act {
            Act::None | Act::Window | Act::Job(_) | Act::Password(_) | Act::Prompt(..) => {}
            Act::Compare(sides) => {
                let mask = text.trim();
                let mask = if matches!(mask, "" | "*.*") { "*" } else { mask }.into();
                let rules = ops::Rules { mask, deep: d.check(0), content: d.check(1) };
                let rows = ops::Rows::default();
                self.comparing = Some((rows.clone(), sides.clone()));
                self.push_job(Job::compare(sides, rules, rows));
            }
            Act::SyncStart => {
                if let Some(Modal::Sync(v)) = self.modals.pop() {
                    self.push_job(Job::sync(v.rows, self.cfg.trash));
                }
            }
            Act::Connect(i) => self.go_server(i, &text),
            Act::Container(i) => self.open_container(i, &text),
            Act::Unlock(panel, path, again) => {
                secret::set(&path, secret::secret(text));
                self.unlocked.push(path.clone());
                self.read_archive(panel, path, again);
            }
            Act::Quit => self.quit(),
            Act::Transfer(kind, source) => {
                self.start_transfer(kind, source, &text, d.check(0));
                if pick == 1 {
                    self.put_behind(true);
                }
            }
            Act::Remove(archive, keys) => self.start_change(Change::Remove(archive, keys), false),
            Act::Delete(dir, names) if d.check(0) => {
                self.push_job(Job::trash(names.iter().map(|n| dir.join(n)).collect()));
            }
            Act::Attrs(dir, names, old, time) => self.start_attrs(&d, dir, names, old, time),
            Act::Split(p) => match (ops::parse_size(&text), d.input(1).trim()) {
                (None, _) => self.error("The size must look like 1.44M, 650M or 4G"),
                (_, "") => self.error("No target was given"),
                (Some(n), to) => {
                    let to = ops::resolve(&self.cwd(), to);
                    if remote::is(&to) {
                        return self.error(FIRST_HERE);
                    }
                    self.push_job(Job::split(p, to, n));
                }
            },
            Act::Join(p) => {
                if text.trim().is_empty() {
                    return self.error("No target was given");
                }
                let to = ops::resolve(&self.cwd(), text.trim());
                if remote::is(&to) {
                    return self.error(FIRST_HERE);
                }
                self.push_job(Job::join(p, to));
            }
            Act::Sums(dir, names) => {
                if ops::Hash::of_name(text.trim()).is_none() {
                    return self.error("The name must end in .sha256, .sha512, .b3, .sha1, .md5 or .sfv");
                }
                let to = ops::resolve(&dir, text.trim());
                if remote::is(&to) {
                    return self.error(FIRST_HERE);
                }
                self.push_job(Job::sums(names.iter().map(|n| dir.join(n)).collect(), to));
            }
            Act::Delete(dir, names) => {
                let items = names.iter().map(|n| (vfs::join(&dir, n), PathBuf::new())).collect();
                self.push_job(Job::start(Kind::Delete, items, false));
            }
            Act::Pack(dir, names) => {
                let text = text.trim();
                if text.is_empty() {
                    return self.error("No archive name was given");
                }
                let mut dst = ops::resolve(&dir, text);
                if remote::is(&dst) {
                    return self.error(FIRST_HERE);
                }
                let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if text.ends_with(['/', '\\']) || dst.is_dir() {
                    return self.error("This is a directory; an archive name is needed");
                }
                if ops::Format::of_name(&name).is_none() {
                    // Without an extension it is a ZIP; an unknown one would be misleading.
                    if name.contains('.') {
                        return self.error("The archive name must end in .zip, .7z, .tar.gz, .tgz or .tar");
                    }
                    dst.set_file_name(format!("{name}.zip"));
                }
                let key = d.input(1);
                if key != d.input(2) {
                    return self.error("The two passwords are not the same");
                }
                let key = (!key.is_empty()).then(|| secret::secret(key));
                if key.is_some() && !matches!(ops::Format::of_name(&dst.to_string_lossy()), Some(ops::Format::Zip | ops::Format::SevenZ)) {
                    return self.error("Only zip and 7z archives can have a password");
                }
                self.push_job(Job::pack(names.iter().map(|n| dir.join(n)).collect(), dst, key));
            }
            Act::Unpack(dir, names) => {
                if text.trim().is_empty() {
                    return self.error("No target was given");
                }
                let to = ops::resolve(&dir, text.trim());
                if remote::is(&to) {
                    return self.error(FIRST_HERE);
                }
                let items = names.iter().map(|n| {
                    let own = d.check(0);
                    let base = ops::base_name(&n.to_string_lossy()).to_string();
                    (dir.join(n), if own { to.join(base) } else { to.clone() })
                });
                self.push_job(Job::start(Kind::Unpack, items.collect(), false));
            }
            Act::Mkdir => {
                let name = text.trim();
                if name.is_empty() {
                    return;
                }
                if self.cur().arc.is_some() {
                    return match ops::archive_target(&self.panels[self.active].location(), name) {
                        Some(to) => {
                            self.land = to.inner.split('/').next_back().map(OsString::from);
                            self.start_change(Change::Mkdir(to.archive, to.inner), false);
                        }
                        None => self.error("This place is outside the archive"),
                    };
                }
                if let Some(p) = remote::typed(&self.base(), name) {
                    self.land = name.split('/').next().map(OsString::from);
                    return self.push_job(Job::make_dir(p));
                }
                let p = platform::normalize(&self.cwd().join(name));
                if p.exists() {
                    return self.error("A file or directory with this name already exists");
                }
                if let Err(e) = std::fs::create_dir_all(&p) {
                    return self.error(e);
                }
                self.reload_panels();
                let dir = self.cwd();
                if let Some(c) = p.strip_prefix(&dir).ok().and_then(|r| r.components().next()) {
                    self.cur().goto(&c.as_os_str().to_os_string());
                }
            }
            Act::EditNew => {
                if self.cur().arc.is_some() || self.on_server() {
                    let name = text.trim().replace(std::path::MAIN_SEPARATOR, "/");
                    if name.split('/').any(|p| p.is_empty() || p == "..") {
                        return self.error("This name cannot be used");
                    }
                    self.open_inside(&name, true);
                } else if !text.trim().is_empty() {
                    let p = platform::normalize(&self.cwd().join(text.trim()));
                    self.edit(&p);
                }
            }
            Act::Select(on) => self.cur().select(&text, on),
            Act::Filter(i) => {
                let t = text.trim();
                self.panels[i].filter = if matches!(t, "*" | "*.*") { String::new() } else { t.into() };
                self.panels[i].reload(look);
            }
            Act::Find => {
                let root = if d.check(0) { platform::root(&self.cwd()) } else { self.cwd() };
                let list = ListBox::new("Find File", vec![]);
                let [_, case, words, regex, inside] = [0, 1, 2, 3, 4].map(|i| d.check(i));
                self.query = Query { mask: text, text: d.input(1), case, words, regex, inside };
                match Find::start(root.clone(), self.query.clone()) {
                    Ok(f) => {
                        let query = self.query.clone();
                        self.modals.push(Modal::Find(Search { find: Some(f), root, query, hits: vec![], unread: 0, list }));
                    }
                    Err(e) => self.error(e),
                }
            }
            Act::Page => {
                if let (Some(Modal::Picture(p)), Ok(n)) = (self.modals.last_mut(), text.trim().parse::<usize>()) {
                    p.turn_to(n.saturating_sub(1), 0.0);
                }
            }
            Act::ViewSearch => {
                if let Some(Modal::View(v)) = self.modals.last_mut() {
                    v.needle = text;
                    if !v.search() {
                        self.message("Search", "The text was not found.");
                    }
                }
            }
            Act::EditSearch => {
                if let Some(Modal::Edit(e)) = self.modals.last_mut() {
                    e.needle = text;
                    if !e.search() {
                        self.message("Search", "The text was not found.");
                    }
                }
            }
            Act::EditLeave => match pick {
                0 => {
                    if self.edit_save(false) {
                        self.edit_close();
                    }
                }
                1 => self.edit_close(),
                _ => {}
            },
            Act::EditOverwrite => drop(self.edit_save(true)),
            Act::Drive(i, paths) => self.go_drive(i, paths[pick].clone()),
        }
    }

    // ---------------------------------------------------------------- mouse

    fn double(&mut self, x: i32, y: i32) -> bool {
        let now = Instant::now();
        let hit = self
            .last_click
            .is_some_and(|(t, a, b)| (a - x).abs() <= 1 && b == y && now - t < Duration::from_millis(450));
        self.last_click = if hit { None } else { Some((now, x, y)) };
        hit
    }

    fn mouse(&mut self, m: Mouse, x: i32, y: i32) {
        if self.console.running() {
            return;
        }
        let (w, h) = self.size;
        let bar = self.key_bar_shown() && y == h - 1;
        let is_text = self.modals.last().is_none_or(full);
        if bar && m == Mouse::Left && is_text {
            let n = (0..10).rev().find(|i| x >= w * i / 10).unwrap_or(0) as u8 + 1;
            let (c, a, s) = self.mods;
            return self.key(Key::new(K::F(n), c, a, s));
        }
        if !self.modals.is_empty() {
            return self.modal_mouse(m, x, y);
        }
        self.quick = None;
        if m == Mouse::Up {
            self.drag_select = None;
            return;
        }
        if y == 0 && m == Mouse::Left {
            if let Some((s, _)) = self.jobs.mark() {
                if (w - 7 - width(&s)..w - 7).contains(&x) {
                    return self.modals.push(Modal::Jobs);
                }
            }
            self.pull_down();
            return self.modal_mouse(m, x, y);
        }
        let i = (x >= w / 2) as usize;
        if self.hidden_both || !self.panels[i].visible {
            match m {
                Mouse::WheelUp => self.console.scroll += 3,
                Mouse::WheelDown => self.console.scroll = self.console.scroll.saturating_sub(3),
                _ => {}
            }
            return;
        }
        if self.panels[i].mode == Mode::Info {
            if m == Mouse::Left {
                self.active = i;
                if self.info_button.has(x, y) {
                    self.edit_dirinfo(1 - i);
                }
            }
            return;
        }
        match m {
            Mouse::WheelUp | Mouse::WheelDown => {
                let up = m == Mouse::WheelUp;
                let k = Key::plain(if up { K::Up } else { K::Down });
                match self.panels[i].mode {
                    Mode::Quick => {
                        if let Some(p) = &mut self.peek {
                            p.wheel(up);
                        }
                    }
                    Mode::Tree => {
                        if let Some(t) = &mut self.trees[i] {
                            (0..3).for_each(|_| { t.key(k); });
                        }
                    }
                    _ => self.panels[i].step(if up { -3 } else { 3 }),
                }
            }
            Mouse::Left | Mouse::Right => {
                if self.panels[i].mode == Mode::Quick && self.peek.as_ref().is_some_and(|p| p.hit(x, y)) {
                    self.play_peek();
                    return;
                }
                let double = m == Mouse::Left && self.double(x, y);
                self.active = i;
                if self.panels[i].mode == Mode::Tree {
                    if self.trees[i].as_mut().is_some_and(|t| t.click(x, y)) && double {
                        self.panel_key(Key::plain(K::Enter));
                    }
                } else if let Some(n) = self.panels[i].hit(x, y) {
                    self.panels[i].cur = n;
                    if m == Mouse::Right {
                        self.panels[i].toggle(n);
                        self.drag_select = Some(n);
                    } else if double {
                        self.enter();
                    }
                }
            }
            Mouse::Drag => {
                let Some(n) = self.panels[i].hit(x, y).filter(|_| i == self.active) else { return };
                self.panels[i].cur = n;
                // Dragging with the right button goes on selecting.
                if self.drag_select.is_some_and(|d| d != n) {
                    self.panels[i].toggle(n);
                    self.drag_select = Some(n);
                }
            }
            Mouse::Up => {}
        }
    }

    fn modal_mouse(&mut self, m: Mouse, x: i32, y: i32) {
        let w = self.size.0;
        match self.modals.last_mut().unwrap() {
            Modal::Dialog(d, _) => {
                let o = d.mouse(m, x, y);
                self.dialog_out(o);
            }
            Modal::List(l, _) => {
                let o = l.mouse(m, x, y);
                self.list_out(o, false);
            }
            Modal::Menu(l) => {
                let o = l.mouse(m, x, y, w);
                self.menu_out(o);
            }
            Modal::Tree(t) => match m {
                Mouse::WheelUp => drop(t.key(Key::plain(K::Up))),
                Mouse::WheelDown => drop(t.key(Key::plain(K::Down))),
                Mouse::Left if t.click(x, y) && self.double(x, y) => self.modal_key(Key::plain(K::Enter)),
                _ => {}
            },
            Modal::Find(s) => {
                if let Out::Pick(i) = s.list.mouse(m, x, y) {
                    s.list.cur = i;
                    if self.double(x, y) {
                        self.go_found();
                    }
                }
            }
            Modal::Music => {
                if let Some(p) = &mut self.music {
                    match m {
                        Mouse::WheelUp => p.louder(5),
                        Mouse::WheelDown => p.louder(-5),
                        Mouse::Left => p.click(x, y, self.size),
                        _ => {}
                    }
                    self.cfg.volume = p.volume();
                }
            }
            Modal::Picture(p) => match m {
                Mouse::WheelUp => p.wheel(true, self.size, self.cell),
                Mouse::WheelDown => p.wheel(false, self.size, self.cell),
                _ => {}
            },
            Modal::View(v) => match m {
                Mouse::WheelUp => (0..3).for_each(|_| { v.key(Key::plain(K::Up)); }),
                Mouse::WheelDown => (0..3).for_each(|_| { v.key(Key::plain(K::Down)); }),
                _ => {}
            },
            Modal::Edit(e) => e.mouse(m, x, y),
            Modal::Sync(v) => v.mouse(m, x, y),
            Modal::Window(v) => {
                let wish = v.mouse(m, x, y);
                self.grant(wish);
            }
            Modal::Jobs => {
                let o = self.jobs.mouse(m, x, y);
                self.jobs_out(o);
            }
            Modal::Job(..) | Modal::Reading(_) => {}
        }
    }

    // ---------------------------------------------------------------- drawing

    fn key_bar_shown(&self) -> bool {
        self.cfg.key_bar || self.modals.last().is_some_and(full)
    }

    pub fn draw(&mut self, w: i32, h: i32) -> Buf {
        self.size = (w, h);
        let mut b = Buf::new(w, h);
        let shown = self.modals.iter().find_map(|m| if let Modal::Window(v) = m { v.colors() } else { None });
        b.colors = shown.unwrap_or_else(|| theme::colors(&self.cfg.theme, &self.cfg.colors));
        // Very short commands do not make the panels flicker.
        if self.console.running() && self.run_since.is_some_and(|t| t.elapsed() > Duration::from_millis(120)) {
            self.console.draw_running(&mut b);
            return b;
        }
        let full = self.modals.iter().rposition(full);
        if full.is_none() {
            self.draw_main(&mut b);
        }
        let mut modals = std::mem::take(&mut self.modals);
        for m in &mut modals[full.unwrap_or(0)..] {
            self.draw_modal(&mut b, m);
        }
        self.modals = modals;
        b
    }

    fn draw_main(&mut self, b: &mut Buf) {
        let (w, h) = (b.w, b.h);
        let bar = self.cfg.key_bar as i32;
        let line_y = h - 1 - bar;
        self.console.draw_log(b, line_y);
        let look = self.look();
        let half = w / 2;
        let areas = [Rect::new(0, 0, half, line_y), Rect::new(half, 0, w - half, line_y)];
        if !self.hidden_both && line_y >= 8 && w >= 30 {
            for (i, a) in areas.iter().enumerate() {
                if !self.panels[i].visible {
                    continue;
                }
                match self.panels[i].mode {
                    Mode::Brief | Mode::Full => {
                        let on = i == self.active;
                        self.panels[i].draw(b, *a, on, look);
                    }
                    Mode::Info => self.draw_info(b, *a, 1 - i),
                    Mode::Quick => self.draw_peek(b, *a, i),
                    Mode::Tree => {
                        let dir = self.panels[1 - i].dir.clone();
                        let hidden = self.cfg.hidden;
                        let t = self.trees[i].get_or_insert_with(|| Tree::new(&dir, hidden));
                        self::panel_box(b, *a, "Tree", i == self.active);
                        t.draw(b, Rect::new(a.x + 1, a.y + 1, a.w - 2, a.h - 4), 0x1B, i == self.active);
                        let p = cut_left(&t.current().to_string_lossy(), a.w - 2);
                        b.text(a.x + 1, a.y + a.h - 2, a.w - 2, &p, 0x1B);
                    }
                }
            }
            if self.cfg.clock && self.panels[1].visible {
                let t = chrono::Local::now().format("%H:%M").to_string();
                b.text(w - 5, 0, 5, &t, 0x30);
                if self.music.is_some() {
                    b.text(w - 7, 0, 2, "♪ ", 0x30);
                }
            }
            if let Some((s, asks)) = self.jobs.mark() {
                b.text(w - 7 - width(&s), 0, width(&s), &s, if asks { 0x4F } else { 0x30 });
            }
        }
        let p = self.prompt();
        let pw = width(&p);
        b.fill(Rect::new(0, line_y, w, 1), ' ', 7);
        b.text(0, line_y, w, &p, 7);
        self.line.draw(b, pw, line_y, w - pw, 7, ' ', true);
        if let Some(s) = &self.quick {
            let a = areas[self.active];
            let r = Rect::new(a.x + 8.min(a.w / 4), a.y + a.h - 2, 26.min(a.w - 4), 3);
            b.fill(r, ' ', 0x30);
            b.frame(r, false, 0x30);
            b.text(r.x + 2, r.y + 1, r.w - 3, &format!("Search: {}", cut_left(s, r.w - 13)), 0x30);
            b.cursor = Some((r.x + 10 + width(s).min(r.w - 13), r.y + 1));
        }
        if bar == 1 {
            let labels = match self.mods {
                (true, false, _) => ["Left", "Right", "Name", "Extens", "Time", "Size", "Unsort", "Sync", "SFTP", "Jobs"],
                // Windows itself closes the window on Alt-F4.
                (false, true, _) => [
                    "Left",
                    "Right",
                    "View..",
                    if cfg!(windows) { "" } else { "Edit.." },
                    "Comp",
                    "DeComp",
                    "Find",
                    "Histry",
                    "Lines",
                    "Tree",
                ],
                (false, false, true) => ["", "Names", "Hex", "Edit..", "Copy..", "RenMov..", "Diff", "Wipe", "Save", ""],
                _ => ["Help", "Menu", "View", "Edit", "Copy", "RenMov", "Mkdir", "Delete", "PullDn", "Quit"],
            };
            key_bar(b, &labels);
        }
    }

    fn draw_info(&mut self, b: &mut Buf, a: Rect, src: usize) {
        panel_box(b, a, "Info", self.active != src);
        let p = &self.panels[src];
        let inner = a.w - 2;
        let mut y = a.y + 1;
        let bottom = a.y + a.h - 1;
        let mut put = |b: &mut Buf, parts: &[(&str, u8)]| {
            let w: i32 = parts.iter().map(|p| width(p.0)).sum();
            let mut x = a.x + 1 + ((inner - w) / 2).max(0);
            if y < bottom {
                for (s, at) in parts {
                    x += b.text(x, y, a.x + a.w - 1 - x, s, *at);
                }
            }
            y += 1;
        };
        put(b, &[(&format!("{NAME}, Version {VERSION}"), 0x1B)]);
        put(b, &[]);
        let far = p.remote.as_ref().and_then(|r| remote::split(&r.dir));
        if let Some((host, _)) = &far {
            let space = self.safe_of(src).and_then(|n| safe::space(&n));
            put(b, &[(if space.is_some() { "Encrypted container " } else { "SFTP server " }, 0x1B), (host, 0x1E)]);
            if let Some((used, waste)) = space {
                put(b, &[(&commas(used), 0x1E), (" bytes used, ", 0x1B), (&commas(waste), 0x1E), (" of deleted files", 0x1B)]);
            }
        }
        let root = platform::root(&p.dir);
        let drive = root.to_string_lossy().trim_end_matches('\\').to_string();
        if let Some(d) = platform::disk(&p.dir).filter(|_| far.is_none()) {
            put(b, &[(&commas(d.total), 0x1E), (&format!(" total bytes on drive {drive}"), 0x1B)]);
            put(b, &[(&commas(d.free), 0x1E), (&format!(" bytes free on drive {drive}"), 0x1B)]);
        }
        let files: Vec<&Entry> = p.all.iter().filter(|e| !e.dir).collect();
        let bytes: u64 = files.iter().map(|e| e.size).sum();
        put(b, &[(&commas(files.len() as u64), 0x1E), (" files use ", 0x1B), (&commas(bytes), 0x1E), (" bytes in", 0x1B)]);
        put(b, &[(&cut_left(&p.location().to_string_lossy(), inner - 2), 0x1B)]);
        put(b, &[]);
        if let Some(l) = platform::label(&p.dir).filter(|_| far.is_none()) {
            put(b, &[("Volume label: ", 0x1B), (&l, 0x1E)]);
        }
        // The text of the "dirinfo" file belongs to the directory, as in the original.
        let there = p.all.iter().any(|e| !e.dir && e.name.eq_ignore_ascii_case(DIRINFO));
        let mut info = None;
        if p.arc.is_none() && !(far.is_some() && self.safe_of(src).is_none()) {
            let mut d = vec![];
            let r = vfs::source(&p.location().join(DIRINFO)).and_then(|(f, _)| std::io::Read::read_to_end(&mut std::io::Read::take(f, 65536), &mut d));
            info = r.ok().map(|_| crate::text::text(&d));
        }
        for x in a.x + 1..a.x + a.w - 1 {
            b.put(x, y, '─', 0x1B);
        }
        y += 1;
        let label = if there || info.is_some() { " Edit dirinfo " } else { " Create dirinfo " };
        let text = match info {
            Some(d) => d,
            None if there => "There is a 'dirinfo' file in this directory".into(),
            None => "No 'dirinfo' file in this directory".into(),
        };
        for l in text.lines().take((bottom - 1 - y).max(0) as usize) {
            b.text(a.x + 2, y, inner - 2, l, 0x1B);
            y += 1;
        }
        self.info_button = Rect::new(a.x + 2, bottom - 1, width(label).min(inner - 2), 1);
        b.text(a.x + 2, bottom - 1, inner - 2, label, 0x30);
        let key = if self.active == src { "Tab, F4" } else { "F4" };
        b.text(a.x + 4 + width(label), bottom - 1, inner - 4 - width(label), key, 0x1B);
    }

    fn draw_peek(&mut self, b: &mut Buf, a: Rect, i: usize) {
        let p = &self.panels[1 - i];
        let e = p.current().filter(|_| p.is_list());
        let path = e.map(|e| p.location().join(&e.os));
        if self.peek.as_ref().is_none_or(|x| x.path != path) {
            let source = match (&path, e) {
                (Some(_), Some(e)) if e.name == ".." => peek::Source::Note("The directory above"),
                (Some(_), Some(e)) if p.arc.is_some() || p.remote.is_some() => {
                    if e.dir {
                        peek::Source::Note("Directory")
                    } else if let Some(a) = &p.arc {
                        peek::Source::Inside(a.path.clone(), a.key(&e.name), e.size)
                    } else if safe::is(&p.base()) {
                        peek::Source::Safe(vfs::join(&p.base(), &e.os))
                    } else {
                        peek::Source::Far(vfs::join(&p.base(), &e.os), e.size)
                    }
                }
                (Some(x), _) => peek::Source::Here(x.clone()),
                _ => peek::Source::Note(""),
            };
            self.peek = Some(Peek::new(path.clone(), source));
        }
        panel_box(b, a, "Quick view", i == self.active);
        let r = Rect::new(a.x + 1, a.y + 1, a.w - 2, a.h - 4);
        self.peek_music();
        if let Some(p) = &mut self.peek {
            p.draw(b, r, self.cell);
        }
        if let Some(n) = path.as_ref().and_then(|p| p.file_name()) {
            b.text(r.x, a.y + a.h - 2, r.w, &cut(&n.to_string_lossy(), r.w), 0x1B);
        }
    }

    fn draw_modal(&mut self, b: &mut Buf, m: &mut Modal) {
        let (w, h) = (b.w, b.h);
        match m {
            Modal::Dialog(d, _) => d.draw(b),
            Modal::List(l, ListAct::Help) => {
                let hw = 78.min(w);
                l.draw(b, Some(Rect::centered(hw, (h - 4).max(5), w, h - 1)));
            }
            Modal::List(l, act) => {
                l.draw(b, None);
                if matches!(act, ListAct::UserMenu(_)) && self.cfg.key_bar {
                    key_bar(b, &["", "", "", "Edit", "", "", "", "", "", "Quit"]);
                }
            }
            Modal::Menu(m) => m.draw(b),
            Modal::Sync(v) => v.draw(b),
            Modal::Window(v) => v.draw(b),
            Modal::Tree(t) => {
                let r = Rect::centered((w - 16).clamp(30.min(w), 70), (h - 6).max(8), w, h - 1);
                b.shadow(r);
                b.fill(r, ' ', 0x30);
                b.frame(r, true, 0x30);
                b.text(r.x + r.w / 2 - 5, r.y, r.w, " Directory ", 0x30);
                t.draw(b, Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 4), 0x30, false);
                for x in r.x + 1..r.x + r.w - 1 {
                    b.put(x, r.y + r.h - 3, '─', 0x30);
                }
                let s = format!("Speed search: {}", t.search);
                b.text(r.x + 2, r.y + r.h - 2, r.w - 4, &s, 0x30);
                b.cursor = Some((r.x + 2 + width(&s), r.y + r.h - 2));
            }
            Modal::Find(s) => {
                let r = Rect::centered((w - 8).max(30.min(w)), (h - 6).max(8), w, h - 1);
                s.list.title = match &s.find {
                    Some(_) => format!("Searching... {} found", s.hits.len()),
                    None if s.unread > 0 => format!("{} files found, {} could not be read", s.hits.len(), s.unread),
                    None => format!("{} files found", s.hits.len()),
                };
                s.list.draw(b, Some(r));
                if let Some(f) = &s.find {
                    let now = cut_left(&f.now.lock().unwrap(), r.w - 6);
                    b.text(r.x + 2, r.y + r.h - 1, r.w - 4, &format!(" {now} "), 0x30);
                }
                if self.cfg.key_bar {
                    key_bar(b, &["", "", "View", "", "Panel", "", "", "", "", "Quit"]);
                }
            }
            Modal::Picture(p) => p.draw(b, self.cell),
            Modal::Music => {
                if let Some(m) = &mut self.music {
                    m.draw(b);
                }
            }
            Modal::View(v) => {
                v.draw(b, Rect::new(0, 1, w, h - 2), 0x1B);
                let status = v.status();
                title_line(b, "View: ", &v.path.to_string_lossy(), &status);
                key_bar(
                    b,
                    &[
                        "Help",
                        if v.wrap { "Unwrap" } else { "Wrap" },
                        "Quit",
                        if v.hex { "Text" } else { "Hex" },
                        v.color_key(),
                        "",
                        "Search",
                        "Encode",
                        "",
                        "Quit",
                    ],
                );
                b.cursor = None;
            }
            Modal::Edit(e) => {
                e.draw(b, Rect::new(0, 1, w, h - 2), 0x1B);
                let star = if e.dirty() { "*" } else { "" };
                let path = e.shown.as_ref().unwrap_or(&e.path).display().to_string();
                title_line(b, "Edit: ", &(path + star), &e.status());
                key_bar(b, &["Help", "Save", "Mark", "", "Copy", "Cut", "Search", "Delete", "", "Quit"]);
            }
            Modal::Reading(r) => {
                b.cursor = None;
                if r.since.elapsed() < Duration::from_millis(200) {
                    return;
                }
                let a = Rect::centered(60.min(w), 7, w, h - 2);
                b.shadow(a);
                b.fill(a, ' ', 0x70);
                b.frame(Rect::new(a.x + 1, a.y, a.w - 2, a.h), true, 0x70);
                b.text(a.x + 4, a.y + 2, a.w - 8, "Reading the archive", 0x70);
                b.text(a.x + 4, a.y + 3, a.w - 8, &cut_left(&r.path.to_string_lossy(), a.w - 8), 0x70);
                b.text(a.x + a.w / 2 - 5, a.y + a.h - 2, 20, "Esc: stop", 0x70);
            }
            Modal::Jobs => self.jobs.draw(b),
            Modal::Job(k) => {
                b.cursor = None;
                if !k.late() {
                    return;
                }
                let j = &k.job;
                let g = j.progress.lock().unwrap().clone();
                let title = jobs::title(j.kind);
                // These have no target and no bytes to show.
                let short = matches!(j.kind, Kind::Delete | Kind::Trash | Kind::Attrs | Kind::Visit | Kind::Compare | Kind::Render | Kind::Safe);
                let r = Rect::centered(64.min(w), if short { 7 } else { 12 }, w, h - 2);
                b.shadow(r);
                b.fill(r, ' ', 0x70);
                b.frame(Rect::new(r.x + 1, r.y, r.w - 2, r.h), true, 0x70);
                b.text(r.x + (r.w - title.len() as i32 - 2) / 2, r.y, 24, &format!(" {title} "), 0x70);
                let (x, iw) = (r.x + 4, r.w - 8);
                let mut y = r.y + 2;
                let mut put = |s: &str| {
                    b.text(x, y, iw, s, 0x70);
                    y += 1;
                };
                put(&cut_left(&g.from, iw));
                if !short {
                    put("to");
                    put(&cut_left(&g.to, iw));
                    put(&jobs::bar(g.file_done, g.file_total, iw));
                    put("");
                    put(&jobs::bar(g.done + if g.file_done < g.file_total { g.file_done } else { 0 }, g.total, iw));
                }
                if j.kind == Kind::Safe {
                    if g.total > 0 {
                        put(&jobs::bar(g.done, g.total, iw));
                    }
                } else if !matches!(j.kind, Kind::Visit | Kind::Compare | Kind::Render) {
                    put(&format!("{} of {} files, {} bytes", commas(g.files), commas(g.files_total), commas(g.total)));
                }
                let bound = matches!(j.kind, Kind::Visit | Kind::Compare | Kind::Render) || self.viewing.is_some() || self.saving.is_some() || self.visiting.is_some();
                let keys = if bound { "Esc stop" } else { "B background   P pause   Esc stop" };
                let state = k.pace.text(j);
                b.text(x, r.y + r.h - 2, iw, keys, 0x70);
                b.text(x + iw - width(&state), r.y + r.h - 2, width(&state), &state, 0x70);
            }
        }
    }
}

fn panel_box(b: &mut Buf, a: Rect, title: &str, active: bool) {
    b.fill(a, ' ', 0x1B);
    b.frame(a, true, 0x1B);
    let t = format!(" {title} ");
    b.text(a.x + (a.w - width(&t)) / 2, a.y, a.w, &t, if active { 0x30 } else { 0x1B });
    if title != "Info" {
        let y = a.y + a.h - 3;
        for x in a.x + 1..a.x + a.w - 1 {
            b.put(x, y, '─', 0x1B);
        }
        b.put(a.x, y, '╟', 0x1B);
        b.put(a.x + a.w - 1, y, '╢', 0x1B);
    }
}

/// Covers the whole screen.
fn full(m: &Modal) -> bool {
    match m {
        Modal::View(_) | Modal::Edit(_) | Modal::Sync(_) | Modal::Picture(_) => true,
        Modal::Window(v) => v.full(),
        _ => false,
    }
}

pub fn title_line(b: &mut Buf, what: &str, path: &str, right: &str) {
    let w = b.w;
    b.fill(Rect::new(0, 0, w, 1), ' ', 0x30);
    let rw = width(right);
    // The end of a long path is its interesting part.
    let n = b.text(0, 0, w - rw - 2, what, 0x30);
    b.text(n, 0, w - rw - 2 - n, &cut_left(path, (w - rw - 2 - n).max(8)), 0x30);
    b.text(w - rw - 1, 0, rw, right, 0x30);
}

pub fn key_bar(b: &mut Buf, labels: &[&str; 10]) {
    let y = b.h - 1;
    b.fill(Rect::new(0, y, b.w, 1), ' ', 7);
    for (i, l) in labels.iter().enumerate() {
        let i = i as i32;
        let (x, end) = (b.w * i / 10, b.w * (i + 1) / 10 - (i < 9) as i32);
        let n = b.text(x, y, 2, &(i + 1).to_string(), 7);
        b.fill(Rect::new(x + n, y, end - x - n, 1), ' ', 0x30);
        b.text(x + n, y, end - x - n, l, 0x30);
    }
}

/// Breaks a message into lines of at most `w` columns.
pub fn wrap(s: &str, w: i32) -> Vec<String> {
    let mut v = vec![String::new()];
    for word in s.split_whitespace() {
        let l = v.last_mut().unwrap();
        if !l.is_empty() && width(l) + 1 + width(word) > w {
            v.push(word.into());
        } else {
            if !l.is_empty() {
                l.push(' ');
            }
            l.push_str(word);
        }
    }
    v
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
