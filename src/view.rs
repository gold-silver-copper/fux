//! The viewer: one more client. It shows one pane at a time on the whole terminal: the focused
//! tab of a workspace (its panes, in the order they were born), or a pane a key script asked it
//! to `show`. It draws that pane from the files of the screen it shows (`shown/screen.styled`),
//! sends what is typed to its `in`, and runs the script `keys/KEY` for a key that has one. It
//! keeps nothing the files do not say, except which workspace it shows and which tab has the focus.

use crate::keys::{self, Answer, Input, Phase, Report};
use crate::sys::{self, Winsize};
use crate::term::files::{Ctl, Shown};
use crate::term::sixel;
use crate::term::{
    CellPx, CellRef, Colours, Modes, MouseMode, PICTURE_MAX, SIZE_MAX, Slot, Style, Term, Width, base64_encode,
};
use crate::width::{Joiner, plain, spread, width};
use crate::{Stamp, is_name, stamp, text};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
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
/// The largest pane (`SIZE_MAX`) as a terminal's size counts.
const LARGEST: u16 = 500;
const _: () = assert!(LARGEST as usize == SIZE_MAX);
const SCRIPT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the start of an escape sequence waits for the rest of it: after that an ESC by
/// itself is the Escape key.
pub(crate) const ESCAPE_WAIT: Duration = Duration::from_millis(4);
/// How long the viewer's questions about its terminal's colours wait for their answers, and an answer
/// begun (or, in the kitty protocol, any escape sequence) waits for its end.
const PROBE_WAIT: Duration = Duration::from_secs(10);
/// For how long after a key went to a pane its echo is looked for every millisecond.
const ECHO_WAIT: Duration = Duration::from_millis(40);
/// How often the tabs and their notices are looked at when the workspace's folder seems unchanged.
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// The most bytes of pictures in one frame, and so in a viewer's memory.
const FRAME_PICTURES_MAX: usize = 4 * PICTURE_MAX;

/// Which part of which picture: the file, as it was written, and the pixels the terminal has for
/// it, counted in this terminal's cells: how many rows of its pixels are above the screen, and
/// how many pixels wide and high the terminal is from the picture's corner on.
type PartKey = (PathBuf, Stamp, [usize; 3]);

/// What is drawn of a picture: the sixel, and how many pixels wide and high it is; or nothing.
type Sixel = Option<(String, usize, usize)>;

/// A picture on the terminal: its part, and the column, row, columns and rows of what is drawn of it.
type DrawnPic = (PartKey, usize, usize, usize, usize);

/// What is drawn of a picture in the pixels the terminal has for it, and how many pixels wide and
/// high that is: the picture as it is, unread, if its pixels are square and all of them are in
/// the terminal, and else the part of it that is, cut out of it. Nothing, if the file is not one
/// whole sixel picture or none of it is in the terminal; or why it is not drawn, in a few words.
pub fn part((path, _, [top, wide, high]): &PartKey) -> Result<Sixel, &'static str> {
    if *wide == 0 || *high == 0 {
        return Err("the terminal does not say how many pixels a cell has");
    }
    let (bytes, Ok(_)) = crate::read(sys::open_regular(path), PICTURE_MAX as u64 + 9) else { return Ok(None) };
    if bytes.len() > PICTURE_MAX + 8 {
        return Err("its file is over 4 MiB");
    }
    // Only one whole sixel picture is passed on: nothing else in the file can reach the terminal.
    let inside = bytes.strip_prefix(b"\x1bP").and_then(|rest| rest.strip_suffix(b"\x1b\\"));
    let inside = inside.filter(|inside| Term::is_sixel(inside));
    let Some(inside) = inside else { return Ok(None) };
    let (w, h, square) = sixel::size(inside);
    let (wide, high) = (w.min(*wide), h.saturating_sub(*top).min(*high));
    let sixel = if square && (*top, wide, high) == (0, w, h) {
        String::from_utf8_lossy(inside).into_owned()
    } else {
        sixel::cut(inside, [0, *top, wide, high], PICTURE_MAX)?
    };
    Ok((wide > 0 && high > 0 && !sixel.is_empty()).then_some((sixel, wide, high)))
}

/// When a picture's file was written, to draw it anew when it is another: of the file that has the
/// name, and of nothing a link of that name leads to (which is no picture: `sys::open_regular`).
pub fn written(file: &Path) -> Stamp {
    fs::symlink_metadata(file).ok().filter(fs::Metadata::is_file).map(stamp)
}

/// What a frame is drawn from, other than the terminal's size.
#[derive(PartialEq)]
struct From {
    /// The pane shown.
    pane: Option<PathBuf>,
    message: String,
    /// Whether the terminal draws sixel, joins characters as fux does, and whether its window has the keys.
    sixel: bool,
    joins: bool,
    window: bool,
    /// The pane's `generation` file (a holder writes it last in each round), and whether its holder lives.
    seen: Stamp,
    held: bool,
    clipboard: Stamp,
    /// The terminal's cell in pixels and colours (the pane is told them), and each picture's file stamp.
    cell: Option<CellPx>,
    cell_px: Option<CellPx>,
    colours: Option<Colours>,
    pictures: Vec<Stamp>,
}

