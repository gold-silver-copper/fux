//! The viewer: one more client. It shows one pane at a time on the whole terminal: the focused
//! tab of a workspace (its panes, in the order they were born), or a pane a key script asked it
//! to `show`. It draws that pane from the files of the screen it shows (`shown/screen.styled`),
//! sends what is typed to its `in`, and runs the script `keys/KEY` for a key that has one. It
//! keeps nothing the files do not say, except which workspace it shows and which tab has the focus.

use crate::sys::{self, Winsize};
use crate::term::files::Shown;
use crate::term::{CellRef, Color, Colours, Modes, MouseMode, SIZE_MAX, Style, Term, Width, base64_encode, colour};
use crate::width::{Joiner, plain, spread, width};
use crate::{Stamp, is_name, keys, stamp, text};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The most key scripts running at once; one more is refused with a message.
const SCRIPTS_MAX: usize = 32;
const LINE_MAX: usize = 4096;
/// More than the largest screen a holder writes: 500 by 500 cells, each with its own colours.
const STYLED_MAX: u64 = 32 << 20;
const TYPED_MAX: usize = 64 << 10;
const SCRIPT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the start of an escape sequence waits for the rest of it: after that an ESC by
/// itself is the Escape key.
const ESCAPE_WAIT: Duration = Duration::from_millis(4);
/// How long the viewer's questions about its terminal's colours wait for their answers, and an answer
/// begun (or, in the kitty protocol, any escape sequence) waits for its end.
const PROBE_WAIT: Duration = Duration::from_secs(10);
/// For how long after a key went to a pane its echo is looked for every millisecond.
const ECHO_WAIT: Duration = Duration::from_millis(40);
/// How often the tabs and their notices are looked at when the workspace's folder seems unchanged.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// What a frame is drawn from, other than the terminal's size: the pane shown, whether there is
/// a tab at all, the message, what the terminal is like and whether its window has the keys, the
/// pane's `generation` file (a holder writes it last in each round) and whether its holder lives,
/// its `clipboard` file, and the terminal's cell in pixels (the pane is told it with its size).
type From = (Option<PathBuf>, bool, String, (bool, bool), Stamp, bool, Stamp, Option<Cell>);

/// A cell of the terminal in pixels: its width and its height.
pub(crate) type Cell = (u16, u16);

/// What the viewer knows of the pane it shows: its last screen, read from the files.
#[derive(Default)]
struct Pane {
    /// The pane's `generation` file when its files were last read (none: they never were).
    seen: Option<Stamp>,
    /// That file as the last look found it, and whether its number was odd: read again when it is another.
    looked: (Stamp, bool),
    screen: Shown,
    /// The size the pane says it has (`size`), if it says one.
    size: (usize, usize),
    state: String,
    /// The `resize` line last asked for (the size, and the cell in pixels if known): asked again only when it is
    /// another (or the pane is come back to), not fought over.
    asked: Option<String>,
    /// The `colours` line last sent to it.
    colours: Option<String>,
    /// The title its program set (the `title` file), without control characters.
    title: String,
}

/// Which folder a pane is: its `run`, and its device and its number. The number alone is the next
/// folder's once this one is removed, and the run is not: a holder's pane is never taken for another.
#[derive(Clone, Copy, PartialEq)]
struct Folder(Option<u128>, (u64, u64));

impl Folder {
    /// The folder a name has now, if it has one.
    fn of(path: &Path) -> Option<Folder> {
        fs::metadata(path).ok().map(|folder| Folder(crate::run_of(path), (folder.dev(), folder.ino())))
    }

    /// Whether the folder a name has now is this one.
    fn is(&self, path: &Path) -> bool {
        Folder::of(path) == Some(*self)
    }
}

