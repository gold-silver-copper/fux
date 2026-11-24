//! The holder: the one small process that keeps a pane. It owns the pty and
//! the emulator, publishes what the terminal shows as files in the pane's
//! directory (its working directory), and takes bytes and commands from two
//! FIFOs. It handles no signals: killed, it is gone, and the kernel hangs up
//! its program.

use crate::changes::{self, Op};
use crate::sys::{self, Winsize};
use crate::term::{Out, Picture, SIZE_MAX, TERM, Term, files};
use crate::{plain, replace};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// While the program keeps writing (never a millisecond without output), the screen files are
/// replaced at most once in this long (40 times a second).
const PUBLISH_EVERY: Duration = Duration::from_millis(25);
/// What a program wrote before it went quiet is shown at once, but not sooner than this after
/// the last time (125 times a second, for a program that writes a little every few milliseconds).
const PUBLISH_QUIET: Duration = Duration::from_millis(8);
/// A program has gone quiet when it wrote nothing for this long.
const QUIET: Duration = Duration::from_millis(1);
/// The most output read from the program between two publishes; past it the
/// program waits, as it would on any slow terminal.
const READ_BUDGET: usize = 512 << 10;
/// The most typed bytes and answers waiting for the program; past it `in` is
/// not read, so its writers wait.
const INPUT_MAX: usize = 64 << 10;
/// `history` becomes `history.1` when it is longer than this, or `history.styled` is (and that
/// `history.styled.1` with it: the two have the same lines).
const HISTORY_MAX: u64 = 4 << 20;
const CTL_LINE_MAX: usize = 1280;
const LOG_MAX: usize = 64 << 10;
/// The longest a program may hold its screen back while it draws (mode 2026).
const DRAWING_MAX: Duration = Duration::from_millis(500);

/// A holder looks this often whether its directory is still there.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A screen's folder, then its files in it, in the order they are written: the facts, then the text.
const MAIN: [&str; 6] = ["main", "main/lines", "main/links", "main/pictures", "main/screen", "main/screen.styled"];
const ALT: [&str; 6] = ["alt", "alt/lines", "alt/links", "alt/pictures", "alt/screen", "alt/screen.styled"];

/// The two history files, each paired with the name it is put aside under.
const HISTORIES: [(&str, &str); 2] = [("history", "history.1"), ("history.styled", "history.styled.1")];

#[derive(Default)]
struct HistoryOps {
    /// State of `history.1` relative to the previous even generation.
    old: Option<OldHist>,
    /// State of `history` relative to the previous even generation.
    cur: Option<CurHist>,
}

enum OldHist {
    /// Renamed from `history` (with any edits made to it before the rename).
    FromCur(Option<(u64, u64)>),
    /// Newly created or rotated more than once in the same round.
    Replaced,
}

enum CurHist {
    /// Modified in place: bytes `[0, at)` unchanged, length now `len`.
    Edit(u64, u64),
    /// Newly created (first round, after a rename, or after a failed rename).
    Replaced,
}

impl HistoryOps {
    fn on_edit(&mut self, at: u64, len: u64) {
        self.cur = Some(match self.cur {
            None => CurHist::Edit(at, len),
            Some(CurHist::Edit(prev, _)) => CurHist::Edit(prev.min(at), len),
            Some(CurHist::Replaced) => CurHist::Replaced,
        });
    }

    fn on_rename(&mut self) {
        self.old = Some(match self.cur.take() {
            None => OldHist::FromCur(None),
            Some(CurHist::Edit(at, len)) => OldHist::FromCur(Some((at, len))),
            Some(CurHist::Replaced) => OldHist::Replaced,
        });
    }

    fn on_replace(&mut self) {
        self.cur = Some(CurHist::Replaced);
    }

    fn emit(&self, cur: &str, old: &str, out: &mut Vec<Op>) {
        match self.old {
            Some(OldHist::FromCur(edit)) => {
                out.push(Op::Rename { from: cur.into(), to: old.into() });
                if let Some((at, len)) = edit {
                    out.push(Op::Append { name: old.into(), at, len });
                }
            }
            Some(OldHist::Replaced) => out.push(Op::Replace(old.into())),
            None => {}
        }
        match self.cur {
            Some(CurHist::Edit(at, len)) => out.push(Op::Append { name: cur.into(), at, len }),
            Some(CurHist::Replaced) => out.push(Op::Replace(cur.into())),
            None => {}
        }
    }
}

/// Everything the holder changed since the last even `generation`: kept across failed publishes
/// until `generation` turns even again, then emitted as one round in `changes`.
#[derive(Default)]
struct Pending {
    history: [HistoryOps; 2],
    folders: BTreeSet<&'static str>,
    fifos: BTreeSet<&'static str>,
    replaced: BTreeSet<&'static str>,
    pics_added: BTreeSet<u32>,
    pics_removed: BTreeSet<u32>,
    shown: Option<&'static str>,
    removed: BTreeSet<&'static str>,
}