/// What the viewer knows of the pane it shows: its folder (the name it has and which folder that was), and its last
/// screen, read from the files.
#[derive(Default)]
struct Pane {
    path: PathBuf,
    folder: Option<Folder>,
    /// The pane's `generation` file when its files were last read.
    seen: Seen,
    /// That file as the last look found it (absent, even, or odd): read again when it is another.
    looked: Gen,
    screen: Shown,
    state: String,
    /// Pictures on the screen: file, row, column, and how many rows of its pixels are above the screen.
    pictures: Vec<(String, [usize; 3])>,
    /// The `resize` last asked for (the size, and the cell in pixels if known): asked again only when it is
    /// another (or the pane is come back to), not fought over.
    asked: Option<Ctl>,
    /// The colours last sent to it.
    colours: Option<Colours>,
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
pub(crate) struct Own(pub(crate) PathBuf);
impl Drop for Own {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct View {
    session: PathBuf,
    workspace: String,
    keys: PathBuf,
    tty: File,
    /// What goes to the terminal is written by a thread of its own, so that a terminal that
    /// reads slowly holds up the frames and not the keys: the way to it, and how much of what
    /// was sent there it has not said it has written yet.
    out: mpsc::Sender<String>,
    pub(crate) unwritten: usize,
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
    pane: Pane,
    message: String,
    /// Whether the terminal said it draws sixel pictures (DA1 `4`).
    sixel: bool,
    /// The pictures on the terminal now.
    drawn: Vec<DrawnPic>,
    /// What the last frame had of each picture, by its part: the sixel to draw (the picture's own
    /// if all of it fits, else what was cut out of it) and its pixel size; or nothing.
    parts: Vec<(PartKey, Sixel)>,
    /// The questions about the terminal's colours and cell, asked one set at a time, and what they last found.
    pub(crate) asking: Probe,
    /// Since when the bytes at the start of `carry` wait for more (an answer begun, a sequence not whole), and how many.
    held: Option<(Instant, usize)>,
    /// The kitty protocol's flags last put in force on the terminal (asked back, `CSI ? u`, with flag 1 in or
    /// out), and whether it said its keys come in that protocol's form (flag 1): no key is then a lone ESC.
    flags: u8,
    kitty: bool,
    /// The keys that are down, as far as the terminal tells, whose press went to a pane: which
    /// pane, and which folder that was. Any other is the viewer's own to its end.
    down: Vec<(keys::Key, (PathBuf, Folder))>,
    /// Whether the terminal joins characters into clusters as fux does (its mode 2027), and who turned that on.
    joins: Joins,
    /// The pane that was told it has the keys (it asked to be told: mode 1004).
    pub(crate) told_focus: Option<PathBuf>,
    /// Each tab's `notice` file stamp as last looked at.
    notices: HashMap<String, Stamp>,
    cursor: String,
    /// What the terminal was last asked to report (the mouse, its window's focus).
    modes: String,
    /// Whether the terminal's window has the keys, as far as it told.
    window: bool,
    /// The pane shown at the last look, and its `clipboard` file as it was then.
    copied: Option<(PathBuf, Stamp)>,
    /// The title this viewer gave its own terminal, if any.
    title: Option<String>,
    pub(crate) carry: Vec<u8>,
    typed: Vec<u8>,
    /// When a key last went to a pane: its echo is looked for often for a moment after.
    keyed: Option<Instant>,
    /// While a paste comes in: whether its pane wants it marked (it ends as it began).
    pasting: Option<bool>,
    /// The key scripts that still run. And how many were given a folder: the next one's is that number.
    scripts: Vec<Script>,
    ran: usize,
    /// The viewer's folder in the session, `.view.XXXXXX`: its FIFO (`ctl`), where it was started (`cwd`).
    own: Own,
    ctl_line: Vec<u8>,
    #[cfg(test)]
    pub(crate) hook: Option<Vec<PathBuf>>,
}

/// Whether the terminal joins characters as fux does: no (or it has not said), it did already, or this viewer turned it on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Joins {
    No,
    Theirs,
    Ours,
}

/// How keys wait on a running script: until its deadline, paused while a pane it showed is shown, or done.
#[derive(Clone, Copy)]
enum Wait {
    Until(Instant),
    Showed,
    Done,
}

/// A key script that still runs, with its folder (removed when it is let go) and how keys wait for it.
struct Script {
    child: Child,
    _own: Own,
    wait: Wait,
}

/// What puts the terminal back when the viewer leaves, however it leaves short of being killed;
/// its mode is put back after it. (The cursor's shape is put to the terminal's own, not to what
/// another program may have made it before.)
const LEAVING: &[u8] = b"\x1b]8;;\x1b\\\x1b[?2031l\x1b[?2004l\x1b[?1004l\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1l\x1b>\x1b[0 q\x1b[m\x1b[?25h\x1b[?7h\x1b[<u\x1b[?1049l\x1b[23;2t";

/// What a viewer with no terminal says: here, and before a folder is made for a path it was given.
pub const NO_TERMINAL: &str = "the viewer needs a terminal on its standard input";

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
    let own = crate::unique(&session, ".view.").map(Own).map_err(|e| format!("{}: {e}", session.display()))?;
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
    let mut view = View::new((session, workspace, keys, own), tty, out, size);
    // (The terminal is asked to say when its theme turns, mode 2031, its colours and its cell, the device attributes last.)
    view.asking.ask(Instant::now());
    let asks = format!("\x1b[?2027$p\x1b[?2031h{}", questions());
    view.write(format!("\x1b[22;2t\x1b[?1049h\x1b[2J\x1b[?2004h\x1b[?7l\x1b[>u{asks}"));
    let result = view.run(&ctl, &wrote);
    // The keys leave with the viewer: a key that is down in a pane is let go there.
    view.leave(None);
    // The pane that was told it has the keys is told that it has them no more.
    view.tell(None);
    if view.joins == Joins::Ours {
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
    pub(crate) fn new(d: (PathBuf, String, PathBuf, Own), tty: File, out: mpsc::Sender<String>, size: Winsize) -> Self {
        Self {
            session: d.0,
            workspace: d.1,
            sixel: false,
            drawn: Vec::new(),
            parts: Vec::new(),
            asking: Probe::new(size),
            held: None,
            flags: 0,
            kitty: false,
            keys: d.2,
            tty,
            out,
            unwritten: 0,
            size: Winsize { cols: size.cols.min(LARGEST), rows: size.rows.min(LARGEST), ..size },
            front: Vec::new(),
            back: Vec::new(),
            links: HashSet::new(),
            from: None,
            tabs: Vec::new(),
            listed: None,
            focus: None,
            shown: Vec::new(),
            pane: Pane::default(),
            message: String::new(),
            down: Vec::new(),
            joins: Joins::No,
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
            own: d.3,
            ctl_line: Vec::new(),
            #[cfg(test)]
            hook: None,
        }
    }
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
            self.scripts.retain_mut(|script| !matches!(script.child.try_wait(), Ok(Some(_))));
            for s in self.scripts.iter_mut().filter(|s| matches!(s.wait, Wait::Until(at) if at.elapsed() > SCRIPT_WAIT))
            {
                (self.message, s.wait) =
                    ("a key script is still running: keys no longer wait for it".into(), Wait::Done);
            }
            let n = (&*ctl).read(&mut buffer).unwrap_or(0);
            for line in crate::lines(&mut self.ctl_line, buffer.get(..n).unwrap_or(&[]), LINE_MAX) {
                match line.as_deref().map(str::trim) {
                    Some("quit") => return Ok(()),
                    None => self.message = format!("a line over {LINE_MAX} bytes from a key script was dropped"),
                    Some(line) => self.command(line),
                }
            }
            self.probed(false, Instant::now());
            if self.frame(Instant::now)? || n > 0 {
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
            let timeout = if self.carry.is_empty() || rest.is_zero() {
                timeout
            } else {
                i32::try_from(rest.as_millis() + 1).unwrap_or(i32::MAX)
            };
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
                self.keys(heard.elapsed() >= ESCAPE_WAIT, Instant::now);
            }
        }
    }

    /// Whether the keys wait: for every script started that neither ended, showed a pane nor ran two seconds.
    fn waiting(&self) -> bool {
        #[cfg(test)]
        let false = self.hook.as_ref().is_some_and(|ran| !ran.is_empty()) else { return true };
        self.scripts.iter().any(|script| matches!(script.wait, Wait::Until(_)))
    }
    #[cfg(test)]
    pub(crate) const WAITING: fn(&Self) -> bool = Self::waiting;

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
            let after = self.focus.as_ref().and_then(|focus| {
                had.iter().skip_while(|name| *name != focus).skip(1).find(|name| self.tabs.contains(name))
            });
            self.focus =
                after.or_else(|| self.focus.as_ref().and_then(|_| self.tabs.last())).or(self.tabs.first()).cloned();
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
                let at = self.tabs.iter().position(|name| Some(name) == self.focus.as_ref());
                self.focus =
                    at.and_then(|at| self.tabs.get((at + by) % self.tabs.len()).cloned()).or(self.focus.take());
            }
            ("show", dir)
                if let Some(folder) =
                    Folder::of(Path::new(dir)).filter(|f| f.0.is_some() && Path::new(dir).is_absolute()) =>
            {
                // On top of what was shown, which is shown again once this one ends (a pane is on it once).
                self.shown.retain(|(_, was)| *was != folder);
                self.shown.push((dir.into(), folder));
                // The keys are the shown pane's now: they wait for no script while it is shown.
                for script in self.scripts.iter_mut().filter(|s| matches!(s.wait, Wait::Until(_))) {
                    script.wait = Wait::Showed;
                }
            }
            ("show", dir) => self.message = format!("no pane {dir}"),
            _ => self.message = line.chars().filter(|c| !c.is_control()).take(200).collect(),
        }
    }

    // ---- keys ------------------------------------------------------------

    /// Takes the keys out of what was typed. With `whole`, nothing more came
    /// for a moment, so a lone ESC is the Escape key.
    pub(crate) fn keys(&mut self, whole: bool, now: impl Fn() -> Instant) {
        let bytes = std::mem::take(&mut self.carry);
        // The keys are for the pane shown now, which a command may have changed since it was last drawn.
        self.list(false);
        self.end_show();
        let has = self.current();
        // (And a key still down in the pane that had them is let go there, before what comes
        // of it now is looked at.)
        self.leave(has.as_deref());
        let since = self.held.take();
        // Bytes held past their deadline are judged as they stand, by themselves (whole), before any that came
        // after them: those are judged on their own, never taken as their rest. (What would wait even so, a key's
        // sequence cut short, goes on with them.)
        let mut old = since.filter(|(at, _)| now().duration_since(*at) >= PROBE_WAIT).map(|(_, length)| length);
        let (mut at, mut waits) = (0, false);
        while let Some(all) = bytes.get(at..).filter(|rest| !rest.is_empty()) {
            old = old.filter(|&old| at < old);
            let rest = all.get(..old.map_or(all.len(), |old| old - at)).unwrap_or(all);
            if let Some(marked) = self.pasting {
                let rest = all;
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
            // (Every part of what was held past its deadline is late: an answer begun in it never waits, and an
            // ESC held in it is let go.)
            let edge = match (old.is_some(), whole && !self.kitty) {
                (true, _) => keys::Edge::Late,
                (false, true) => keys::Edge::Pause,
                (false, false) => keys::Edge::More,
            };
            let (length, input) = match keys::read(rest, edge) {
                keys::Read::Input(length, input) => (length, input),
                keys::Read::Wait if old.take().is_some() => continue,
                keys::Read::Wait => {
                    waits = true;
                    break;
                }
                keys::Read::Answer(length, answer) => {
                    self.asking.hear(answer);
                    at += length;
                    continue;
                }
                keys::Read::Drop(length) => {
                    at += length;
                    continue;
                }
            };
            let raw = rest.get(..length).unwrap_or(&[]);
            at += length;
            match input {
                Input::Key(name, _) if name == "paste-start" => {
                    // (Whether its program wants a paste marked is read when the paste begins, and kept: it ends as it began.)
                    let marked = has.as_deref().is_some_and(|pane| asks(pane).paste);
                    self.pasting = Some(marked);
                    self.typed.extend_from_slice(if marked { raw } else { &[] });
                }
                Input::Key(name, event) => self.key(&name, raw, event, has.as_deref()),
                Input::Report(Report::Mouse { button, x, y, release }) => {
                    self.mouse((button, x, y, release), has.as_deref());
                }
                // (It was asked last of a set of questions: its answer ends that set.)
                Input::Report(Report::Attributes(sixel)) => {
                    self.sixel = sixel;
                    self.probed(true, now());
                }
                // The window's own focus: for the pane shown, if it asked to be told.
                Input::Report(Report::Focus(window)) => {
                    self.window = window;
                    if let Some(pane) = self.told_focus.clone().filter(|pane| asks(pane).focus) {
                        self.send();
                        put(&pane, raw);
                    }
                }
                // The terminal's answer about joining characters into clusters (mode 2027): set (1,
                // or 3 for good) or not set but known (2), which is then turned on.
                Input::Report(Report::Mode(2027, state)) if self.joins == Joins::No => {
                    self.joins = match state {
                        2 => Joins::Ours,
                        1 | 3 => Joins::Theirs,
                        _ => Joins::No,
                    };
                    if self.joins == Joins::Ours {
                        self.write("\x1b[?2027h".into());
                    }
                }
                // The kitty protocol's flags in force on the terminal: from here on its keys come so.
                Input::Report(Report::Keys(kitty)) => self.kitty = kitty,
                // The terminal's theme turned dark or light, mode 2031: its colours are asked again.
                Input::Report(Report::Theme) => self.ask(now()),
                // (Any other report, or one cut short that a key ended, is no key either.)
                Input::Report(_) => {}
            }
            if self.waiting() {
                break;
            }
        }
        // What was held past its deadline and is not judged yet (a script runs) is past it still, whatever comes
        // after it; what waits for more has waited since it first did.
        self.held = match (old.filter(|&old| at < old), since) {
            (Some(old), Some((since, _))) => Some((since, old - at)),
            _ if waits => {
                let since = since.map(|(since, _)| since).filter(|_| at == 0);
                Some((since.unwrap_or_else(now), bytes.len() - at))
            }
            _ => None,
        };
        self.carry = bytes.get(at..).unwrap_or(&[]).to_vec();
        self.send();
    }

    /// The set of questions that waits is over when the device attributes' answer came (`answered`) or
    /// at its deadline: a set asked meanwhile is asked now.
    pub(crate) fn probed(&mut self, answered: bool, now: Instant) {
        if self.asking.over(answered, now) {
            self.write(questions());
        }
    }

    /// Asks the terminal its questions, at the size it was last seen to have: now, or once the set out is over.
    pub(crate) fn ask(&mut self, now: Instant) {
        if self.asking.ask(now) {
            self.write(questions());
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
    /// as a bell, words as a notice) and said in the corner.
    /// (At the `first` look at a workspace, what is there is old, and is not rung.)
    fn notices(&mut self, directory: &Path, first: bool) {
        if self.notices.len() > 4000 {
            self.notices.clear();
        }
        for name in self.tabs.clone() {
            let file = directory.join(&name).join("notice");
            let named: Stamp = fs::metadata(&file).ok().filter(|m| m.is_file()).map(stamp);
            if self.notices.get(&name) == Some(&named) {
                continue;
            }
            // (Which notice it is is asked of the open file its words are read from; of its name where none opens.)
            let file = sys::open(&file, false);
            let stamp = file.as_ref().map_or(named, |f| f.metadata().ok().filter(|m| m.is_file()).map(stamp));
            self.notices.insert(name.clone(), stamp);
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
        if let Some(event) = event {
            let same = |key: &keys::Key| *key == event.key || Some(*key) == event.shifted;
            let went = self.down.iter().find(|(key, _)| same(key)).map(|(_, went)| went.clone());
            if event.phase != Phase::Repeat {
                self.down.retain(|(key, _)| !same(key));
            }
            match (event.phase, went) {
                (Phase::Press, _) => {}
                (Phase::Repeat | Phase::Release, Some((pane, folder))) => return self.pass(&pane, &folder, raw),
                (Phase::Repeat | Phase::Release | Phase::Other, _) => return,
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
        if let Some((event, went)) = event.zip(went) {
            let extra = (self.down.len() + 1).saturating_sub(64);
            self.down.drain(..extra);
            self.down.push((event.key, went));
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

    /// A mouse report from the terminal (its button, its column and row, whether a release): for the pane shown, in
    /// the form it asked for, if it asked.
    fn mouse(&mut self, (button, x, y, release): (usize, usize, usize, bool), has: Option<&Path>) {
        let Some(pane) = has else { return };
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
        #[cfg(test)]
        if let Some(ran) = &mut self.hook {
            return ran.push(file.to_path_buf());
        }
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
        for (name, size) in [("COLUMNS", now.cols.min(LARGEST)), ("LINES", now.rows.min(LARGEST))] {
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
            Ok(child) => self.scripts.push(Script { child, _own: folder, wait: Wait::Until(Instant::now()) }),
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
            for script in self.scripts.iter_mut().filter(|s| matches!(s.wait, Wait::Showed)) {
                script.wait = Wait::Until(Instant::now());
            }
        }
    }

    // ---- drawing ---------------------------------------------------------

    /// Looks at the files and draws what changed. Says whether anything did.
    pub(crate) fn frame(&mut self, now: impl Fn() -> Instant) -> io::Result<bool> {
        // One frame at a time: while the terminal is still reading the last, the next one waits
        // (and is then of what the pane shows by then), and the keys do not.
        if self.unwritten > 0 {
            return Ok(false);
        }
        let mut size = sys::winsize(&self.tty)?;
        if self.asking.seen(size, now()) {
            self.write(questions());
        }
        let cell = self.asking.cell();
        let cell_px = cell.or_else(|| CellPx::new(size.xpixel / size.cols.max(1), size.ypixel / size.rows.max(1)));
        // A terminal larger than the largest pane is drawn in its top left corner.
        (size.cols, size.rows) = (size.cols.min(LARGEST), size.rows.min(LARGEST));
        let (w, h) = (usize::from(size.cols), usize::from(size.rows));
        // (The first frame has nothing drawn before it, and draws everything as at a new size.)
        let cleared = size != self.size || self.front.len() != w * h;
        self.list(false);
        self.end_show();
        let current = self.current();
        // (With no pane to look at, none was looked at last: what it copies meanwhile is old when it is come back to.)
        self.copied = self.copied.take().filter(|_| current.is_some());
        // Another folder under the path, or another path: another pane, of which nothing is known yet.
        let folder = current.as_deref().and_then(Folder::of);
        if current.as_ref() != Some(&self.pane.path) || folder != self.pane.folder {
            self.pane = Pane { path: current.clone().unwrap_or_default(), folder, ..Pane::default() };
            self.from = None;
        }
        let directory = self.pane.path.clone();
        // (Whether its holder lives is whether anything reads its `in`. While it is in the middle of
        // writing, a pane is as it was last read.)
        let held = current.is_some() && sys::open_fifo(directory.join("in")).is_ok();
        let pane = &mut self.pane;
        pane.looked = generation(&directory, pane.looked);
        let seen = match pane.seen {
            Seen::Read(seen) if pane.looked.is_some_and(|(_, odd)| odd) && held => seen,
            _ => pane.looked.map(|(s, _)| s),
        };
        let clipboard = current.as_ref().and_then(|dir| fs::metadata(dir.join("clipboard")).ok()).map(stamp);
        let colours = self.asking.colours();
        let pic_stamps: Vec<Stamp> =
            self.pane.pictures.iter().map(|(file, _)| written(&directory.join(file))).collect();
        let (pane, message, joins) = (current.clone(), self.message.clone(), self.joins != Joins::No);
        let mut from = From {
            pane,
            message,
            sixel: self.sixel,
            joins,
            window: self.window,
            seen,
            held,
            clipboard,
            cell,
            cell_px,
            colours,
            pictures: pic_stamps,
        };
        if !cleared && self.from.as_ref() == Some(&from) {
            return Ok(false);
        }
        if current.is_some() {
            self.pane.read(seen, held);
            // A freshly shown pane whose holder was mid-round has no snapshot yet: keep the
            // previous frame on screen rather than flash a blank one, and try again on the next tick.
            if self.pane.seen == Seen::Never {
                return Ok(true);
            }
            from.pictures = self.pane.pictures.iter().map(|(file, _)| written(&directory.join(file))).collect();
        }
        if cleared {
            self.size = size;
            self.front = vec![Drawn::of(CellRef { text: "\u{1}", ..blank(Style::default()) }); w * h];
            self.drawn.clear();
        }
        // (All of it in one synchronized update, the cursor hidden meanwhile.)
        const BEGIN: &str = "\x1b[?2026h\x1b[?25l";
        let mut out = String::from(BEGIN);
        if cleared {
            out.push_str("\x1b[m\x1b[2J");
        }
        let mut back = std::mem::take(&mut self.back);
        back.resize_with(w * h, || Drawn::of(blank(Style::default())));
        let mut modes = String::from("\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l");
        let mut pictures: Vec<DrawnPic> = Vec::new();
        let (mut parts, mut refused, mut pic_bytes) = (Vec::new(), Vec::<String>::new(), 0usize);
        let (mut cursor, title, wants_focus, keys, pending) = if current.is_some() {
            let pane = &mut self.pane;
            let mut pending = false;
            // The pane shown is told this terminal's colours (all `-` when it answered none) once its first set of
            // questions is over, and again when another set gives others: as with its size, the last viewer to show a pane is the one it hears.
            if held && let Some(colours) = colours.filter(|c| pane.colours != Some(*c)) {
                if order(&directory, &Ctl::Colours(colours)) {
                    pane.colours = Some(colours);
                } else {
                    pending = true;
                }
            }
            // The pane shown is asked to take the whole terminal's size, and its cell in pixels or none (the pane
            // may have another's, of the same size: it is asked all the same), once each time that is another.
            // (A terminal of no rows or no columns has no size a pane can take: it is asked none.)
            let side = std::num::NonZeroU16::new;
            let resize = side(size.cols).zip(side(size.rows)).map(|(cols, rows)| Ctl::Resize { cols, rows, cell });
            if let Some(resize) = resize.filter(|resize| pane.asked.as_ref() != Some(resize)) {
                if order(&directory, &resize) {
                    pane.asked = Some(resize);
                } else if held {
                    pending = true;
                }
            }
            for (y, row) in back.chunks_mut(w.max(1)).enumerate() {
                for (x, slot) in row.iter_mut().enumerate() {
                    let mut cell = fit_cell(pane.screen.cell_at(y, x), || pane.screen.cell_at(y, x + 1), x + 1 == w);
                    // A character your terminal may draw wider than fux counts it (it may not join what
                    // fux joins) would there reach past the edge: a `?` stands in each of its columns.
                    // (A terminal that says it joins characters as fux does draws it as fux counts it.)
                    let first = x - usize::from(cell.width == Width::Tail && x > 0);
                    if self.joins == Joins::No
                        && let Some(whole) = if first == x { Some(cell) } else { pane.screen.cell_at(y, first) }
                        && let spill @ 1.. = spill(whole.text)
                        && first + 1 + usize::from(whole.width == Width::Two) + spill > w
                    {
                        cell = CellRef { text: "?", width: Width::One, ..cell };
                    }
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
            // A pane whose program ended, or whose holder is gone, says so in its last row's corner.
            // (No `state` is a program that runs; with no holder, and no final word, the pane is lost.)
            let state = match (held, pane.state.as_str()) {
                (true, "") => "",
                (false, "" | "hungup") => "lost",
                (_, state) => state,
            };
            note(&mut back, w, state, 0);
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
                    let _ = write!(out, "\x1b]52;c;{}\x07", base64_encode(&bytes));
                }
            }
            let title = Some(pane.title.clone()).filter(|title| !title.is_empty());
            let mut cursor = String::new();
            if let Some((row, col)) = pane.screen.cursor.filter(|(row, col)| *row < h && *col < w) {
                let _ = write!(cursor, "\x1b[{};{}H\x1b[{} q\x1b[?25h", row + 1, col + 1, pane.screen.shape.number());
            }
            // The outer terminal sends cursor and keypad keys the way the program asked for.
            cursor.push_str(if pane.screen.modes.app_cursor { "\x1b[?1h" } else { "\x1b[?1l" });
            cursor.push_str(if pane.screen.modes.app_keypad { "\x1b=" } else { "\x1b>" });
            // And reports the mouse when, and as far as, a living program asked (always in the SGR form),
            // tells it when this terminal's window gains and loses the keys, and tells keys as it asked
            // (the kitty protocol), if the terminal can.
            let (wants_focus, keys) = if held {
                if let Some(mouse) = pane.screen.modes.mouse.number() {
                    let _ = write!(modes, "\x1b[?{}h\x1b[?1006h", mouse.max(1000));
                }
                (pane.screen.modes.focus.then(|| directory.clone()), pane.screen.modes.keys)
            } else {
                (None, 0)
            };
            let px = cell_px.map_or((0, 0), |c| (usize::from(c.w.get()), usize::from(c.h.get())));
            for (file, [row, col, above]) in &pane.pictures {
                // None is drawn on the terminal's last row: a terminal may put the cursor under a
                // picture, and scroll everything to do so.
                let below = h.saturating_sub(1).saturating_sub(*row);
                let beside = w.saturating_sub(*col);
                if !self.sixel || !file.ends_with(".sixel") || beside == 0 || below == 0 {
                    continue;
                }
                let path = directory.join(file);
                let key: PartKey = (path.clone(), written(&path), [*above, beside * px.0, below * px.1]);
                // A part of this file made before is drawn again as it was made then, and one
                // refused is not looked at again. What is refused is said in the corner, each once.
                let known = self.parts.iter().position(|(known, _)| *known == key);
                let mut got = known.map_or_else(|| part(&key), |known| Ok(self.parts.swap_remove(known).1));
                pic_bytes += got.as_ref().ok().and_then(Option::as_ref).map_or(0, |(sixel, ..)| sixel.len());
                if pic_bytes > FRAME_PICTURES_MAX && got.as_ref().is_ok_and(Option::is_some) {
                    got = Err("the pictures on the terminal are over 16 MiB together");
                }
                if let Err(why) = got {
                    refused.push(format!("a picture is not drawn: {why}"));
                }
                let got = got.ok().flatten();
                if let Some((_, wide, high)) = &got {
                    let cells = (wide.div_ceil(px.0.max(1)), high.div_ceil(px.1.max(1)));
                    pictures.push((key.clone(), *col, *row, cells.0, cells.1));
                }
                parts.push((key, got));
            }
            (cursor, title, wants_focus, keys, pending)
        } else {
            // (With a pane, every cell is written above; with none, they are blanks.)
            back.iter_mut().for_each(|cell| cell.set(blank(Style::default())));
            (String::new(), None, None, 0, false)
        };
        self.parts = parts;
        if !refused.is_empty() {
            refused.dedup();
            self.message = refused.join("; ");
            from.message = self.message.clone();
        }
        self.from = (!pending && (current.is_none() || self.pane.seen == Seen::Read(seen))).then_some(from);
        // A notice sits in the bottom right corner until the next key: what a script said, or that there are no panes.
        let hint = (current.is_none() && self.message.is_empty())
            .then(|| format!("no panes in {}: keys are scripts in {}", self.workspace, self.keys.display()));
        note(&mut back, w, hint.as_deref().unwrap_or(&self.message), 1);
        modes.push_str(if wants_focus.is_some() { "\x1b[?1004h" } else { "\x1b[?1004l" });
        self.tell(wants_focus);
        self.leave(current.as_deref());
        let _ = write!(cursor, "\x1b[={keys}u");
        // Pictures are pixels over cells: when one comes, goes or is written over, the cells under
        // the old ones are sent again and all are redrawn.
        let mut redraw = pictures != self.drawn;
        if redraw {
            for (_, x, y, cols, rows) in &self.drawn {
                for cell in (0..*rows).flat_map(|r| (0..*cols).map(move |c| (y + r) * w + x + c)) {
                    if let Some(slot) = self.front.get_mut(cell) {
                        slot.set(CellRef { text: "\u{1}", ..blank(Style::default()) });
                    }
                }
            }
        }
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
            let apart = joiner.apart(&new.text);
            let same = new == old;
            if !same {
                old.clone_from(new);
            }
            if (same && i >= again) || new.width == Width::Tail {
                continue;
            }
            redraw |= pictures.iter().any(|p| (p.1..p.1 + p.3).contains(&x) && (p.2..p.2 + p.4).contains(&y));
            let want = new.link.as_deref();
            if link.is_some_and(|(uri, row)| row != y || Some(uri) != want) {
                out.push_str("\x1b]8;;\x1b\\");
                link = None;
            }
            if let Some(uri) = want.filter(|_| link.is_none()) {
                let _ = write!(out, "\x1b]8;;{uri}\x1b\\");
                link = Some((uri, y));
            }
            let place = |out: &mut String| _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
            // Anything but one ASCII character (one byte of UTF-8) is placed by its row and column, and
            // so is what follows it: your terminal's idea of a character's columns, or of what joins
            // what, may not be fux's.
            let ascii = new.text.len() == 1;
            // (The terminal is asked not to wrap, so that what it draws too wide at the screen's
            // edge stays on its row: every row starts with its place.)
            if at != Some(i) || !ascii || x == 0 {
                place(&mut out);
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
                place(&mut out);
            }
            out.push_str(&new.text);
            again = again.max(i + 1 + usize::from(new.width == Width::Two) + spill(&new.text));
            at = ascii.then_some(i + 1);
        }
        if link.is_some() {
            out.push_str("\x1b]8;;\x1b\\");
        }
        if redraw {
            for (key, x, y, ..) in &pictures {
                if let Some((_, Some((sixel, ..)))) = self.parts.iter().find(|(known, _)| known == key) {
                    let _ = write!(out, "\x1b[{};{}H\x1bP{sixel}\x1b\\", y + 1, x + 1);
                }
            }
            self.drawn = pictures;
        }
        self.back = back;
        self.links.retain(|uri| Rc::strong_count(uri) > 1);
        // This terminal's title is the shown pane's; with none, it is what it was before the viewer.
        if title != self.title {
            let _ = match &title {
                Some(title) => write!(out, "\x1b]2;{title}\x07"),
                None => out.write_str("\x1b[23;2t\x1b[22;2t"),
            };
            self.title = title;
        }
        if out.len() == BEGIN.len() && cursor == self.cursor && modes == self.modes {
            return Ok(false);
        }
        // (What the terminal is to report is said when it changes, not with every frame: a
        // terminal may answer the asking itself.)
        let set = if modes == self.modes { "" } else { modes.as_str() };
        let _ = write!(out, "\x1b[m{cursor}{set}\x1b[?2026l");
        self.write(out);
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

/// A cell fitted to a row edge: a missing cell or half of a wide character cut at the last column becomes a blank.
fn fit_cell<'a>(here: Option<CellRef<'a>>, next: impl FnOnce() -> Option<CellRef<'a>>, last: bool) -> CellRef<'a> {
    let here = here.unwrap_or_else(|| blank(Style::default()));
    if last && next().is_some_and(|next| next.width == Width::Tail) { blank(here.style) } else { here }
}

/// A blank cell of `style`'s background.
fn blank(style: Style) -> CellRef<'static> {
    CellRef { text: " ", width: Width::One, style: Style { bg: style.bg, ..Style::default() }, link: None }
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

/// How many columns more than fux gives it another terminal may give a character (none to one of ASCII).
fn spill(text: &str) -> usize {
    if text.len() <= 1 { 0 } else { spread(text).saturating_sub(width(text)) }
}

/// Puts ` text ` (a pane's state, a message) in the viewer's own colours at the end of the last row of `back`, `w`
/// wide, `margin` columns from its edge: as much as there is room for, a wide character that would be cut being a
/// blank. A control character becomes `?`, and the rest is cut into characters as a pane's text is, by the
/// emulator: so nothing from a file's name or a script's words reaches the terminal as anything but text.
fn note(back: &mut [Drawn], w: usize, text: &str, margin: usize) {
    if text.is_empty() {
        return;
    }
    let mut bytes = String::from("\x1b[0;93;48;5;236m"); // (Colour 11 on 236.)
    let (text, mut count) = ([' '].into_iter().chain(text.chars()).chain([' ']).take(SIZE_MAX / 2), 0);
    bytes.extend(text.inspect(|_| count += 1).map(|c| if c.is_control() { '?' } else { c }));
    // One row with room for all of it and a column to spare, so that nothing wraps.
    let mut term = Term::new(2 * count + 1, 1);
    term.feed(bytes.as_bytes());
    let cell = |x: usize| term.shown().cell_at(0, x);
    let row = back.len().checked_sub(w).and_then(|at| back.get_mut(at..)).unwrap_or_default();
    let room = term.shown().cursor().col().min(row.len().saturating_sub(margin));
    let x = row.len().saturating_sub(room + margin);
    // What is written over the right half of a wide character takes its left half with it.
    if room > 0
        && row.get(x).is_some_and(|c| c.width == Width::Tail)
        && let Some(left) = row.get_mut(x.wrapping_sub(1))
    {
        left.set(blank(left.style));
    }
    for (i, slot) in row.iter_mut().skip(x).take(room).enumerate() {
        slot.set(fit_cell(cell(i), || cell(i + 1), i + 1 == room));
    }
}

/// Tells a pane's holder to do something (its `ctl`): whether it was written whole.
fn order(pane: &Path, ctl: &Ctl) -> bool {
    let line = format!("{ctl}\n");
    matches!(send_to(&pane.join("ctl"), line.as_bytes()), Ok(n) if n == line.len())
}

/// What a viewer asks its terminal, at its start, when its theme turns and when its size changes: the
/// default foreground and background (OSC 10, 11), palette 0 to 15 (OSC 4) and its cell in pixels (`CSI 16 t`),
/// then the device attributes, whose answer comes after theirs (a terminal that does not know one says nothing).
fn questions() -> String {
    let palette: String = (0..16).map(|n| format!("\x1b]4;{n};?\x1b\\")).collect();
    format!("\x1b]10;?\x1b\\\x1b]11;?\x1b\\{palette}\x1b[16t\x1b[c")
}

/// The viewer's questions about its terminal's colours and cell, one set out at most, and what they last found.
/// A set is over at the device attributes' answer, asked last, or at its deadline (`PROBE_WAIT`): a terminal that
/// missed it cannot tell where its answers end, so it is asked no more. An answer when no set is out is no set's.
pub(crate) struct Probe {
    state: State,
    size: Winsize,
    colours: Option<Colours>,
    cell: Option<CellPx>,
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Out { since: Instant, colours: Colours, cell: Option<CellPx>, stale: bool, again: bool },
    Stopped,
}

impl Probe {
    pub(crate) fn new(size: Winsize) -> Self {
        Probe { state: State::Idle, size, colours: None, cell: None }
    }
    pub(crate) fn colours(&self) -> Option<Colours> {
        self.colours
    }
    pub(crate) fn cell(&self) -> Option<CellPx> {
        self.cell
    }
    #[cfg(test)]
    pub(crate) fn stopped(&self) -> bool {
        matches!(self.state, State::Stopped)
    }

    /// Whether to ask now: not while a set is out (then once when it is over), nor once one missed its deadline.
    pub(crate) fn ask(&mut self, now: Instant) -> bool {
        if let State::Out { again, .. } = &mut self.state {
            *again = true;
        }
        let idle = matches!(self.state, State::Idle);
        if idle {
            self.state = State::Out { since: now, colours: Default::default(), cell: None, stale: false, again: false };
        }
        idle
    }

    /// When the terminal's size changes, the cell is none at once (any set out hears none either, even if the size
    /// comes back: its font may have changed) and the questions are asked again (not once a deadline was missed: its
    /// cell stays none for good). Returns whether to ask now.
    pub(crate) fn seen(&mut self, size: Winsize, now: Instant) -> bool {
        if size == self.size {
            return false;
        }
        (self.size, self.cell) = (size, None);
        if let State::Out { stale, .. } = &mut self.state {
            *stale = true;
        }
        self.ask(now)
    }

    /// Keeps what the terminal answered for the set out (palette 16 to 255 passed over).
    pub(crate) fn hear(&mut self, answer: Answer) {
        let State::Out { colours, cell, .. } = &mut self.state else { return };
        let (slot, rgb) = match answer {
            Answer::Cell(heard) => return *cell = Some(heard),
            Answer::Colour(Slot::Foreground, rgb) => (Some(&mut colours.foreground), rgb),
            Answer::Colour(Slot::Background, rgb) => (Some(&mut colours.background), rgb),
            Answer::Colour(Slot::Indexed(n), rgb) => (colours.palette.get_mut(usize::from(n)), rgb),
        };
        if let Some(slot) = slot {
            *slot = Some(rgb);
        }
    }

    /// Ends the set out at the device attributes' answer (`answered`) or its deadline, publishing its colours and
    /// (unless the size changed since) cell. Returns whether a set asked meanwhile is to be asked now. At or past the
    /// deadline it missed it, even if the answer is what tells of it.
    pub(crate) fn over(&mut self, answered: bool, now: Instant) -> bool {
        let State::Out { since, colours, cell, stale, again } = self.state else { return false };
        let missed = now.duration_since(since) >= PROBE_WAIT;
        if !answered && !missed {
            return false;
        }
        (self.colours, self.cell) = (Some(colours), cell.filter(|_| !stale));
        self.state = if missed { State::Stopped } else { State::Idle };
        again && self.ask(now)
    }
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

/// A pane's `generation` file as last observed: its metadata stamp and whether its number is odd (absent = `None`).
type Gen = Option<(crate::Meta, bool)>;

/// A pane's `generation` as a look finds it: which file, and whether its number is odd (its holder is
/// writing), which is read when the file is another than the one `known`.
fn generation(directory: &Path, known: Gen) -> Gen {
    let meta = fs::metadata(directory.join("generation")).ok().filter(fs::Metadata::is_file).map(stamp)?;
    let odd = || text(&directory.join("generation"), 32).trim().parse::<u64>().is_ok_and(|n| n % 2 == 1);
    Some((meta, known.filter(|(was, _)| *was == meta).map_or_else(odd, |(_, odd)| odd)))
}

/// Whether a pane's files were read, and if so, its `generation` file (a stamp, or none) as it was then.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Seen {
    #[default]
    Never,
    Read(Stamp),
}

impl Pane {
    /// Reads the pane if its `generation` file changed (`seen`: the file as the frame found it; a holder
    /// writes it last). What was read is kept only if it is the same file afterwards: then every file is of
    /// one round. (In a folder made by hand they may disagree: the rows are the lines there are, the cursor inside.)
    fn read(&mut self, seen: Stamp, held: bool) {
        if self.seen == Seen::Read(seen) {
            return;
        }
        let fact = |name: &str, most: u64| text(&self.path.join(name), most);
        let styled = fact("shown/screen.styled", STYLED_MAX);
        let size = fact("size", 64);
        let mut words = size.split_whitespace().map(|n| n.parse::<usize>().ok().filter(|n| (1..=SIZE_MAX).contains(n)));
        let cols = match [words.next(), words.next(), words.next()] {
            [Some(Some(cols)), Some(Some(_)), None] => cols,
            _ => SIZE_MAX,
        };
        let screen = Shown::read(&styled, cols, &fact("shown/cursor", 64), &fact("modes", 256));
        let state = fact("state", 64).trim_end().to_string();
        let title = fact("title", 1024);
        let title = title.lines().next().unwrap_or_default().chars().filter(|c| !c.is_control()).take(256).collect();
        // A picture is kept only if it lies on a screen of the largest size there is. A first row
        // below 0 says how many of its rows are above the screen, each as high as the line's last
        // number says (the cells it was laid out in, not this terminal's: a line that does not say is none).
        let mut pictures = Vec::new();
        for line in fact("shown/pictures", 4096).lines() {
            let mut words = line.split_whitespace();
            let Some(name) = words.next().filter(|name| is_name(name)) else { continue };
            let mut num = || words.next()?.parse::<i16>().ok().filter(|n| usize::from(n.unsigned_abs()) <= SIZE_MAX);
            let (Some(row), Some(col @ 0..)) = (num(), num()) else { continue };
            let high = words.nth(3).and_then(|high| high.parse::<usize>().ok()).filter(|high| (1..=200).contains(high));
            let Some(high) = high.or((row >= 0).then_some(0)) else { continue };
            let above = usize::from(row.min(0).unsigned_abs()) * high;
            let (row, col) = (usize::try_from(row.max(0)).unwrap_or(0), usize::try_from(col).unwrap_or(0));
            pictures.push((name.into(), [row, col, above]));
        }
        // (Nor is a first read kept that was taken while a living holder was writing.)
        let now = generation(&self.path, self.looked);
        if now.map(|(s, _)| s) == seen && !(now.is_some_and(|(_, odd)| odd) && held) {
            (self.seen, self.screen, self.state, self.title, self.pictures) =
                (Seen::Read(seen), screen, state, title, pictures);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_snapshot_commits_only_after_its_generation_check() {
        let base = crate::var("TMPDIR").or_else(|| Some(PathBuf::from(env!("OUT_DIR"))).filter(|p| p.is_dir()));
        let dir = Own(crate::unique(&base.unwrap_or_else(std::env::temp_dir), "fux-pane-read-").unwrap());
        fs::create_dir(dir.0.join("shown")).unwrap();
        let put = |files: &[(&str, &str)]| files.iter().for_each(|(f, t)| fs::write(dir.0.join(f), t).unwrap());
        let mark = |text: &str| crate::replace(dir.0.join("generation"), text.as_bytes()).unwrap();
        fn snap(p: &Pane, col: usize) -> (Seen, &str, &str, Option<&str>) {
            (p.seen, &p.state, &p.title, p.screen.cell_at(0, col).map(|c| c.text))
        }
        let side = |n| std::num::NonZeroU16::new(n).unwrap();
        let asked = Some(Ctl::Resize { cols: side(80), rows: side(24), cell: None });
        let mut pane = Pane { path: dir.0.clone(), asked: asked.clone(), ..Pane::default() };
        let stamp_of = |g: Gen| g.map(|(s, _)| s);
        // Absent generation commits seen = Read(None); bad `size` rows fall back to SIZE_MAX.
        put(&[("shown/screen.styled", "abcdef\n"), ("size", "3 0\n"), ("title", "hi\x07!\n2"), ("state", "done\n")]);
        pane.looked = generation(&dir.0, pane.looked);
        pane.read(stamp_of(pane.looked), false);
        assert_eq!(snap(&pane, 5), (Seen::Read(None), "done", "hi!", Some("f")));
        // Torn read keeps prior snapshot (including screen cells) and sent controls untouched.
        mark("2\n");
        pane.looked = generation(&dir.0, pane.looked);
        put(&[("shown/screen.styled", "NEW\n"), ("size", "2 2\n"), ("title", "new\n"), ("state", "new\n")]);
        mark("40\n");
        pane.read(stamp_of(pane.looked), true);
        assert_eq!((snap(&pane, 5), &pane.asked), ((Seen::Read(None), "done", "hi!", Some("f")), &asked));
        // Matching even generation commits and clips to `size.0`; extra or non-numeric token falls back to SIZE_MAX.
        pane.looked = generation(&dir.0, pane.looked);
        pane.read(stamp_of(pane.looked), true);
        assert_eq!(
            (snap(&pane, 1), pane.screen.cell_at(0, 2)),
            ((Seen::Read(stamp_of(pane.looked)), "new", "new", Some("E")), None)
        );
        for (size, gen_text) in [("2 2 1\n", "600\n"), ("2 bad\n", "6002\n")] {
            put(&[("size", size)]);
            mark(gen_text);
            pane.looked = generation(&dir.0, pane.looked);
            pane.read(stamp_of(pane.looked), true);
            assert_eq!(
                (pane.seen, pane.screen.cell_at(0, 2).map(|c| c.text)),
                (Seen::Read(stamp_of(pane.looked)), Some("W"))
            );
        }
        // Odd generation with no snapshot yet: rejected while held, accepted once dead.
        let mut fresh = Pane { path: dir.0.clone(), ..Pane::default() };
        mark("70001\n");
        fresh.looked = generation(&dir.0, fresh.looked);
        fresh.read(stamp_of(fresh.looked), true);
        assert_eq!((fresh.seen, fresh.title.as_str()), (Seen::Never, ""));
        fresh.read(stamp_of(fresh.looked), false);
        assert_eq!((fresh.seen, fresh.title.as_str()), (Seen::Read(stamp_of(fresh.looked)), "new"));
    }
}