/// A folder of the viewer's, which goes with all that is in it when it is let go, however that
/// comes about: its own in the session, and in that one a key script's.
struct Own(PathBuf);
impl Drop for Own {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct View {
    session: PathBuf,
    workspace: String,
    keys: PathBuf,
    tty: File,
    /// What goes to the terminal is written by a thread of its own, so that a terminal that
    /// reads slowly holds up the frames and not the keys: the way to it, and how much of what
    /// was sent there it has not said it has written yet.
    out: mpsc::Sender<String>,
    unwritten: usize,
    size: Winsize,
    /// What the terminal shows now, to send only what changes; and what it is to show (kept, so
    /// that its cells' text is written over and not made again every frame).
    front: Vec<Drawn>,
    back: Vec<Drawn>,
    /// The targets of the links (OSC 8) their cells have, each kept once however many cells have it.
    links: HashSet<Rc<str>>,
    /// What the last frame was drawn from.
    from: Option<From>,
    /// The workspace's panes, in birth order, as last looked at; the stamp of its folder then and
    /// whether it had a folder not born yet (looked at again until it is); and when that was.
    tabs: Vec<String>,
    listed: Option<(Stamp, bool, Instant)>,
    focus: Option<String>,
    /// The panes scripts asked to be shown, each with which folder it was, the last on top: it is
    /// shown until it ends, and then the one beneath it if that still lives.
    shown: Vec<(PathBuf, Folder)>,
    /// The pane drawn last, and what is known of it.
    pane: (PathBuf, Pane, Option<Folder>),
    message: String,
    /// The questions about the terminal's colours, asked one set at a time.
    asking: Probe,
    /// The terminal's colours, as far as it answered the last set of them; none before the first is over.
    colours: Option<Colours>,
    /// The terminal's cell in pixels (width, height), as it answered `CSI 16 t` in the last set over, if it did and
    /// no change of the terminal's size was seen since that set was asked; its size when last seen (when that is
    /// another, the cell may be: its font, so it is none until a set asked after the change is over); and whether
    /// the set out was asked after the last change seen (`fresh`).
    cell: Option<Cell>,
    asked_at: Winsize,
    fresh: bool,
    /// Since when the bytes at the start of `carry` wait for more (an answer begun, a sequence not whole).
    held: Option<Instant>,
    /// The kitty protocol's flags last put in force on the terminal (asked back, `CSI ? u`, with flag 1 in or
    /// out), and whether it said its keys come in that protocol's form (flag 1): no key is then a lone ESC.
    flags: u8,
    kitty: bool,
    /// The keys that are down, as far as the terminal tells, whose press went to a pane: which
    /// pane, and which folder that was. Any other is the viewer's own to its end.
    down: Vec<((u32, u8), (PathBuf, Folder))>,
    /// If the terminal joins characters into clusters as fux does (its mode 2027): whether
    /// this viewer was the one to turn that on.
    joins: Option<bool>,
    /// The pane that was told it has the keys (it asked to be told: mode 1004).
    told_focus: Option<PathBuf>,
    /// Each tab's `notice` as it was last looked at: the file's stamp, and whether it has one
    /// this viewer has not shown while that tab was shown yet.
    notices: HashMap<String, (Stamp, bool)>,
    cursor: String,
    /// What the terminal was last asked to report (the mouse, its window's focus).
    modes: String,
    /// Whether the terminal's window has the keys, as far as it told.
    window: bool,
    /// The pane shown at the last look, and its `clipboard` file as it was then.
    copied: Option<(PathBuf, Stamp)>,
    /// The title this viewer gave its own terminal, if any.
    title: Option<String>,
    carry: Vec<u8>,
    typed: Vec<u8>,
    /// When a key last went to a pane: its echo is looked for often for a moment after.
    keyed: Option<Instant>,
    pasting: Option<bool>,
    /// The key scripts that still run, each with its folder, with when it started while the keys
    /// wait for it (two seconds, or while a pane it showed is shown), and whether it showed a pane:
    /// the keys wait for it again when that pane has ended. And how many were given a folder: the next one's is that number.
    scripts: Vec<(Child, Own, Option<Instant>, bool)>,
    ran: usize,
    /// The viewer's folder in the session, `.view.XXXXXX`: its FIFO (`ctl`), where it was started (`cwd`).
    own: Own,
    ctl_line: Vec<u8>,
}

/// What puts the terminal back when the viewer leaves, however it leaves short of being killed;
/// its mode is put back after it. (The cursor's shape is put to the terminal's own, not to what
/// another program may have made it before.)
const LEAVING: &[u8] = b"\x1b]8;;\x1b\\\x1b[?2031l\x1b[?2004l\x1b[?1004l\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1l\x1b>\x1b[0 q\x1b[m\x1b[?25h\x1b[?7h\x1b[<u\x1b[?1049l\x1b[23;2t";

/// What a viewer with no terminal says: here, and before a folder is made for a path it was given.
pub const NO_TERMINAL: &str = "the viewer needs a terminal on its standard input";

/// Makes `SESSION/.view.XXXXXX`, a folder no other has, as mkdtemp does.
fn own_folder(session: &Path) -> io::Result<Own> {
    let mut bits = [0u8; 64];
    sys::open("/dev/urandom", false)?.read_exact(&mut bits)?;
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for six in bits.as_chunks::<6>().0 {
        let name: String =
            six.iter().map(|b| char::from(*LETTERS.get(usize::from(*b) % LETTERS.len()).unwrap_or(&b'x'))).collect();
        let path = session.join(format!(".view.{name}"));
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(Own(path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

pub fn view(session: PathBuf, workspace: String, keys: PathBuf) -> Result<(), String> {
    let tty = io::stdin().as_fd().try_clone_to_owned().map(File::from).map_err(|e| format!("standard input: {e}"))?;
    let size = sys::winsize(&tty).map_err(|_| NO_TERMINAL)?;
    // What is made is the owner's alone; what is there already is left as it is.
    let made = fs::DirBuilder::new().mode(0o700).recursive(true).create(session.join(&workspace));
    made.map_err(|e| format!("{}: {e}", session.display()))?;
    if !keys.exists() {
        for (name, script) in keys::DEFAULT {
            let (path, mode) = (keys.join(name), if name.contains("/.") { 0o644 } else { 0o755 });
            // (Each is put together under a dot-name beside it, with its mode, and given its name.)
            let new = crate::staging(&path);
            let made = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| {
                crate::write_new(&new, script.as_bytes())
                    .and_then(|()| fs::set_permissions(&new, fs::Permissions::from_mode(mode)))
                    .and_then(|()| fs::rename(&new, &path))
                    .inspect_err(|_| _ = fs::remove_file(&new))
            });
            made.map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    let own = own_folder(&session).map_err(|e| format!("{}: {e}", session.display()))?;
    let ctl = sys::fifo(own.0.join("ctl")).map_err(|e| format!("{}: {e}", own.0.display()))?;
    // (Where it was started: a new shell that has no pane to follow starts there.)
    let cwd = std::env::current_dir().map(|cwd| [cwd.as_os_str().as_encoded_bytes(), b"\n"].concat());
    let _ = cwd.and_then(|cwd| crate::replace(own.0.join("cwd"), &cwd));
    let restore = sys::raw_mode(tty.try_clone().map_err(|e| e.to_string())?, LEAVING);
    let restore = restore.map_err(|e| format!("cannot set the terminal: {e}"))?;
    let (out, queue) = mpsc::channel::<String>();
    // (The writer says so on a pipe when it has written, or cannot: the loop waits on that as on
    // the keys, and looks no more often for a terminal that reads slowly.)
    let (wrote, mut done) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
    let writer = {
        let mut tty = tty.try_clone().map_err(|e| e.to_string())?;
        std::thread::Builder::new().spawn(move || {
            queue.into_iter().try_for_each(|text| {
                tty.write_all(text.as_bytes())?;
                done.write_all(b"w")
            })
        })
    };
    let writer = writer.map_err(|e| format!("cannot start a thread: {e}"))?;
    let mut view = View {
        session,
        workspace,
        asking: Probe::default(),
        cell: None,
        asked_at: size,
        fresh: true,
        held: None,
        flags: 0,
        kitty: false,
        keys,
        tty,
        out,
        unwritten: 0,
        size: Winsize { cols: size.cols.min(SIZE_MAX as u16), rows: size.rows.min(SIZE_MAX as u16), ..size },
        front: Vec::new(),
        back: Vec::new(),
        links: HashSet::new(),
        from: None,
        tabs: Vec::new(),
        listed: None,
        focus: None,
        shown: Vec::new(),
        pane: (PathBuf::new(), Pane::default(), None),
        message: String::new(),
        down: Vec::new(),
        colours: None,
        joins: None,
        told_focus: None,
        notices: HashMap::new(),
        cursor: String::new(),
        modes: String::new(),
        window: true,
        title: None,
        copied: None,
        carry: Vec::new(),
        typed: Vec::new(),
        keyed: None,
        pasting: None,
        scripts: Vec::new(),
        ran: 0,
        own,
        ctl_line: Vec::new(),
    };
    // (The terminal is asked to say when its theme turns, mode 2031, its colours and its cell, the device attributes last.)
    view.asking.ask(Instant::now());
    let asks = format!("\x1b[?2027$p\x1b[?2031h{}", questions());
    view.write(format!("\x1b[22;2t\x1b[?1049h\x1b[2J\x1b[?2004h\x1b[?7l\x1b[>u{asks}"));
    let result = view.run(&ctl, &wrote);
    // The keys leave with the viewer: a key that is down in a pane is let go there.
    view.leave(None);
    // The pane that was told it has the keys is told that it has them no more.
    view.tell(None);
    if view.joins == Some(true) {
        view.write("\x1b[?2027l".into());
    }
    // All of it is written before the terminal is put back; what could not be is why the viewer stopped.
    drop(view.out);
    let result =
        result.and(writer.join().unwrap_or_else(|_| Err(io::Error::other("its writer to the terminal failed"))));
    drop(restore);
    result.map_err(|e| format!("the viewer stopped: {e}"))
}

impl View {
    /// Hands the terminal's writer something to write.
    fn write(&mut self, text: String) {
        self.unwritten += 1;
        let _ = self.out.send(text);
    }

    fn run(&mut self, ctl: &File, wrote: &io::PipeReader) -> io::Result<()> {
        let mut buffer = vec![0u8; 16 << 10];
        // When something last happened, and when the terminal last sent anything.
        let (mut active, mut heard) = (Instant::now(), Instant::now());
        loop {
            // A key's script runs before the keys typed after it, as a command
            // in a shell does: they wait until it ends (and what it printed is
            // read, and what it changed is drawn), or until it shows a pane of its own.
            // One that takes longer than two seconds is left running and the keys go on.
            // (One that has ended is let go, and its folder with it.)
            self.scripts.retain_mut(|(script, ..)| !matches!(script.try_wait(), Ok(Some(_))));
            for (_, _, since, _) in
                self.scripts.iter_mut().filter(|(_, _, since, _)| since.is_some_and(|at| at.elapsed() > SCRIPT_WAIT))
            {
                self.message = "a key script is still running: keys no longer wait for it".into();
                *since = None;
            }
            let n = (&*ctl).read(&mut buffer).unwrap_or(0);
            for line in crate::lines(&mut self.ctl_line, buffer.get(..n).unwrap_or(&[]), LINE_MAX) {
                match line.as_deref().map(str::trim) {
                    Some("quit") => return Ok(()),
                    None => self.message = format!("a line over {LINE_MAX} bytes from a key script was dropped"),
                    Some(line) => self.command(line),
                }
            }
            self.probed(false);
            if self.frame()? || n > 0 {
                active = Instant::now();
            }
            // Files are looked at often just after something happened and seldom at rest.
            let timeout = match active.elapsed().as_millis() {
                _ if self.waiting() => 2,
                // (A key's echo is a millisecond or two away.)
                _ if self.keyed.is_some_and(|at| at.elapsed() < ECHO_WAIT) => 1,
                0..300 => 4,
                300..3000 => 16,
                _ => 50,
            };
            // (The start of an escape sequence is looked at again when its wait is over.)
            let rest = ESCAPE_WAIT.saturating_sub(heard.elapsed());
            let timeout = if self.carry.is_empty() || rest.is_zero() { timeout } else { rest.as_millis() as i32 + 1 };
            // Typed bytes are not read while 64 KiB of them wait for a script.
            let typing = if self.carry.len() < TYPED_MAX { sys::POLLIN } else { 0 };
            let wanted = [(Some(self.tty.as_fd()), typing), (Some(ctl.as_fd()), sys::POLLIN)];
            let [typed, _, written] = sys::wait([wanted[0], wanted[1], (Some(wrote.as_fd()), sys::POLLIN)], timeout)?;
            if typed != 0 {
                let n = (&self.tty).read(&mut buffer)?;
                if n == 0 {
                    return Ok(());
                }
                self.carry.extend_from_slice(buffer.get(..n).unwrap_or(&[]));
                (active, heard) = (Instant::now(), Instant::now());
            }
            // (What the writer said is taken: the frame that waited for it is next.)
            if written != 0 {
                // (The pipe's end is the writer's: it ends only when the terminal cannot be written to.)
                let n @ 1.. = (&*wrote).read(&mut buffer)? else { return Ok(()) };
                self.unwritten = self.unwritten.saturating_sub(n);
                active = Instant::now();
            }
            // (Keys wait for the first look at a workspace: one with no pane gets its shell there, and they are its.)
            if !self.waiting() && !self.carry.is_empty() && self.listed.is_some() {
                // When the terminal sent nothing more for a moment, a lone ESC is the Escape key.
                self.keys(heard.elapsed() >= ESCAPE_WAIT);
            }
        }
    }

    /// Whether the keys wait: for every script started that neither ended, showed a pane nor ran two seconds.
    fn waiting(&self) -> bool {
        self.scripts.iter().any(|(_, _, since, _)| since.is_some())
    }

    /// The pane the keys go to and the terminal shows: the one a script showed, else the focused tab.
    fn current(&self) -> Option<PathBuf> {
        let tab = || Some(self.session.join(&self.workspace).join(self.focus.as_ref()?));
        self.shown.last().map(|(dir, _)| dir.clone()).or_else(tab)
    }

    /// Looks at the workspace's tabs: its entries that are panes (a valid `run`), in birth order (the
    /// time of `run`), then by name. Looked at again when the folder is another, while one of its
    /// folders is not born yet, now and then, or when `now`. If the focused tab has gone, the focus
    /// is the next tab, else the last; with no focus, the first. A workspace found with no tab, at
    /// the first look or when its last tab has gone, runs `keys/.empty`.
    fn list(&mut self, now: bool) {
        let directory = self.session.join(&self.workspace);
        let folder: Stamp = fs::metadata(&directory).ok().map(stamp);
        let first = self.listed.is_none();
        if let Some((was, unborn, at)) = self.listed
            && !now
            && was == folder
            && !unborn
            && at.elapsed() < LOOK_EVERY
        {
            return;
        }
        let mut unborn = false;
        let mut tabs: Vec<((i64, i64), String)> = fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok().filter(|name| is_name(name))?;
                let path = entry.path();
                if crate::run_of(&path).is_none() {
                    unborn |= entry.file_type().is_ok_and(|kind| kind.is_dir());
                    return None;
                }
                let run = fs::metadata(path.join("run")).ok()?;
                Some(((run.mtime(), run.mtime_nsec()), name))
            })
            .collect();
        tabs.sort();
        let tabs: Vec<String> = tabs.into_iter().map(|(_, name)| name).collect();
        self.listed = Some((folder, unborn, Instant::now()));
        let had = std::mem::replace(&mut self.tabs, tabs);
        if !self.focus.as_ref().is_some_and(|focus| self.tabs.contains(focus)) {
            let after = had.iter().skip_while(|name| Some(*name) != self.focus.as_ref()).skip(1);
            let next = after.clone().find(|name| self.tabs.contains(name)).cloned();
            self.focus = if self.focus.is_some() { next.or_else(|| self.tabs.last().cloned()) } else { None };
            self.focus = self.focus.take().or_else(|| self.tabs.first().cloned());
        }
        if self.tabs.is_empty() && (first || !had.is_empty()) {
            let empty = self.keys.join(".empty");
            if empty.is_file() {
                self.script(&empty);
            }
        }
        self.notices(&directory, first);
    }

    /// Another workspace is shown: what was read of its tabs is forgotten.
    fn forget(&mut self) {
        (self.tabs, self.listed, self.focus, self.from) = (Vec::new(), None, None, None);
        self.notices.clear();
    }

    /// A line a script printed: a command of the viewer's, or else a message to show.
    fn command(&mut self, line: &str) {
        let step = |tabs: &[String], focus: &Option<String>, by: usize| {
            let at = tabs.iter().position(|name| Some(name) == focus.as_ref())?;
            tabs.get((at + by) % tabs.len()).cloned()
        };
        match line.split_once(' ').unwrap_or((line, "")) {
            // (A name that has no folder is shown too: an empty workspace.)
            ("workspace", name) if !is_name(name) => self.message = format!("no workspace {name}"),
            ("workspace", name) if name == self.workspace => {}
            ("workspace", name) => {
                self.workspace = name.into();
                self.forget();
            }
            ("pane", name) => {
                self.list(true);
                if self.tabs.iter().any(|tab| tab == name) {
                    self.focus = Some(name.into());
                    self.shown.clear();
                } else {
                    self.message = format!("no tab {name}");
                }
            }
            (way @ ("next" | "prev"), "") => {
                let by = if way == "next" { 1 } else { self.tabs.len().saturating_sub(1) };
                self.focus = step(&self.tabs, &self.focus, by).or(self.focus.take());
            }
            ("show", dir)
                if let Some(folder) =
                    Folder::of(Path::new(dir)).filter(|f| f.0.is_some() && Path::new(dir).is_absolute()) =>
            {
                // On top of what was shown, which is shown again once this one ends (a pane is on it once).
                self.shown.retain(|(_, was)| *was != folder);
                self.shown.push((dir.into(), folder));
                // The keys are the shown pane's now: they wait for no script while it is shown.
                for (.., since, showed) in self.scripts.iter_mut().filter(|(.., since, _)| since.is_some()) {
                    (*since, *showed) = (None, true);
                }
            }
            ("show", dir) => self.message = format!("no pane {dir}"),
            _ => self.message = line.chars().filter(|c| !c.is_control()).take(200).collect(),
        }
    }

    // ---- keys ------------------------------------------------------------

    /// Takes the keys out of what was typed. With `whole`, nothing more came
    /// for a moment, so a lone ESC is the Escape key.
    fn keys(&mut self, whole: bool) {
        let bytes = std::mem::take(&mut self.carry);
        // The keys are for the pane shown now, which a command may have changed since it was last drawn.
        self.list(false);
        self.end_show();
        let has = self.current();
        // (And a key still down in the pane that had them is let go there, before what comes
        // of it now is looked at.)
        self.leave(has.as_deref());
        let since = self.held.take();
        let mut at = 0;
        let mut expired = false;
        while let Some(rest) = bytes.get(at..).filter(|rest| !rest.is_empty()) {
            if let Some(marked) = self.pasting {
                // Pasted text is never keys: it goes to the pane as it is, up to the end mark.
                const END: &[u8] = b"\x1b[201~";
                let end = rest.windows(END.len()).position(|window| window == END);
                // The start of an end mark at the very end is kept until the rest of it comes.
                let held = (1..END.len()).rev().find(|&k| END.get(..k).is_some_and(|part| rest.ends_with(part)));
                let text = end.unwrap_or(rest.len() - held.unwrap_or(0));
                self.typed.extend_from_slice(rest.get(..text).unwrap_or(&[]));
                at += text;
                if end.is_none() {
                    break;
                }
                self.pasting = None;
                self.typed.extend_from_slice(if marked { END } else { &[] });
                at += END.len();
                continue;
            }
            // With keys in the kitty protocol's form, what begins with ESC is a key's sequence or the terminal's
            // words, and waits for its end however slowly it comes; else only for a moment (`whole`).
            // (What follows bytes dropped at their deadline has waited as long: an ESC held after them is let go.)
            let late = expired || (at == 0 && since.is_some_and(|at| at.elapsed() >= PROBE_WAIT));
            expired = false;
            let whole = if self.kitty { late } else { whole };
            // The terminal's answer about a colour, whenever it comes, is no key.
            match reply(rest, whole, late) {
                Reply::Key => {}
                Reply::Maybe | Reply::Begun => {
                    self.held = Some(since.filter(|_| at == 0).unwrap_or_else(Instant::now));
                    break;
                }
                Reply::Taken(length, answer) => {
                    expired = late && answer.is_none();
                    if let Some(answer) = answer {
                        self.heard(answer);
                    }
                    at += length;
                    continue;
                }
            }
            // A report cut short is dropped at the first byte that cannot go on with it (which is a key), else at
            // its deadline: no byte of it is a key, and no key waits behind it.
            match unended(rest) {
                Some(length) if length < rest.len() || late => {
                    at += length;
                    continue;
                }
                Some(_) => {
                    self.held = Some(since.filter(|_| at == 0).unwrap_or_else(Instant::now));
                    break;
                }
                None => {}
            }
            // An ESC just before the terminal's own words (an answer, a report) is the Escape key by itself.
            let alone = rest.starts_with(b"\x1b\x1b") && rest.get(1..).is_some_and(|after| reported(after, whole));
            let Some((length, name, event)) = keys::next(if alone { b"\x1b" } else { rest }, whole || alone) else {
                self.held = Some(since.filter(|_| at == 0).unwrap_or_else(Instant::now));
                break;
            };
            let raw = rest.get(..length).unwrap_or(&[]);
            at += length;
            match name.split_once(':').unwrap_or((&name, "")) {
                ("paste-start", _) => {
                    // (Whether its program wants a paste marked is read when the paste begins, and kept: it ends as it began.)
                    let marked = has.as_deref().is_some_and(|pane| asks(pane).paste);
                    self.pasting = Some(marked);
                    self.typed.extend_from_slice(if marked { raw } else { &[] });
                }
                ("mouse", report) => self.mouse(report, has.as_deref()),
                // (It was asked last of a set of questions about colours: its answer ends that set.)
                ("terminal", _) => self.probed(true),
                // The window's own focus: for the pane shown, if it asked to be told.
                ("focus", way) => {
                    self.window = way == "I";
                    if let Some(pane) = self.told_focus.clone().filter(|pane| asks(pane).focus) {
                        self.send();
                        put(&pane, raw);
                    }
                }
                // The terminal's answer about joining characters into clusters (mode 2027): set (1,
                // or 3 for good) or not set but known (2), which is then turned on.
                ("mode", state) if self.joins.is_none() => {
                    let state = state.strip_prefix("2027;").and_then(|state| state.parse::<u8>().ok()).unwrap_or(0);
                    self.joins = matches!(state, 1..=3).then_some(state == 2);
                    if self.joins == Some(true) {
                        self.write("\x1b[?2027h".into());
                    }
                }
                ("mode", _) => {}
                // The kitty protocol's flags in force on the terminal: from here on its keys come so.
                ("keys", flags) => self.kitty = flags.parse::<u8>().is_ok_and(|flags| flags & 1 != 0),
                // The terminal's theme turned dark (1) or light (2), mode 2031: its colours are asked again.
                ("theme", "?997;1" | "?997;2") => self.ask(),
                ("theme", _) => {}
                // (Any other report, or one cut short that a key ended, is no key either.)
                _ if raw.starts_with(b"\x1b[?") || raw.starts_with(b"\x1b[<") => {}
                _ => self.key(&name, raw, event, has.as_deref()),
            }
            if self.waiting() {
                break;
            }
        }
        self.carry = bytes.get(at..).unwrap_or(&[]).to_vec();
        self.send();
    }

    /// The set of questions that waits is over when the device attributes' answer came (`answered`) or
    /// at its deadline: its answers are the terminal's colours and cell, and a set asked meanwhile is asked now.
    /// (A cell heard in a set asked before the terminal's size last changed is not its cell now, even if the size
    /// has come back: its font may have changed in between.)
    fn probed(&mut self, answered: bool) {
        if let Some((colours, cell, again)) = self.asking.over(answered, Instant::now()) {
            (self.colours, self.cell) = (Some(colours), cell.filter(|_| self.fresh));
            if again {
                self.fresh = true;
                self.write(questions());
            }
        }
    }

    /// Asks the terminal its questions, at the size it was last seen to have: now, or once the set out is over.
    fn ask(&mut self) {
        if self.asking.ask(Instant::now()) {
            self.fresh = true;
            self.write(questions());
        }
    }

    /// Keeps a colour the terminal answered with (`10;C`, `11;C`, `4;N;C` with N to 15; C as `reply` takes it,
    /// the alpha of `rgba:` passed over), or its cell (`6;H;W`), for the set of questions out; passes over
    /// palette 16 to 255, and any answer when no set is out.
    fn heard(&mut self, answer: &[u8]) {
        let text = String::from_utf8_lossy(answer);
        let (slot, value) = match text.split_once(';') {
            Some(("6", cell)) => {
                if let Some((h, w)) = cell.split_once(';').and_then(|(h, w)| Some((h.parse().ok()?, w.parse().ok()?))) {
                    self.asking.hear_cell((w, h));
                }
                return;
            }
            Some(("10", value)) => (0, value),
            Some(("11", value)) => (1, value),
            Some(("4", rest)) => {
                match rest.split_once(';').and_then(|(n, value)| Some((n.parse::<usize>().ok()?, value))) {
                    Some((n @ 0..16, value)) => (2 + n, value),
                    _ => return,
                }
            }
            _ => return,
        };
        let rgb = match value.strip_prefix("rgba:") {
            Some(parts) => parts.rsplit_once('/').and_then(|(rgb, _)| colour(&format!("rgb:{rgb}"))),
            None => colour(value),
        };
        if let Some(rgb) = rgb {
            self.asking.hear(slot, rgb);
        }
    }

    /// Tells the pane shown that it has the keys, if it asked to be told (mode 1004), and the one
    /// that was told before that it has them no more.
    fn tell(&mut self, now: Option<PathBuf>) {
        if self.told_focus != now {
            // (The one that was told is told no more only if it still asks. While the window itself
            // is without the keys, the one was told so already and the other is told when it has them again.)
            let told = self.told_focus.take().filter(|pane| self.window && asks(pane).focus);
            for (pane, report) in [(told, "\x1b[O"), (now.clone().filter(|_| self.window), "\x1b[I")] {
                pane.into_iter().for_each(|pane| put(&pane, report.as_bytes()));
            }
            self.told_focus = now;
        }
    }

    /// Looks at the `notice` of every tab: a new one is passed on to this terminal once (the bell
    /// as a bell, words as a notice), said in the corner, and remembered until its tab is shown.
    /// (At the `first` look at a workspace, what is there is old, and is not rung.)
    fn notices(&mut self, directory: &Path, first: bool) {
        if self.notices.len() > 4000 {
            self.notices.clear();
        }
        for name in self.tabs.clone() {
            let file = directory.join(&name).join("notice");
            let named: Stamp = fs::metadata(&file).ok().filter(|m| m.is_file()).map(stamp);
            if self.notices.get(&name).is_some_and(|(was, _)| *was == named) {
                continue;
            }
            // (Which notice it is is asked of the open file its words are read from; of its name where none opens.)
            let file = sys::open(&file, false);
            let stamp = file.as_ref().map_or(named, |f| f.metadata().ok().filter(|m| m.is_file()).map(stamp));
            self.notices.insert(name.clone(), (stamp, stamp.is_some() && self.focus.as_ref() != Some(&name)));
            if file.is_ok() && stamp.is_some() && !first {
                let text = String::from_utf8_lossy(&crate::read(file, 1200).0).into_owned();
                let words = text.lines().next().unwrap_or_default().split_once(' ').map_or("", |(_, words)| words);
                let words: String = words.chars().filter(|c| !c.is_control()).take(200).collect();
                // (With the pane's name before them, the words cannot be taken for one of the
                // numbered commands some terminals read after `9;`.)
                let rung = if words.is_empty() { "\x07".to_string() } else { format!("\x1b]9;{name}: {words}\x1b\\") };
                self.write(rung);
                self.message = if words.is_empty() { format!("{name}: bell") } else { format!("{name}: {words}") };
            }
        }
    }

    /// One key: the script `keys/KEY` if that is a file and no pane a script showed is shown, and
    /// otherwise the key goes to the pane shown.
    fn key(&mut self, name: &str, raw: &[u8], event: Option<keys::Event>, has: Option<&Path>) {
        // (A key comes from a window that has the keys, whatever it last told of its focus.)
        self.window = true;
        // A program may have asked to be told when keys are let go and held (the kitty
        // protocol's flag 2), and the terminal then tells the viewer too. A key belongs, until it
        // is let go, to whoever got its press, and only a press makes it someone's: a repeat or a
        // release with no press goes nowhere, nor does one of a key that ran a script.
        // (A sign may be told by its own number when pressed and by its key's when let go.)
        let same = |key: &(u32, u8)| event.is_some_and(|(id, sign, ..)| *key == id || Some(*key) == sign);
        if let Some((_, _, kind, _)) = event {
            let went = self.down.iter().find(|(key, _)| same(key)).map(|(_, went)| went.clone());
            if kind != 2 {
                self.down.retain(|(key, _)| !same(key));
            }
            match (kind, went) {
                (1, _) => {}
                (2 | 3, Some((directory, folder))) => return self.pass(&directory, &folder, raw),
                _ => return,
            }
        }
        self.message.clear();
        // While a pane a script showed is shown, every key is that pane's: the keys' files too.
        let file = self.keys.join(name);
        if !name.is_empty() && self.shown.is_empty() && fs::metadata(&file).is_ok_and(|kind| kind.is_file()) {
            return self.script(&file);
        }
        self.typed.extend_from_slice(raw);
        self.keyed = Some(Instant::now());
        // (Its release is the pane's only if the program there asks to be told of releases now:
        // a key typed to one that does not is typed, and no more.)
        let went = has.filter(|pane| releases(pane)).and_then(|pane| Some((pane.to_path_buf(), Folder::of(pane)?)));
        // Which keys are down is remembered for their repeats and releases: the last 64.
        if let Some(((id, ..), went)) = event.zip(went) {
            let extra = (self.down.len() + 1).saturating_sub(64);
            self.down.drain(..extra);
            self.down.push((id, went));
        }
    }

    /// A key's repeat or release goes to the pane that got its press, after what was typed before
    /// it: to the folder that got it, if it is still there under that name and asks to be told of keys let go.
    fn pass(&mut self, directory: &Path, folder: &Folder, raw: &[u8]) {
        if folder.is(directory) && releases(directory) {
            self.send();
            put(directory, raw);
        }
    }

    /// The keys are with the pane `has` now, or with none: a key that is down in another pane is
    /// let go there, so that a press is followed by its release.
    fn leave(&mut self, has: Option<&Path>) {
        for ((code, last), (directory, folder)) in std::mem::take(&mut self.down) {
            if has == Some(directory.as_path()) && folder.is(&directory) {
                self.down.push(((code, last), (directory, folder)));
            } else {
                self.pass(&directory, &folder, format!("\x1b[{code};1:3{}", char::from(last)).as_bytes());
            }
        }
    }

    /// A mouse report from the terminal: for the pane shown, in the form it asked for, if it asked.
    fn mouse(&mut self, report: &str, has: Option<&Path>) {
        let release = report.ends_with('m');
        let mut numbers = report.trim_end_matches(['M', 'm']).split(';').filter_map(|n| n.parse::<usize>().ok());
        let (Some(button), Some(x), Some(y), Some(pane)) = (numbers.next(), numbers.next(), numbers.next(), has) else {
            return;
        };
        // A press: not a move (32), not the wheel (64), a button down; Shift, Alt and Ctrl (4, 8, 16) aside.
        let press = !release && button & 0x60 == 0 && button & 3 != 3;
        let term = asks(pane);
        // The oldest kind of report (9) knows only presses of the three buttons.
        if term.mouse == MouseMode::Off || (term.mouse == MouseMode::X10 && !press) {
            return;
        }
        if term.mouse_sgr {
            let end = if release { 'm' } else { 'M' };
            self.typed.extend_from_slice(format!("\x1b[<{button};{x};{y}{end}").as_bytes());
        } else if let Ok(button) = u8::try_from(button) {
            // The old form: a release is button 3 with the modifiers, and a place past 223 is sent as 0.
            let old = |n: usize| u8::try_from(n).ok().and_then(|n| n.checked_add(32)).unwrap_or(0);
            let button = if release { 3 | (button & 0x1c) } else { button };
            self.typed.extend_from_slice(&[0x1b, b'[', b'M', button.saturating_add(32), old(x), old(y)]);
        }
    }

    fn script(&mut self, file: &Path) {
        self.send();
        if self.scripts.len() >= SCRIPTS_MAX {
            self.message = format!("{SCRIPTS_MAX} key scripts are still running: {} was not started", file.display());
            return;
        }
        let workspace = self.session.join(&self.workspace);
        let pane = self.focus.as_ref().map(|focus| workspace.join(focus));
        let mut path =
            std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.as_os_str().to_owned())).unwrap_or_default();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        // A writer of the script's own, which waits when the FIFO is full (ours never waits).
        let ctl = self.own.0.join("ctl");
        let output = || OpenOptions::new().write(true).open(&ctl).map(Stdio::from);
        let (Ok(out), Ok(err)) = (output(), output()) else { return };
        let mut script = Command::new(file);
        script.env("PATH", path);
        // A pane a script starts begins at the size of the whole view, which is a tab's.
        // (A terminal that says it has no columns or no rows has told no size, and a script is told none.)
        let now = sys::winsize(&self.tty).unwrap_or(self.size);
        for (name, size) in [("COLUMNS", now.cols.min(SIZE_MAX as u16)), ("LINES", now.rows.min(SIZE_MAX as u16))] {
            let _ = if size > 0 { script.env(name, size.to_string()) } else { script.env_remove(name) };
        }
        // What a script is told is in a folder of its own, which is where it runs: a link to each
        // folder it is about (the focused tab, if there is one; the workspace shown, its session,
        // the keys) and to the viewer's FIFO, each by its whole path. All of it is there before the
        // script starts and none of it is written again.
        self.ran += 1;
        let folder = Own(self.own.0.join(self.ran.to_string()));
        let links = [("pane", pane.as_ref()), ("workspace", Some(&workspace)), ("session", Some(&self.session))];
        let links = links.into_iter().chain([("keys", Some(&self.keys)), ("ctl", Some(&ctl))]);
        let told = fs::DirBuilder::new().mode(0o700).create(&folder.0).and_then(|()| {
            let mut links = links.filter_map(|(name, to)| Some((name, to?)));
            links.try_for_each(|(name, to)| std::os::unix::fs::symlink(to, folder.0.join(name)))
        });
        script.current_dir(&folder.0).stdin(Stdio::null()).stdout(out).stderr(err);
        match told.and_then(|()| script.spawn()) {
            Ok(child) => self.scripts.push((child, folder, Some(Instant::now()), false)),
            Err(e) => self.message = format!("{}: {e}", file.file_name().unwrap_or_default().to_string_lossy()),
        }
    }

    /// Writes what was typed to the shown pane's `in`, without waiting.
    fn send(&mut self) {
        let typed = std::mem::take(&mut self.typed);
        let Some(pane) = self.current().filter(|_| !typed.is_empty()) else { return };
        let name = pane.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match send_to(&pane.join("in"), &typed) {
            Ok(n) if n == typed.len() => {}
            Ok(n) => self.message = format!("{name}: only {n} of {} typed bytes were queued", typed.len()),
            // A FIFO nobody reads, or none at all: the pane has ended.
            Err(e) if sys::no_reader(&e) || e.kind() == io::ErrorKind::NotFound => {
                self.message = format!("{name} has ended: nothing reads what you type");
            }
            // (Something else than a FIFO has the name: `open_fifo` wrote nothing into it.)
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                self.message = format!("{name}: its `in` is no FIFO: what you typed was dropped");
            }
            Err(e) => self.message = format!("{name}: {e}: what you typed was dropped"),
        }
    }

    /// A pane a script showed is shown until it ends: its lock free (a probe that fails cannot
    /// tell, and is no end), or its folder another. Then the one beneath it is, if it still lives.
    fn end_show(&mut self) {
        let ended = |(dir, folder): &(PathBuf, Folder)| {
            let free = || sys::open(dir, false).is_ok_and(|lock| lock.try_lock_shared().is_ok());
            !folder.is(dir) || free()
        };
        let had = !self.shown.is_empty();
        while self.shown.last().is_some_and(ended) {
            self.shown.pop();
        }
        if had && self.shown.is_empty() {
            // (A script that showed it and still runs has the keys wait for what it does next, as at its start.)
            for (.., since, showed) in self.scripts.iter_mut().filter(|(.., showed)| *showed) {
                (*since, *showed) = (Some(Instant::now()), false);
            }
        }
    }

    // ---- drawing ---------------------------------------------------------

    /// Looks at the files and draws what changed. Says whether anything did.
    fn frame(&mut self) -> io::Result<bool> {
        // One frame at a time: while the terminal is still reading the last, the next one waits
        // (and is then of what the pane shows by then), and the keys do not.
        if self.unwritten > 0 {
            return Ok(false);
        }
        let mut size = sys::winsize(&self.tty)?;
        // The terminal's cell may be another when its size is (its font changed: its pixels, or its cells, are
        // others): it is none at once, so that the pane is told the new size with none, and asked again, as at a
        // turn of its theme (not of a terminal that missed a set's deadline: its cell is none for good then).
        if size != self.asked_at {
            (self.asked_at, self.cell, self.fresh) = (size, None, false);
            self.ask();
        }
        let cell = self.cell;
        // A terminal larger than the largest pane is drawn in its top left corner.
        (size.cols, size.rows) = (size.cols.min(SIZE_MAX as u16), size.rows.min(SIZE_MAX as u16));
        let (w, h) = (usize::from(size.cols), usize::from(size.rows));
        let mut out = String::new();
        // (The first frame has nothing drawn before it, and draws everything as at a new size.)
        if size != self.size || self.front.len() != w * h {
            self.size = size;
            self.front = vec![Drawn::of(CellRef { text: "\u{1}", ..blank(Style::default()) }); w * h];
            out.push_str("\x1b[m\x1b[2J");
        }
        self.list(false);
        self.end_show();
        let current = self.current();
        // What the tab shown had to say has been seen.
        if let Some(seen) = self.focus.as_ref().and_then(|focus| self.notices.get_mut(focus)) {
            seen.1 = false;
        }
        // (With no pane to look at, none was looked at last: what it copies meanwhile is old when it is come back to.)
        self.copied = self.copied.take().filter(|_| current.is_some());
        // Another folder under the path, or another path: another pane, of which nothing is known yet.
        let folder = current.as_deref().and_then(Folder::of);
        if current.as_ref() != Some(&self.pane.0) || folder != self.pane.2 {
            self.pane = (current.clone().unwrap_or_default(), Pane::default(), folder);
            self.from = None;
        }
        let directory = self.pane.0.clone();
        // (Whether its holder lives is whether anything reads its `in`. While it is in the middle of
        // writing, a pane is as it was last read.)
        let held = current.is_some() && sys::open_fifo(directory.join("in")).is_ok();
        // The pane shown is told this terminal's colours (all `-` when it answered none) once its first set of
        // questions is over, and again when another set gives others: as with its size, the last viewer to show a pane is the one it hears.
        let colours = self.colours.as_ref().map(told);
        if held
            && let Some(line) = colours.as_ref().filter(|_| self.pane.1.colours != colours)
            && matches!(send_to(&directory.join("ctl"), line.as_bytes()), Ok(n) if n == line.len())
        {
            self.pane.1.colours = colours.clone();
        }
        let pane = &mut self.pane.1;
        pane.looked = generation(&directory, pane.looked);
        let seen = pane.seen.filter(|_| pane.looked.1 && held).unwrap_or(pane.looked.0);
        let clipboard = current.as_ref().and_then(|dir| fs::metadata(dir.join("clipboard")).ok()).map(stamp);
        let terminal = (self.joins.is_some(), self.window);
        let from = (current.clone(), self.tabs.is_empty(), self.message.clone(), terminal, seen, held, clipboard, cell);
        if out.is_empty() && self.from.as_ref() == Some(&from) {
            return Ok(false);
        }
        let colour = |fg: u8, bg: Option<u8>| {
            let mut style = Style::default();
            (style.fg, style.bg) = (Color::Indexed(fg), bg.map_or(Color::Default, Color::Indexed));
            style
        };
        let mut back = std::mem::take(&mut self.back);
        back.resize_with(w * h, || Drawn::of(blank(Style::default())));
        // (With a pane, every cell is written below; with none, they are blanks.)
        back.iter_mut().filter(|_| current.is_none()).for_each(|cell| cell.set(blank(Style::default())));
        let mut cursor = String::new();
        let mut title = None;
        let mut modes = String::from("\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l");
        let mut wants_focus = None;
        let mut keys = 0;
        let mut resize_pending = false;
        if current.is_some() {
            let pane = &mut self.pane.1;
            pane.read(&directory, seen, held);
            // The pane shown is asked to take the whole terminal's size, and its cell in pixels or none (the pane
            // may have another's, of the same size: it is asked all the same), once each time that is another.
            let pixels = cell.map(|(cw, ch)| format!(" {cw} {ch}")).unwrap_or_default();
            let resize = format!("resize {w} {h}{pixels}\n");
            if pane.asked.as_ref() != Some(&resize) {
                if matches!(send_to(&directory.join("ctl"), resize.as_bytes()), Ok(n) if n == resize.len()) {
                    pane.asked = Some(resize);
                } else if held {
                    resize_pending = true;
                }
            }
            for y in 0..h {
                for x in 0..w {
                    let mut cell = pane.screen.cell_at(y, x).unwrap_or_else(|| blank(Style::default()));
                    // Half a wide character at the terminal's edge is drawn as a blank.
                    let cut = x + 1 == w && pane.screen.cell_at(y, x + 1).is_some_and(|next| next.width == Width::Tail);
                    cell = if cut { blank(cell.style) } else { cell };
                    // A character your terminal may draw wider than fux counts it (it may not join what
                    // fux joins) would there reach past the edge: a `?` stands in each of its columns.
                    let first = x - usize::from(cell.width == Width::Tail && x > 0);
                    // (A terminal that says it joins characters as fux does draws it as fux counts it.)
                    if let Some(whole) =
                        pane.screen.cell_at(y, first).filter(|c| spill(c.text) > 0 && self.joins.is_none())
                        && first + 1 + usize::from(whole.width == Width::Two) + spill(whole.text) > w
                    {
                        cell = CellRef { text: "?", width: Width::One, ..cell };
                    }
                    if let Some(slot) = back.get_mut(y * w + x) {
                        slot.set(cell);
                        slot.link = cell.link.map(|uri| {
                            self.links.get(uri).cloned().unwrap_or_else(|| {
                                let target: Rc<str> = uri.into();
                                self.links.insert(target.clone());
                                target
                            })
                        });
                    }
                }
            }
            // A pane whose program ended, or whose holder is gone, says so in its last row's corner.
            // (No `state` is a program that runs; with no holder, and no final word, the pane is lost.)
            let state = match (held, pane.state.as_str()) {
                (true, "") => String::new(),
                (false, "" | "hungup") => " lost ".into(),
                (_, state) => format!(" {state} "),
            };
            let state = cells(&state, colour(11, Some(236)));
            let room = state.len().min(w);
            let last = h.saturating_sub(1);
            put_cells(back.get_mut(last * w..(last + 1) * w).unwrap_or_default(), w - room, room, &state);
            // What the pane's program copies goes to this terminal's clipboard, once: when its `clipboard`
            // file is another than at the last look, the pane having been shown then too. Coming to a pane only
            // notes what is there. (Which copy it is is asked of the open file its bytes are then read from.)
            if self.copied.as_ref().is_none_or(|(at, old)| *at != directory || *old != clipboard) {
                let file = sys::open(directory.join("clipboard"), false);
                let stamp: Stamp = file.as_ref().ok().and_then(|file| file.metadata().ok()).map(stamp);
                let seen = self.copied.replace((directory.clone(), stamp));
                if seen.is_some_and(|(before, old)| before == directory && old != stamp)
                    && let (bytes, Ok(_)) = crate::read(file, 1 << 20)
                {
                    out.push_str(&format!("\x1b]52;c;{}\x07", base64_encode(&bytes)));
                }
            }
            title = Some(pane.title.clone()).filter(|title| !title.is_empty());
            if let Some((row, col)) = pane.screen.cursor.filter(|(row, col)| *row < h && *col < w) {
                cursor = format!("\x1b[{};{}H\x1b[{} q\x1b[?25h", row + 1, col + 1, pane.screen.shape.number());
            }
            // The outer terminal sends cursor and keypad keys the way the program asked for.
            cursor.push_str(if pane.screen.modes.app_cursor { "\x1b[?1h" } else { "\x1b[?1l" });
            cursor.push_str(if pane.screen.modes.app_keypad { "\x1b=" } else { "\x1b>" });
            // And reports the mouse when, and as far as, a living program asked (always in the SGR form),
            // tells it when this terminal's window gains and loses the keys, and tells keys as it asked
            // (the kitty protocol), if the terminal can.
            if held {
                if let Some(mouse) = pane.screen.modes.mouse.number() {
                    modes.push_str(&format!("\x1b[?{}h\x1b[?1006h", mouse.max(1000)));
                }
                wants_focus = pane.screen.modes.focus.then(|| directory.clone());
                keys = pane.screen.modes.keys;
            }
        }
        self.from = (!resize_pending).then_some(from);
        // A notice sits in the bottom right corner until the next key: what a script said, or that there are no panes.
        let hint = format!("no panes in {}: keys are scripts in {}", self.workspace, self.keys.display());
        let note = if current.is_none() && self.message.is_empty() { &hint } else { &self.message };
        if !note.is_empty() {
            let last = h.saturating_sub(1);
            let note = cells(&format!(" {note} "), colour(11, Some(236)));
            let room = note.len().min(w.saturating_sub(1));
            put_cells(
                back.get_mut(last * w..(last + 1) * w).unwrap_or_default(),
                w.saturating_sub(room + 1),
                room,
                &note,
            );
        }
        modes.push_str(if wants_focus.is_some() { "\x1b[?1004h" } else { "\x1b[?1004l" });
        self.tell(wants_focus);
        self.leave(current.as_deref());
        cursor.push_str(&format!("\x1b[={keys}u"));
        let mut style = None;
        let mut at = None;
        // The cells from here to `again` are sent whether they changed or not: a character before
        // them may have been drawn over them.
        let mut again = 0;
        // What a terminal would join to the character in the cell before it (half a flag to the
        // other half, anything to U+0600) is kept apart from it by U+200B, as in `screen.styled`:
        // a move of the cursor to where it is parts nothing. So every cell is its own character.
        let mut joiner = Joiner::default();
        // The link open on the terminal (OSC 8, its target checked as the pane's file was read) and its row: it
        // ends before a cell of another link or none, at its row's end and at the frame's.
        let mut link: Option<(&str, usize)> = None;
        for (i, (new, old)) in back.iter().zip(self.front.iter_mut()).enumerate() {
            let (x, y) = (i % w.max(1), i / w.max(1));
            (again, joiner) = if x == 0 { (0, Joiner::default()) } else { (again, joiner) };
            let mut chars = new.text.chars();
            let first = chars.next();
            let apart = first.is_some_and(|first| joiner.joins(first));
            if let Some(first) = first.filter(|_| apart) {
                joiner = Joiner::default();
                joiner.joins(first);
            }
            chars.for_each(|c| _ = joiner.joins(c));
            let same = new == old;
            if !same {
                old.clone_from(new);
            }
            if same && i >= again {
                continue;
            }
            if new.width == Width::Tail {
                continue;
            }
            let want = new.link.as_deref();
            if link.is_some_and(|(uri, row)| row != y || Some(uri) != want) {
                out.push_str("\x1b]8;;\x1b\\");
                link = None;
            }
            if let Some(uri) = want.filter(|_| link.is_none()) {
                out.push_str(&format!("\x1b]8;;{uri}\x1b\\"));
                link = Some((uri, y));
            }
            let place = format!("\x1b[{};{}H", y + 1, x + 1);
            // Anything but one ASCII character (one byte of UTF-8) is placed by its row and column, and
            // so is what follows it: your terminal's idea of a character's columns, or of what joins
            // what, may not be fux's.
            let ascii = new.text.len() == 1;
            // (The terminal is asked not to wrap, so that what it draws too wide at the screen's
            // edge stays on its row: every row starts with its place.)
            if at != Some(i) || !ascii || x == 0 {
                out.push_str(&place);
            }
            if style != Some(new.style) {
                new.style.sgr(&mut out);
                style = Some(new.style);
            }
            if apart {
                out.push('\u{200b}');
            }
            // A wide character that may come out narrower (one of several parts, an emoji) is
            // drawn over two blanks; the cells one may come out over are sent after it.
            if new.width == Width::Two && !plain(&new.text) {
                out.push_str("  ");
                out.push_str(&place);
            }
            out.push_str(&new.text);
            again = again.max(i + 1 + usize::from(new.width == Width::Two) + spill(&new.text));
            at = ascii.then_some(i + 1);
        }
        if link.is_some() {
            out.push_str("\x1b]8;;\x1b\\");
        }
        self.back = back;
        self.links.retain(|uri| Rc::strong_count(uri) > 1);
        // This terminal's title is the shown pane's; with none, it is what it was before the viewer.
        if title != self.title {
            out.push_str(&title.as_ref().map_or("\x1b[23;2t\x1b[22;2t".into(), |title| format!("\x1b]2;{title}\x07")));
            self.title = title;
        }
        if out.is_empty() && cursor == self.cursor && modes == self.modes {
            return Ok(false);
        }
        // (What the terminal is to report is said when it changes, not with every frame: a
        // terminal may answer the asking itself.)
        let set = if modes == self.modes { "" } else { modes.as_str() };
        self.write(format!("\x1b[?2026h\x1b[?25l{out}\x1b[m{cursor}{set}\x1b[?2026l"));
        (self.cursor, self.modes) = (cursor, modes);
        // The terminal is asked which flags of the kitty protocol it put in force: its answer comes after its
        // keys told the old way and before those told the new (one that knows none does not answer).
        if self.flags != keys && (self.flags | keys) & 1 != 0 {
            self.write("\x1b[?u".into());
        }
        self.flags = keys;
        Ok(true)
    }
}

/// Text of the viewer's own (a pane's state, a message) as cells: a control character becomes
/// `?`, and the rest is cut into characters as a pane's text is, by the emulator. So nothing from
/// a file's name or a script's words reaches the terminal as anything but text.
fn cells(text: &str, style: Style) -> Vec<Drawn> {
    let mut bytes = String::new();
    style.sgr(&mut bytes);
    let text: Vec<char> = text.chars().take(SIZE_MAX / 2).collect();
    bytes.extend(text.iter().map(|&c| if c.is_control() { '?' } else { c }));
    // One row with room for all of it and a column to spare, so that nothing wraps.
    let mut row = Term::new(2 * text.len() + 1, 1);
    row.feed(bytes.as_bytes());
    (0..row.shown().cursor().col()).filter_map(|x| row.shown().cell_at(0, x).map(Drawn::of)).collect()
}

/// A blank cell of `style`'s background.
fn blank(style: Style) -> CellRef<'static> {
    let mut blank = Style::default();
    blank.bg = style.bg;
    CellRef { text: " ", width: Width::One, style: blank, link: None }
}