impl Pending {
    fn folder(&mut self, name: &'static str) {
        self.removed.remove(name);
        self.folders.insert(name);
    }

    fn fifo(&mut self, name: &'static str) {
        self.removed.remove(name);
        self.fifos.insert(name);
    }

    fn replace(&mut self, name: &'static str) {
        self.removed.remove(name);
        self.replaced.insert(name);
    }

    fn remove(&mut self, name: &'static str) {
        if self.fifos.remove(name) {
            return;
        }
        self.replaced.remove(name);
        self.removed.insert(name);
    }

    fn remove_alt(&mut self, existed_before: bool) {
        self.folders.remove("alt");
        self.replaced.retain(|name| !name.starts_with("alt/"));
        if existed_before {
            self.removed.insert("alt");
        }
    }

    fn pic_added(&mut self, id: u32) {
        self.pics_removed.remove(&id);
        self.pics_added.insert(id);
    }

    fn pic_removed(&mut self, id: u32) {
        if !self.pics_added.remove(&id) {
            self.pics_removed.insert(id);
        }
    }

    fn to_ops(&self, log_op: Option<Op>) -> Vec<Op> {
        let mut ops = Vec::new();
        for (h, (cur, old)) in self.history.iter().zip(HISTORIES) {
            h.emit(cur, old, &mut ops);
        }
        for &name in &self.folders {
            ops.push(Op::Folder(name.into()));
        }
        for &name in &self.fifos {
            ops.push(Op::Fifo(name.into()));
        }
        for &name in &self.replaced {
            ops.push(Op::Replace(name.into()));
        }
        for id in &self.pics_added {
            ops.push(Op::Replace(format!("pic-{id}.sixel")));
        }
        if let Some(op) = log_op {
            ops.push(op);
        }
        if let Some(to) = self.shown {
            ops.push(Op::Link { name: "shown".into(), to: to.into() });
        }
        for &name in &self.removed {
            ops.push(Op::Remove(name.into()));
        }
        for id in &self.pics_removed {
            ops.push(Op::Remove(format!("pic-{id}.sixel")));
        }
        ops
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The stamp of a regular file (links not followed), for noticing a shell's own `cwd`.
fn file_stamp(name: &str) -> crate::Stamp {
    fs::symlink_metadata(name).ok().filter(|m| m.is_file()).map(crate::stamp)
}

struct Holder {
    term: Term,
    /// The pty, and with it what waits to be written to the program: hung up, both are gone, and
    /// what is then read from `in` is dropped.
    pty: Option<(File, Vec<u8>)>,
    /// The files as they were written last (a folder too, with nothing): one is written again only when it changes.
    written: HashMap<&'static str, Option<Vec<u8>>>,
    /// The number in `generation`: odd from a round's first change to its end, even while the files agree.
    generation: u64,
    /// How many rounds of writing had a notice: the number in the `notice` file.
    noticed: u32,
    ctl_line: Vec<u8>,
    /// The numbers of the picture files written and not yet removed.
    pictures: BTreeSet<u32>,
    /// Which `colours` and `keyboard` of the session were read last.
    told: (crate::Stamp, crate::Stamp),
    logged: usize,
    log_full: bool,
    log_published: usize,
    /// The stamp of `cwd` as of the last published round (so a shell's `pwd > cwd` is carried too).
    cwd_stamp: crate::Stamp,
    /// Whether `alt` existed at the last published round.
    alt_published: bool,
    /// Whether the first even round has been published.
    published_once: bool,
    /// Changes made since the last even `generation`.
    pending: Pending,
    /// Bounded tail of rounds written to `changes`.
    changes: changes::Tail,
}

/// Keeps the pane whose directory is the working directory until its program
/// ends. `fux start` locked the directory and handed the lock over as this
/// process's standard input: it is held for exactly as long as the holder lives.
pub fn hold(args: &[OsString]) -> Result<(), String> {
    let [cwd, program, program_args @ ..] = args else { return Err("hold is started by `fux start`".into()) };
    // Refuse bare invocations whose stdin is not the pane directory handed over by `fux start`.
    let lock = io::stdin().as_fd().try_clone_to_owned().map(File::from).and_then(|file| file.metadata());
    let same = lock.and_then(|lock| {
        fs::metadata(".").map(|here| lock.is_dir() && (lock.dev(), lock.ino()) == (here.dev(), here.ino()))
    });
    if !matches!(same, Ok(true)) {
        return Err("hold is started by `fux start`".into());
    }
    // The first size is COLUMNS x LINES when the starter set them (the viewer
    // does, for key scripts), and 80x24 otherwise. `resize` changes it later.
    let number = |name: &str, or: u16| {
        let Some(value) = std::env::var_os(name) else { return Ok(or) };
        let size = value.to_str().and_then(|n| n.parse().ok()).filter(|n| (1..=SIZE_MAX).contains(&usize::from(*n)));
        size.ok_or(format!("{name} is not a number from 1 to {SIZE_MAX}"))
    };
    let (cols, rows) = (number("COLUMNS", 80)?, number("LINES", 24)?);
    let size = Winsize { cols, rows, xpixel: cols * 10, ypixel: rows * 20 };
    // The slave stays open until this function ends, so that output a program wrote just before it
    // ended is not thrown away (macOS drops it when the last slave closes).
    let (master, slave) = sys::pty(size).map_err(|e| format!("cannot open a pty: {e}"))?;
    let child = {
        let stdio = || slave.try_clone().map(Stdio::from).map_err(|e| format!("cannot copy the pty: {e}"));
        let mut child = Command::new(program);
        // The program is told what terminal it is in, and no size but the terminal's own. (Which
        // pane it is in, it finds in the files: `keys/.here`.)
        child.args(program_args).current_dir(cwd).env("TERM", TERM).env_remove("COLUMNS").env_remove("LINES");
        child
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", crate::TERM_PROGRAM)
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        child.stdin(stdio()?).stdout(stdio()?).stderr(stdio()?);
        sys::new_session(&mut child, true);
        child
    };
    // The command as `status` shows it: without control characters, and its first 4,096 characters.
    let command = plain(&args.iter().skip(1).map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" "));
    let command: String = command.chars().take(4096).collect();
    let mut holder = Holder {
        term: Term::new(usize::from(cols), usize::from(rows)),
        pty: Some((master, Vec::new())),
        written: HashMap::new(),
        generation: 0,
        noticed: 0,
        ctl_line: Vec::new(),
        pictures: BTreeSet::new(),
        told: (None, None),
        logged: 0,
        log_full: false,
        log_published: 0,
        cwd_stamp: None,
        alt_published: false,
        published_once: false,
        pending: Pending::default(),
        changes: changes::Tail::default(),
    };
    holder.term.told().name = format!("{} {}", crate::TERM_PROGRAM, env!("CARGO_PKG_VERSION"));
    // The FIFOs are there for as long as the pane is kept, and not after: not after a program
    // that could not be started either.
    let result = holder.start(child, &command);
    let _ = fs::remove_file("in");
    let _ = fs::remove_file("ctl");
    result
}

impl Holder {
    /// Makes the FIFOs, says in `status` who holds the pane, starts the program and keeps the pane
    /// until it ends.
    fn start(&mut self, mut program: Command, command: &str) -> Result<(), String> {
        // Who holds the pane and what it runs are in `status` before the program is started: the
        // program, whose parent this is, finds from its first instruction which pane it is in. (After
        // `generation` says the files are being written.) Its own number follows when it runs: one
        // that could not be started leaves a `status` with none.
        let status = |pid: Option<u32>| {
            let pid = pid.map_or(String::new(), |pid| format!("pid {pid}\n"));
            replace("status", format!("holder {}\n{pid}command {command}\n", std::process::id()).as_bytes())
        };
        let fifos = sys::fifo("in").and_then(|input| Ok((input, sys::fifo("ctl")?)));
        let made = fifos.and_then(|fifos| self.turn(true).and_then(|()| status(None)).map(|()| fifos));
        let (input, ctl) = made.map_err(|e| format!("cannot make the FIFOs or the status: {e}"))?;
        self.pending.fifo("in");
        self.pending.fifo("ctl");
        // What it runs, as it was given: the program and each of its arguments, each ended by a zero
        // byte (as `/proc/N/cmdline` has them). `status` has that for a person to read, joined by
        // blanks, which cannot be split again: this is what starts the same anew. Written when the
        // program has been started: a pane with none has run nothing.
        let given = std::iter::once(program.get_program()).chain(program.get_args());
        let given: Vec<u8> = given.flat_map(|word| word.as_bytes().iter().copied().chain([0])).collect();
        // The program's end arrives as a line on a pipe, so the loop waits on it
        // like on everything else.
        let (mut ended, mut end_writer) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
        let name = program.get_program().to_string_lossy().into_owned();
        let mut child = program.spawn().map_err(|e| format!("cannot start {name}: {e}"))?;
        // From here the program runs, and is held whatever cannot be written of it: a holder that
        // left now would leave it running with nothing that keeps it.
        if let Err(e) = status(Some(child.id())).and_then(|()| replace("command", &given)) {
            self.log(&format!("the program runs, but its `status` or its `command` could not be written: {e}"));
        }
        let waiter = std::thread::Builder::new().spawn(move || {
            let state = match child.wait() {
                Ok(status) => match (status.code(), status.signal()) {
                    (Some(code), _) => format!("exited {code}"),
                    (_, signal) => format!("killed {}", signal.unwrap_or(0)),
                },
                Err(error) => format!("lost {error}"),
            };
            let _ = end_writer.write_all(state.as_bytes());
        });
        waiter.map_err(|e| format!("cannot start a thread: {e}"))?;
        self.run(&input, &ctl, &mut ended)
    }