/// A cell as drawn: its own copy of its text, the columns it takes, its looks and its link's target (one
/// copy, `View::links`, for every cell that has it; equal by the text).
#[derive(Clone, PartialEq)]
struct Drawn {
    text: String,
    width: Width,
    style: Style,
    link: Option<Rc<str>>,
}

impl Drawn {
    /// A cell of no link.
    fn of(cell: CellRef<'_>) -> Drawn {
        Drawn { text: cell.text.into(), width: cell.width, style: cell.style, link: None }
    }

    /// It is `cell` with no link (its text written over its own).
    fn set(&mut self, cell: CellRef<'_>) {
        self.text.clear();
        self.text.push_str(cell.text);
        (self.width, self.style, self.link) = (cell.width, cell.style, None);
    }
}

/// How many columns more than fux gives it another terminal may give a character.
fn spill(text: &str) -> usize {
    spread(text).saturating_sub(width(text))
}

/// Puts cells on a row from column `x`, at most `room` of them and none past
/// the row's end, which is all it can reach; a wide character that would be cut is a blank.
fn put_cells(row: &mut [Drawn], x: usize, room: usize, cells: &[Drawn]) {
    let room = room.min(row.len().saturating_sub(x));
    // What is written over the right half of a wide character takes its left half with it.
    if room > 0
        && row.get(x).is_some_and(|c| c.width == Width::Tail)
        && let Some(left) = row.get_mut(x.wrapping_sub(1))
    {
        left.set(blank(left.style));
    }
    for (i, (slot, cell)) in row.iter_mut().skip(x).zip(cells).take(room).enumerate() {
        let cut = i + 1 == room && cells.get(i + 1).is_some_and(|next| next.width == Width::Tail);
        match cut {
            true => slot.set(blank(cell.style)),
            false => slot.clone_from(cell),
        }
    }
}

/// The `colours` line for a holder: FG BG C0 to C15, each `#rrggbb`, or `-` when not known.
fn told(colours: &Colours) -> String {
    let all = [colours.foreground, colours.background].into_iter().chain(colours.palette);
    let words: Vec<String> = all.map(|c| c.map_or("-".into(), |[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))).collect();
    format!("colours {}\n", words.join(" "))
}

/// What a viewer asks its terminal, at its start, when its theme turns and when its size changes: the
/// default foreground and background (OSC 10, 11), palette 0 to 15 (OSC 4) and its cell in pixels (`CSI 16 t`),
/// then the device attributes, whose answer comes after theirs (a terminal that does not know one says nothing).
fn questions() -> String {
    let palette: String = (0..16).map(|n| format!("\x1b]4;{n};?\x1b\\")).collect();
    format!("\x1b]10;?\x1b\\\x1b]11;?\x1b\\{palette}\x1b[16t\x1b[c")
}

/// The viewer's questions about its terminal's colours and cell, one set out at most: when it was asked and what it
/// heard; whether they are to be asked again once it is over; and whether they are asked no more. A set is over at
/// the device attributes' answer, asked last, or at its deadline (`PROBE_WAIT`): a terminal that missed it cannot
/// tell where its answers (colours and cell) end, so it is asked no more. An answer when no set is out is no set's.
#[derive(Default)]
pub(crate) struct Probe {
    out: Option<(Instant, Colours, Option<Cell>)>,
    again: bool,
    done: bool,
}