    fn run(&mut self, input: &File, ctl: &File, ended: &mut PipeReader) -> Result<(), String> {
        for (idx, history) in ["history", "history.styled"].into_iter().enumerate() {
            File::create(history).map_err(|e| format!("cannot make {history}: {e}"))?;
            if let Some(h) = self.pending.history.get_mut(idx) {
                h.on_replace();
            }
        }
        self.publish(None).map_err(|e| format!("cannot write the screen: {e}"))?;
        // (The pane is up: `fux start` waits for this line.)
        let _ = crate::say(b"");

        let mut buffer = vec![0u8; 64 << 10];
        // Since when there has been something a round of writing has not written.
        let (mut dirty, mut published, mut looked, mut budget) = (None, Instant::now(), Instant::now(), READ_BUDGET);
        // When the program last wrote anything, and when it was last given its read budget.
        let (mut heard, mut filled) = (Instant::now(), Instant::now());
        loop {
            // How long it still is until `long` after a moment: no time, once that has come.
            let now = Instant::now();
            let left = |since: Instant, long: Duration| long.saturating_sub(now.duration_since(since));
            // When the next round of writing is due. A program in the middle of drawing (mode 2026)
            // is not shown until it says it is done, or the oldest of what is not written is half a
            // second old: nothing it wrote waits longer, so one that never says so, or says it again
            // at once, cannot freeze its pane. Any other is shown this long after the last round, or
            // sooner once it has gone quiet: nothing more from it for a millisecond (whatever else
            // the holder was woken for meanwhile), and not because it is not being read.
            let drawing = self.term.shown().sync && self.pty.is_some();
            let round = dirty.map(|first: Instant| match budget {
                _ if drawing => left(first, DRAWING_MAX),
                0 => left(published, PUBLISH_EVERY),
                _ => left(published, PUBLISH_EVERY).min(left(published, PUBLISH_QUIET).max(left(heard, QUIET))),
            });
            // The budget is for what is read between two screens; while a program in the middle
            // of drawing is not shown, for what is read in the time of one.
            let refill = (budget == 0).then(|| left(filled, PUBLISH_EVERY));
            let look = left(looked, LOOK_EVERY);
            // What is due is done, one thing at a time; the wait is for the first of them, and none
            // after one was done (what is next is worked out anew). To the millisecond above.
            let wait = round.into_iter().chain(refill).fold(look, Duration::min).as_nanos().div_ceil(1_000_000) as i32;
            if round == Some(Duration::ZERO) {
                // What could not be written waits, or is still changed: the next round writes it,
                // which the program's next output, a command or its end brings; no timer does.
                if let Err(e) = self.publish(None) {
                    self.log(&format!("cannot write the pane's files: {e}"));
                }
                (dirty, published) = (None, Instant::now());
                (budget, filled) = (READ_BUDGET, published);
            } else if refill == Some(Duration::ZERO) {
                (budget, filled) = (READ_BUDGET, now);
            } else if look.is_zero() {
                // The directory is the pane: when it is gone, so is this.
                looked = now;
                if fs::symlink_metadata("in").is_err() {
                    return Ok(());
                }
                // A shell may write `cwd` itself (`pwd > cwd`): publish a round so carriers see it.
                if file_stamp("cwd") != self.cwd_stamp {
                    dirty.get_or_insert(now);
                }
            }
            let waiting = self.pty.as_ref().map_or(0, |(_, waiting)| waiting.len());
            let read = if budget > 0 { sys::POLLIN } else { 0 };
            let write = if waiting == 0 { 0 } else { sys::POLLOUT };
            let wanted = [
                (Some(ended.as_fd()), sys::POLLIN),
                (Some(ctl.as_fd()), sys::POLLIN),
                (self.pty.as_ref().map(|(master, _)| master.as_fd()), read | write),
                (Some(input.as_fd()), if waiting < INPUT_MAX { sys::POLLIN } else { 0 }),
            ];
            let [ended_now, commanded, program, typed] =
                sys::wait(wanted, wait).map_err(|e| format!("cannot wait: {e}"))?;
            if commanded != 0 {
                let n = (&*ctl).read(&mut buffer).unwrap_or(0);
                let lines = crate::lines(&mut self.ctl_line, buffer.get(..n).unwrap_or(&[]), CTL_LINE_MAX);
                dirty = dirty.or(lines.first().map(|_| Instant::now()));
                for line in lines {
                    match line {
                        None => self.log(&format!("ctl: a line over {CTL_LINE_MAX} bytes was dropped")),
                        Some(line) => self.command(&line).unwrap_or_else(|e| self.log(&format!("ctl: {line}: {e}"))),
                    }
                }
            }
            if program & !sys::POLLOUT != 0 && budget > 0 && self.read_program(&mut buffer, &mut budget) {
                heard = Instant::now();
                dirty.get_or_insert(heard);
            }
            if typed != 0 {
                let room = INPUT_MAX.saturating_sub(self.pty.as_ref().map_or(0, |pty| pty.1.len())).min(buffer.len());
                let n = buffer.get_mut(..room).and_then(|b| (&*input).read(b).ok()).unwrap_or(0);
                self.pty.iter_mut().for_each(|(_, waiting)| waiting.extend_from_slice(buffer.get(..n).unwrap_or(&[])));
            }
            for (master, waiting) in self.pty.iter_mut().filter(|(_, waiting)| !waiting.is_empty()) {
                let n = master.write(waiting).unwrap_or(0);
                waiting.drain(..n.min(waiting.len()));
            }
            if ended_now != 0 {
                let mut state = String::new();
                let _ = ended.read_to_string(&mut state);
                // What the program wrote last is still in the pty: read it, up to 4 MiB.
                self.drain(4 << 20);
                self.pty = None;
                // (What cannot be written of the last screen is said in the log.)
                if let Err(e) = self.publish(Some(&state)) {
                    self.log(&format!("cannot write the last screen (the program {state}): {e}"));
                }
                return Ok(());
            }
        }
    }