impl Probe {
    /// Whether to ask now: not while a set is out (then once when it is over), nor once one missed its deadline.
    pub(crate) fn ask(&mut self, now: Instant) -> bool {
        self.again = self.out.is_some();
        let ask = !self.again && !self.done;
        self.out = self.out.or(ask.then(|| (now, Colours::default(), None)));
        ask
    }

    /// Keeps the cell heard (width, height in pixels) for the set out.
    pub(crate) fn hear_cell(&mut self, cell: Cell) {
        if let Some((.., heard)) = &mut self.out {
            *heard = Some(cell);
        }
    }

    /// Keeps a colour heard (0 the foreground, 1 the background, 2 + N palette N) for the set out.
    pub(crate) fn hear(&mut self, slot: usize, rgb: [u8; 3]) {
        let Some((_, colours, _)) = &mut self.out else { return };
        let slot = match slot {
            0 => Some(&mut colours.foreground),
            1 => Some(&mut colours.background),
            n => colours.palette.get_mut(n - 2),
        };
        if let Some(slot) = slot {
            *slot = Some(rgb);
        }
    }

    /// The set out is over when the device attributes' answer came (`answered`) or at its deadline at `now`:
    /// what it heard (the colours and the cell the terminal has now, none of what it did not answer), and whether
    /// the questions were asked again.
    pub(crate) fn over(&mut self, answered: bool, now: Instant) -> Option<(Colours, Option<Cell>, bool)> {
        let (_, heard, cell) = self.out.filter(|(since, ..)| answered || now.duration_since(*since) >= PROBE_WAIT)?;
        (self.out, self.done) = (None, !answered);
        Some((heard, cell, std::mem::take(&mut self.again) && self.ask(now)))
    }
}