    /// A line in `log` (the holder's standard error). The file never passes
    /// 64 KiB: its last line says that it is full. Control characters in what
    /// is quoted are written as `?`, so `cat log` is as safe as the screens.
    fn log(&mut self, line: &str) {
        const FULL: &str = "the log is full: nothing more is written here";
        let line = plain(line);
        // Only what was written counts, so a write that fails does not close the log.
        if !self.log_full && self.logged + line.len() + 1 + FULL.len() < LOG_MAX {
            if writeln!(io::stderr(), "{line}").is_ok() {
                self.logged += line.len() + 1;
            }
        } else if !self.log_full && writeln!(io::stderr(), "{FULL}").is_ok() {
            self.logged += FULL.len() + 1;
            self.log_full = true;
        }
    }

    /// Reads what the terminal outside is like, if it has changed. It is in two files of the
    /// session, if a viewer (or a person) wrote them: `colours`, and `keyboard` (the flags of
    /// the kitty protocol that terminal takes, a number). 16 KiB of each at most. The session is
    /// the folder two above the pane's, which is where the holder stands, wherever it is moved.
    fn told(&mut self) {
        for (name, known) in [("colours", &mut self.told.0), ("keyboard", &mut self.told.1)] {
            // (A file, not something that only has a file's name.)
            let file = Path::new("../..").join(name);
            let stamp = fs::metadata(&file).ok().filter(|file| file.is_file()).map(crate::stamp);
            if stamp != *known {
                let text = stamp.map_or_else(String::new, |_| crate::text(&file, 16 << 10));
                *known = stamp;
                match name {
                    "colours" => files::parse_colours(&text, self.term.told()),
                    _ => self.term.told().keyboard = text.trim().parse().unwrap_or(0),
                }
            }
        }
    }