/// What the start of the terminal's bytes is to the viewer: no answer about a colour or its cell (a key, then);
/// what may begin one if more comes at once; one begun, which waits for its end; or so many bytes
/// taken: a whole answer (the text between `ESC ]` or `ESC [` and its end), or one begun that turned out none.
#[derive(Debug, PartialEq)]
pub(crate) enum Reply<'a> {
    Key,
    Maybe,
    Begun,
    Taken(usize, Option<&'a [u8]>),
}

/// The terminal's answer about a colour at the start of `bytes`. It is begun by `ESC ] 10;`, `11;` or
/// `4;N;` (N 0 to 255); before that, what may still become such waits for more only while the terminal
/// sends more at once (`whole`: it did not), else it is keys (`ESC ]`: Alt-]). Begun, it waits for its end
/// however its bytes come, to its deadline (`late`: past it, it is dropped, and an ESC after it is a key): `rgb:`
/// and three parts of 1 to 4 hex digits parted by `/`, `rgba:` and four, or `#` and 3, 6, 9 or 12 hex digits, then
/// BEL or ST. The first byte that cannot go on with it ends it: what came before is dropped, and that byte and those
/// after it are keys. The answer about its cell (`CSI 16 t`) goes the same way: begun by `ESC [ 6 ; H ;`, then W,
/// then `t` (H and W 1 to 65535, with no 0 before them).
pub(crate) fn reply(bytes: &[u8], whole: bool, late: bool) -> Reply<'_> {
    type Grammar = (fn(&[u8]) -> Result<usize, bool>, fn(&[u8]) -> (usize, bool), &'static [&'static [u8]]);
    let (text, (head, value, ends)): (_, Grammar) = match (bytes.strip_prefix(b"\x1b]"), bytes.strip_prefix(b"\x1b[")) {
        (Some(text), _) => (text, (head, value, &[b"\x07", b"\x1b\\"])),
        (_, Some(text)) => (text, (cell_head, number_value, &[b"t"])),
        _ => return Reply::Key,
    };
    let start = match head(text) {
        Ok(start) => start,
        Err(maybe) => return if maybe && !whole { Reply::Maybe } else { Reply::Key },
    };
    let (fits, whole) = value(text.get(start..).unwrap_or_default());
    let (answer, at) = (text.get(..start + fits), 2 + start + fits);
    let rest = bytes.get(at..).unwrap_or_default();
    match ends.iter().find(|end| whole && rest.starts_with(end)) {
        Some(end) => Reply::Taken(at + end.len(), answer),
        None if !late && (rest.is_empty() || whole && ends.iter().any(|end| end.starts_with(rest))) => Reply::Begun,
        None if rest.is_empty() => Reply::Taken(bytes.len(), None),
        None => Reply::Taken(at, None),
    }
}

/// How many bytes at the start of `text` are a colour's value as `reply` takes it, or its start; and if whole.
fn value(text: &[u8]) -> (usize, bool) {
    let forms: [(&[u8], usize, usize); 3] = [(b"rgba:", 4, 4), (b"rgb:", 3, 4), (b"#", 1, 12)];
    let Some(&(form, parts, most)) = forms.iter().find(|(form, ..)| text.starts_with(form)) else {
        return (text.iter().zip(b"rgba:").take_while(|(a, b)| a == b).count(), false);
    };
    let mut at = form.len();
    for part in 1..=parts {
        let digits = text.iter().skip(at).take(most).take_while(|b| b.is_ascii_hexdigit()).count();
        at += digits;
        match (digits, part == parts, text.get(at)) {
            (1.., true, _) => return (at, most == 4 || digits % 3 == 0),
            (1.., false, Some(b'/')) => at += 1,
            _ => break,
        }
    }
    (at, false)
}

/// How many digits at the start of `text` are a number from 1 to 65535 with no 0 before it, or its start.
fn number(text: &[u8]) -> usize {
    let mut value = 0u32;
    let digits = text.iter().take_while(|b| {
        b.is_ascii_digit() && {
            value = value * 10 + u32::from(**b - b'0');
            (1..=65535).contains(&value)
        }
    });
    digits.count()
}