    /// Feeds the emulator one read of what the program wrote, of no more bytes than are `left`, and takes
    /// them from that; says whether there were any.
    fn read_program(&mut self, buffer: &mut [u8], left: &mut usize) -> bool {
        let buffer = buffer.get_mut(..(*left).min(buffer.len())).unwrap_or_default();
        let Some(n @ 1..) = self.pty.as_ref().and_then(|(m, _)| (&*m).read(buffer).ok()) else { return false };
        // What the colours are is in the session's `colours` file, two folders up, if a viewer
        // (or a person) wrote one: read again when it has changed, 16 KiB of it at most.
        self.told();
        self.term.feed(buffer.get(..n).unwrap_or(&[]));
        self.collect(READ_BUDGET);
        *left = left.saturating_sub(n);
        true
    }

    /// Reads what the program has written and was not read yet, `most` bytes of it at most.
    fn drain(&mut self, mut most: usize) {
        let mut buffer = vec![0u8; 64 << 10];
        while most > 0 && self.read_program(&mut buffer, &mut most) {}
    }

    /// Takes what the emulator produced: answers go to the program and refusals to the log now,
    /// and history to its files once `over` bytes of it wait. What the program said once (pictures,
    /// a clipboard, a directory, a notice) comes with `over` 0 alone, and is the caller's to write.
    fn collect(&mut self, over: usize) -> Out {
        // (History is written under an odd `generation`: while that cannot be written, it waits where it is.)
        let over = if over > 0 && self.term.waits() >= over && self.turn(true).is_err() { usize::MAX } else { over };
        let mut out = self.term.take(over);
        match &mut self.pty {
            Some((_, waiting)) if waiting.len() + out.reply.len() <= INPUT_MAX => waiting.extend_from_slice(&out.reply),
            Some(_) => out
                .refused
                .push("an answer to the program was dropped: as many typed bytes as are kept were waiting for it"),
            None => {}
        }
        out.refused.drain(..).for_each(|refused| self.log(refused));
        if !out.history.is_empty() || !out.styled.is_empty() || out.unhistory.max(out.unstyled) > 0 {
            self.history([("history", &out.history, out.unhistory), ("history.styled", &out.styled, out.unstyled)]);
        }
        out
    }