/// The length of what begins an answer about the cell at the start of `text` (`6;H;`); else whether it may yet.
fn cell_head(text: &[u8]) -> Result<usize, bool> {
    let Some(rest) = text.strip_prefix(b"6;") else { return Err(b"6;".starts_with(text)) };
    let digits = number(rest);
    match (digits, rest.get(digits)) {
        (1.., Some(b';')) => Ok(2 + digits + 1),
        (_, None) => Err(true),
        _ => Err(false),
    }
}

/// How many bytes at the start of `text` are a number as `reply` takes it (the cell's width), and if whole.
fn number_value(text: &[u8]) -> (usize, bool) {
    let digits = number(text);
    (digits, digits > 0)
}

/// The length of what begins an answer at the start of `text`; else whether it may yet.
fn head(text: &[u8]) -> Result<usize, bool> {
    const HEADS: [&[u8]; 3] = [b"10;", b"11;", b"4;"];
    let Some(rest) = text.strip_prefix(b"4;") else {
        return HEADS
            .iter()
            .take(2)
            .find(|head| text.starts_with(head))
            .map(|head| head.len())
            .ok_or_else(|| HEADS.iter().any(|head| head.starts_with(text)));
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let number = std::str::from_utf8(rest.get(..digits).unwrap_or_default()).ok().and_then(|n| n.parse::<u8>().ok());
    match (number.filter(|_| digits <= 3), rest.get(digits)) {
        (Some(_), Some(b';')) => Ok(2 + digits + 1),
        (number, None) => Err(digits == 0 || number.is_some()),
        _ => Err(false),
    }
}

/// Whether `bytes` begin with the terminal's own words: an answer about a colour (or what may become one), or a
/// report (the device attributes, its theme, a mode, its keys' flags, its window's focus, the mouse).
fn reported(bytes: &[u8], whole: bool) -> bool {
    let report =
        |name: &str| ["terminal:", "theme:", "mode:", "keys:", "focus:", "mouse:"].iter().any(|r| name.starts_with(r));
    reply(bytes, whole, false) != Reply::Key
        || unended(bytes).is_some()
        || keys::next(bytes, whole).is_some_and(|(_, name, _)| report(&name))
}

/// The length of a report of the terminal's (`ESC [ ?` or `ESC [ <`, then parameters) at the start of `bytes` that
/// has not ended: none came yet that ends it, or the next byte cannot go on with it.
fn unended(bytes: &[u8]) -> Option<usize> {
    let rest = bytes.strip_prefix(b"\x1b[?").or_else(|| bytes.strip_prefix(b"\x1b[<"))?;
    let length = 3 + rest.iter().take_while(|b| (0x20..0x40).contains(*b)).count();
    (!bytes.get(length).is_some_and(|b| (0x40..0x7f).contains(b))).then_some(length)
}

/// Writes to a pane's FIFO (`in`, `ctl`) without waiting: to the FIFO that has the name, and to
/// nothing else that has it (a link there leads anywhere, and a file there would be written into).
fn send_to(path: &Path, bytes: &[u8]) -> io::Result<usize> {
    sys::open_fifo(path)?.write(bytes)
}

/// Types bytes of the viewer's own into a pane, a key's release or a focus report, without waiting.
fn put(pane: &Path, bytes: &[u8]) {
    let _ = send_to(&pane.join("in"), bytes);
}

/// How a pane's program asks for its input (pastes marked, the mouse, the focus, keys), as its
/// `modes` file says now: what is typed is sent by this, not by what was last drawn.
fn asks(directory: &Path) -> Modes {
    Modes::parse(&text(&directory.join("modes"), 256))
}

/// Whether a pane's program asks to be told of keys let go and held (flag 2 of the `keys` word in
/// `modes`), as the file says now.
fn releases(directory: &Path) -> bool {
    asks(directory).keys & 2 != 0
}

/// A pane's `generation` as a look finds it: which file, and whether its number is odd (its holder is
/// writing), which is read when the file is another than the one `known`.
fn generation(directory: &Path, known: (Stamp, bool)) -> (Stamp, bool) {
    let stamp = fs::metadata(directory.join("generation")).ok().filter(fs::Metadata::is_file).map(stamp);
    let odd = || text(&directory.join("generation"), 32).trim().parse::<u64>().is_ok_and(|number| number % 2 == 1);
    (stamp, if stamp == known.0 { known.1 } else { odd() })
}

impl Pane {
    /// Reads the pane if its `generation` file changed (`seen`: the file as the frame found it; a holder
    /// writes it last). What was read is kept only if it is the same file afterwards: then every file is of
    /// one round. (In a folder made by hand they may disagree: the rows are the lines there are, the cursor inside.)
    fn read(&mut self, directory: &Path, seen: Stamp, held: bool) {
        if self.seen == Some(seen) {
            return;
        }
        let colours = self.colours.clone();
        let new = Pane { seen: Some(seen), looked: self.looked, asked: self.asked.clone(), colours, ..Pane::default() };
        let last = std::mem::replace(self, new);
        let fact = |name: &str, most: u64| text(&directory.join(name), most);
        let numbers = |text: &str| {
            text.split_whitespace().map(|n| n.parse::<usize>().unwrap_or(SIZE_MAX + 1)).collect::<Vec<_>>()
        };
        let styled = fact("shown/screen.styled", STYLED_MAX);
        self.size = match numbers(&fact("size", 64)).as_slice() {
            [cols @ 1..=SIZE_MAX, rows @ 1..=SIZE_MAX] => (*cols, *rows),
            _ => (0, 0),
        };
        let cols = if self.size.0 == 0 { SIZE_MAX } else { self.size.0 };
        self.screen = Shown::read(&styled, cols, &fact("shown/cursor", 64), &fact("modes", 256));
        self.state = fact("state", 64).trim_end().to_string();
        let title = fact("title", 1024);
        self.title = title.lines().next().unwrap_or_default().chars().filter(|c| !c.is_control()).take(256).collect();
        // (Nor is a first read kept that was taken while a living holder was writing.)
        let now = generation(directory, last.looked);
        if now.0 != seen || now.1 && held {
            *self = last;
        }
    }
}