    fn command(&mut self, line: &str) -> Result<(), String> {
        let mut words = line.split_whitespace();
        match words.next() {
            // Anyone may have something noticed: the words after `notify`, as a program's own notice.
            Some("notify") => self.term.notice(line.trim_start().strip_prefix("notify").unwrap_or_default().trim()),
            Some("kill") if words.next().is_none() => {
                // Closing the master is the hangup. What the program and its
                // children do about it is theirs to decide.
                self.pty = None;
                return Ok(());
            }
            Some("resize") => {
                let numbers: Vec<u16> = words.map(|word| word.parse().unwrap_or(0)).collect();
                let (cols, rows, cell) = match numbers.as_slice() {
                    [cols @ 1..=500, rows @ 1..=500] => (*cols, *rows, None),
                    [cols @ 1..=500, rows @ 1..=500, w @ 1..=100, h @ 1..=100] => (*cols, *rows, Some((*w, *h))),
                    _ => return Err("resize takes COLS ROWS, each 1 to 500, then perhaps a cell's WIDTH HEIGHT in pixels, each 1 to 100".into()),
                };
                let old = self.term.told().cell;
                let old = (old.0 as u16, old.1 as u16);
                let cell = cell.unwrap_or(old);
                // What the program has written so far, it wrote for the old size:
                // it is drawn at that size first (up to 1 MiB of it).
                self.drain(1 << 20);
                let Some((master, _)) = &self.pty else {
                    return Err("the program was hung up".into());
                };
                let size = Winsize { cols, rows, xpixel: cols * cell.0, ypixel: rows * cell.1 };
                sys::set_winsize(master, size).map_err(|e| e.to_string())?;
                if cell != old {
                    // Pictures were laid out in cells of the old size.
                    self.term.keep_pictures(|_| false);
                    self.term.told().cell = (usize::from(cell.0), usize::from(cell.1));
                }
                self.term.resize(usize::from(cols), usize::from(rows));
            }
            _ => return Err("not a command (kill, resize COLS ROWS, notify TEXT)".into()),
        }
        self.collect(READ_BUDGET);
        Ok(())
    }

    /// Appends the lines that scrolled off to `history`, and the same lines with their looks to
    /// `history.styled`. What cannot be written to a file is lost to that file, and the log says
    /// so: it is not kept to try again, and what a resize sent there is no longer taken back.
    /// Before them, the bytes a resize took back from each file's end go from it (the third of each).
    fn history(&mut self, files: [(&str, &str, usize); 2]) {
        for (idx, (name, _, back)) in files.iter().enumerate() {
            if *back > 0 {
                let cut = OpenOptions::new().write(true).open(name).and_then(|file| {
                    let len = file.metadata()?.len().saturating_sub(*back as u64);
                    file.set_len(len)?;
                    Ok(len)
                });
                match cut {
                    Ok(len) => {
                        if let Some(h) = self.pending.history.get_mut(idx) {
                            h.on_edit(len, len);
                        }
                    }
                    Err(e) => self.log(&format!("{name} keeps bytes that are on the screen again: {e}")),
                }
            }
        }
        // Once either file is past its size both are put aside, where the last of these lines ends: no line is in
        // two files, and the two have the same lines. Neither while their last rows are a resize's to take back, which
        // it takes from these files. One that cannot be put aside begins anew, its lines lost: still past its size, it
        // would have the other put aside every round.
        let size = files.iter().filter_map(|(name, ..)| fs::metadata(name).ok()).map(|m| m.len()).max().unwrap_or(0);
        let aside = size > HISTORY_MAX && !self.term.lent();
        // A line that never ends is ended when a file is twice its size: after these rows the text has a line's end
        // the program did not print, in both files, and goes on as the next line (the marks count from there).
        let endless = aside && size > 2 * HISTORY_MAX && !files.iter().any(|(_, text, _)| text.contains('\n'));
        let ended = endless && self.term.end_line();
        ended.then(|| self.log("a line that never ends was ended in history: the text has a line's end there"));
        for (idx, (name, text, _)) in files.iter().enumerate() {
            let end = if ended { Some(text.len()) } else { text.rfind('\n').map(|end| end + 1) };
            let (old, new) = text.split_at_checked(end.filter(|_| aside).unwrap_or(text.len())).unwrap_or((text, ""));
            let append = |text: &str, h: Option<&mut HistoryOps>, fresh: bool| -> io::Result<()> {
                let mut file = OpenOptions::new().append(true).create(true).open(name)?;
                let before = file.metadata()?.len();
                let wrote = if text.is_empty() { Ok(()) } else { file.write_all(text.as_bytes()) };
                let after = file.metadata().map(|m| m.len()).unwrap_or(before);
                if let Some(h) = h {
                    if fresh {
                        h.on_replace();
                    } else if after != before {
                        h.on_edit(before, after);
                    }
                }
                wrote
            };
            let step = append(old, self.pending.history.get_mut(idx), false).and_then(|()| {
                if !(aside && end.is_some()) {
                    return Ok(());
                }
                if ended {
                    append("\n", self.pending.history.get_mut(idx), false)?;
                }
                match fs::rename(name, format!("{name}.1")) {
                    Ok(()) => {
                        if let Some(h) = self.pending.history.get_mut(idx) {
                            h.on_rename();
                        }
                        append(new, self.pending.history.get_mut(idx), true)
                    }
                    Err(e) => {
                        if File::create(name).is_ok()
                            && let Some(h) = self.pending.history.get_mut(idx)
                        {
                            h.on_replace();
                        }
                        let _ = append(new, self.pending.history.get_mut(idx), false);
                        Err(e)
                    }
                }
            });
            if let Err(e) = step {
                self.log(&format!("{name} was lost (some or all of {} bytes): {e}", text.len()));
                self.term.keep_lent();
            }
        }
    }

    /// Says in `generation` that the files are being written (`odd`: nothing, if it says so) or agree again (even).
    fn turn(&mut self, odd: bool) -> io::Result<()> {
        if odd == self.generation.is_multiple_of(2) {
            replace("generation", format!("{}\n", self.generation.wrapping_add(1)).as_bytes())?;
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    /// A round of writing: `generation` is odd, what changed is written, history first, and
    /// `generation` is even, last of all (after a round that failed it stays odd until a later
    /// one ends well). `ended` is what became of the program (`exited CODE`, `killed SIGNAL`), once
    /// it has ended: the `state` file, which until then says `running`, or `hungup` once the pty is closed.
    fn publish(&mut self, ended: Option<&str>) -> io::Result<()> {
        // (Nothing is changed while `generation` says the files agree, no picture's file either.)
        self.turn(true)?;
        let written = self.write(ended);
        // A picture neither screen has any more has no reader left, after a round that failed too.
        self.pictures.retain(|id| {
            let kept = self.term.has_picture(*id);
            if !kept {
                let _ = fs::remove_file(format!("pic-{id}.sixel"));
                self.pending.pic_removed(*id);
            }
            kept
        });
        written?;
        // Remove FIFOs inside the final round so `changes` records them under the final even generation.
        if ended.is_some() {
            for name in ["in", "ctl"] {
                let _ = fs::remove_file(name);
                self.pending.remove(name);
            }
        }
        let cwd_now = file_stamp("cwd");
        if cwd_now != self.cwd_stamp {
            if cwd_now.is_some() {
                self.pending.replace("cwd");
            } else {
                self.pending.remove("cwd");
            }
        }
        let log_op = if !self.published_once {
            Some(Op::Replace("log".into()))
        } else if self.logged > self.log_published {
            Some(Op::Append { name: "log".into(), at: self.log_published as u64, len: self.logged as u64 })
        } else {
            None
        };
        let next_gen = self.generation.wrapping_add(1);
        let entry = changes::format_round(next_gen, &self.pending.to_ops(log_op));
        let text = self.changes.preview(&entry);
        replace(changes::FILE, text.as_bytes())?;
        self.turn(false)?;
        self.changes.commit(entry);
        self.pending.clear();
        self.log_published = self.logged;
        self.cwd_stamp = cwd_now;
        self.alt_published = self.written.get("alt").is_some_and(Option::is_some);
        self.published_once = true;
        Ok(())
    }

    fn write(&mut self, ended: Option<&str>) -> io::Result<()> {
        let out = self.collect(0);
        for (id, data) in self.term.new_pictures() {
            // (One that cannot be written is not on the screen: it goes, its file below, and the log says why.)
            self.pictures.insert(id);
            // (As any file of the pane: put together beside its name and then given it, whatever has the name.)
            match replace(format!("pic-{id}.sixel"), &data) {
                Ok(()) => self.pending.pic_added(id),
                Err(e) => {
                    self.term.keep_pictures(|kept| kept != id);
                    self.log(&format!("a picture was dropped, as its file could not be written: {e}"));
                }
            }
        }
        // Every file is written when it changes. (A picture's rows that went off the top are counted
        // still: its first row is then above row 0. Its last two numbers are its cells, in pixels.)
        let placed = |p: &Picture| {
            let row = if p.off > 0 { format!("-{}", p.off) } else { p.row.to_string() };
            format!("pic-{}.sixel {row} {} {} {} {} {}\n", p.id, p.col, p.cols, p.rows + p.off, p.cell.0, p.cell.1)
        };
        let words = files::modes(&mut self.term);
        let (term, screen, at) = (&self.term, self.term.shown(), self.term.shown().cursor);
        let shown = if screen.cursor_shown { "shown" } else { "hidden" };
        // (The cursor's colour, if the program set one: a fifth word.)
        let colour = term.cursor_colour().map_or(String::new(), |[r, g, b]| format!(" #{r:02x}{g:02x}{b:02x}"));
        // The title is one line: with none, or an empty one, no file.
        let title = Some(term.title()).filter(|title| !title.is_empty()).map(|title| format!("{title}\n"));
        let state = ended.unwrap_or(if self.pty.is_some() { "running" } else { "hungup" });
        let pane = [
            ("title", title),
            ("marks", Some(files::marks(term))),
            ("size", Some(format!("{} {}\n", screen.cols, screen.rows))),
            ("cursor", Some(format!("{} {} {shown} {}{colour}\n", at.row, at.col, screen.cursor_shape))),
            ("modes", Some(format!("{}\n", words))),
            ("state", Some(format!("{state}\n"))),
        ];
        // Each screen has a folder, the same five names in each: `main` always, `alt` while a program
        // has that screen. (`lines`: how many lines are before the first row, then the rows that go on.)
        let folder = |names: [&'static str; 6], alt: bool| {
            let files = files::render(term, alt)?;
            let pictures = files.pictures.iter().filter(|p| p.row < screen.rows).map(placed).collect();
            let texts = [String::new(), files.lines, files.links, pictures, files.screen, files.styled];
            Some(names.into_iter().zip(texts.map(Some)))
        };
        let (main, alt) = (folder(MAIN, false), folder(ALT, true));
        // `shown` is a link to the folder of the screen drawn: `alt` is filled before it is
        // turned there, and goes (with all that is in it) after it is turned back.
        let turn = [("shown", Some(if alt.is_some() { "alt" } else { "main" }.to_string()))];
        let gone = alt.is_none().then_some(("alt", None));
        let files = pane.into_iter().chain(main.into_iter().flatten()).chain(alt.into_iter().flatten());
        let files = files.chain(turn).chain(gone).map(|(name, text)| (name, text.map(String::into_bytes)));
        let absent = |made: io::Result<()>, kind| made.or_else(|e| if e.kind() == kind { Ok(()) } else { Err(e) });
        let write = |name: &str, bytes: Option<&[u8]>| match (name, bytes) {
            ("main" | "alt", Some(_)) => absent(fs::create_dir(name), ErrorKind::AlreadyExists),
            ("alt", None) => absent(fs::remove_dir_all(name), ErrorKind::NotFound),
            ("shown", Some(folder)) => {
                let new = crate::staging(Path::new(name));
                absent(fs::remove_file(&new), ErrorKind::NotFound)?;
                std::os::unix::fs::symlink(String::from_utf8_lossy(folder).as_ref(), &new)?;
                fs::rename(&new, name).inspect_err(|_| _ = fs::remove_file(&new))
            }
            (_, Some(bytes)) => replace(name, bytes),
            (_, None) => absent(fs::remove_file(name), ErrorKind::NotFound),
        };
        // (One that cannot be written fails the round: it is written in a later one, the newest of each.)
        for (name, bytes) in files {
            if self.written.get(name) != Some(&bytes) {
                // (What was in a folder that goes is forgotten first: removing it may fail with its files gone.)
                self.written.retain(|file, _| bytes.is_some() || !file.starts_with(name));
                write(name, bytes.as_deref())?;
                match (name, bytes.as_deref()) {
                    ("main" | "alt", Some(_)) => self.pending.folder(name),
                    ("alt", None) => self.pending.remove_alt(self.alt_published),
                    ("shown", Some(b"alt")) => self.pending.shown = Some("alt"),
                    ("shown", Some(_)) => self.pending.shown = Some("main"),
                    (_, Some(_)) => self.pending.replace(name),
                    (_, None) => self.pending.remove(name),
                }
                self.written.insert(name, bytes);
            }
        }
        // What the program said once is this round's to write, as history is: what a round that
        // fails did not write of it is lost, and the log has the failure. A clipboard set again is
        // written again (what is on the terminal's clipboard may be another's by now).
        if let Some(bytes) = &out.clipboard {
            replace("clipboard", bytes)?;
            self.pending.replace("clipboard");
        }
        // The directory the program says it is in: kept if it is one of this machine (no host
        // named, or this one's name or address), and forgotten if it is another machine's (a
        // shell at the far end of ssh): a path of there means nothing here.
        // (The file is the program's to write too: what it says is written, whatever was written last.)
        if let Some((host, path)) = &out.cwd {
            let same = |name: &str| name.eq_ignore_ascii_case(host);
            let here = host.is_empty()
                || ["localhost", "127.0.0.1", "[::1]"].into_iter().any(same)
                || sys::host().is_some_and(|name| same(&name));
            match (here, path.starts_with('/')) {
                (true, true) => {
                    replace("cwd", format!("{path}\n").as_bytes())?;
                    self.pending.replace("cwd");
                }
                (true, false) => {}
                (false, _) => {
                    write("cwd", None)?;
                    if self.cwd_stamp.is_some() {
                        self.pending.remove("cwd");
                    }
                }
            }
        }
        // What the program wanted noticed last: a number that grows with each round that writes
        // one (so that the same words twice are two), then the words; the number alone is the bell.
        if let Some(text) = &out.notice {
            self.noticed = self.noticed.wrapping_add(1);
            replace("notice", (format!("{} {text}", self.noticed).trim_end().to_string() + "\n").as_bytes())?;
            self.pending.replace("notice");
        }
        Ok(())
    }
}
