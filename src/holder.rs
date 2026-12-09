//! The holder: the one small process that keeps a pane. It owns the pty and
//! the emulator, publishes what the terminal shows as files in the pane's
//! directory (its working directory), and takes bytes and commands from two
//! FIFOs. It handles no signals: killed, it is gone, and the kernel hangs up
//! the program of a pane with a terminal.

use crate::sys::{self, Winsize};
use crate::term::files::{self, Ctl};
use crate::term::{CellPx, Out, SIZE_MAX, TERM, Term, Which};
use crate::{Failed, plain, replace};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// While the program keeps writing (never a millisecond without output), the screen files are
/// replaced at most once in this long (40 times a second).
pub(crate) const PUBLISH_EVERY: Duration = Duration::from_millis(25);
/// What a program wrote before it went quiet is shown at once, but not sooner than this after
/// the last time (125 times a second, for a program that writes a little every few milliseconds).
pub(crate) const PUBLISH_QUIET: Duration = Duration::from_millis(8);
/// A program has gone quiet when it wrote nothing for this long.
const QUIET: Duration = Duration::from_millis(1);
/// Small interactive input (typing, not a paste) arms immediate echo publishing for this window.
const PROMPT_INPUT_MAX: usize = 64;
const PROMPT_OUTPUT_MAX: usize = 256;
const PROMPT_WINDOW: Duration = Duration::from_millis(50);
/// The most output read from the program between two publishes; past it the
/// program waits, as it would on any slow terminal.
const READ_BUDGET: usize = 512 << 10;
/// The most typed bytes and answers waiting for the program; past it `in` is
/// not read, so its writers wait.
const INPUT_MAX: usize = 64 << 10;
/// `history` becomes `history.1` when it is longer than this.
const HISTORY_MAX: u64 = 4 << 20;
const LINE_MAX: usize = 8 << 20;
const CTL_LINE_MAX: usize = 1280;
const LOG_MAX: usize = 64 << 10;
/// The longest a program may hold its screen back while it draws (mode 2026).
pub(crate) const DRAWING_MAX: Duration = Duration::from_millis(500);

/// A holder looks this often whether its directory is still there.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A screen's folder, then its files in it, in the order they are written: the facts, then the text.
const MAIN: [&str; 6] = ["main", "main/lines", "main/pictures", "main/screen", "main/screen.styled", "main/cursor"];
pub(crate) const ALT: [&str; 6] = ["alt", "alt/lines", "alt/pictures", "alt/screen", "alt/screen.styled", "alt/cursor"];

pub(crate) struct Holder {
    pub(crate) term: Term,
    /// In tests, a picture of the pane's directory that writes go to instead (and may fail in).
    #[cfg(test)]
    pub(crate) fake: Option<crate::tests::Fake>,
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
    logged: usize,
    /// History taken from the emulator and not yet in `history`, in order: while there is any, no
    /// more is taken and no round ends well.
    owed: Vec<u8>,
}

/// Keeps the pane whose directory is the working directory until its program
/// ends. `fux start` locked the directory and handed the lock over as this
/// process's standard input: it is held for exactly as long as the holder lives.
pub fn hold(args: &[OsString]) -> Result<(), Failed> {
    let [cwd, program, program_args @ ..] = args else { return Err("hold is started by `fux start`".into()) };
    // Refuse bare invocations whose stdin is not the pane directory handed over by `fux start`.
    let lock = io::stdin().as_fd().try_clone_to_owned().map(File::from).and_then(|file| file.metadata());
    let same = lock.and_then(|lock| {
        fs::metadata(".").map(|here| lock.is_dir() && (lock.dev(), lock.ino()) == (here.dev(), here.ino()))
    });
    if !matches!(same, Ok(true)) {
        return Err("hold is started by `fux start`".into());
    }
    // The main screen's folder is there before anything else the holder makes.
    fs::create_dir("main").map_err(|e| format!("cannot make main/: {e}"))?;
    // The first size is COLUMNS x LINES when the starter set them (the viewer
    // does, for key scripts), and 80x24 otherwise. `resize` changes it later.
    let number = |name: &str, or: u16| {
        let Some(value) = std::env::var_os(name) else { return Ok(or) };
        let size = value.to_str().and_then(|n| n.parse().ok()).filter(|n| (1..=SIZE_MAX).contains(&usize::from(*n)));
        size.ok_or(format!("{name} is not a number from 1 to {SIZE_MAX}"))
    };
    let (cols, rows) = (number("COLUMNS", 80)?, number("LINES", 24)?);
    let size = winsize(cols, rows, None);
    let mut child = Command::new(program);
    child.args(program_args).current_dir(cwd);
    // The slave stays open until this function ends, so that output a program wrote just before it
    // ended is not thrown away (macOS drops it when the last slave closes).
    let (master, slave) = sys::pty(size).map_err(|e| format!("cannot open a pty: {e}"))?;
    let stdio = || slave.try_clone().map(Stdio::from).map_err(|e| format!("cannot copy the pty: {e}"));
    // The program is told what terminal it is in, and no size but the terminal's own. (Which
    // pane it is in, it finds in the files: `lib/here`.)
    child.env("TERM", TERM).env_remove("COLUMNS").env_remove("LINES");
    child
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", crate::TERM_PROGRAM)
        .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    child.stdin(stdio()?).stdout(stdio()?).stderr(stdio()?);
    sys::new_session(&mut child, true);
    let mut holder = Holder::new(Term::new(usize::from(cols), usize::from(rows)));
    holder.pty = Some((master, Vec::new()));
    holder.term.told().name = format!("{} {}", crate::TERM_PROGRAM, env!("CARGO_PKG_VERSION"));
    holder.start(child)
}

/// A pty's size: in cells, and in pixels by the cell (width, height) of the terminal a viewer shows the
/// pane on, as the emulator tells a program that asks (0 when not known; at most what a winsize holds).
fn winsize(cols: u16, rows: u16, cell: Option<CellPx>) -> Winsize {
    let (w, h) = cell.map_or((0, 0), |c| (c.w.get(), c.h.get()));
    Winsize { cols, rows, xpixel: cols.saturating_mul(w), ypixel: rows.saturating_mul(h) }
}

/// Whether the pane has unpublished changes, and how urgently the next round should be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dirty {
    Clean,
    /// Small interactive output shortly after user input (outside mode 2026): publish immediately.
    Prompt(Instant),
    /// Active or burst output (first dirty at, last byte heard at): coalesce at 40–125 Hz.
    Active {
        first: Instant,
        heard: Instant,
    },
}

/// How long it is from `now` until the next round of writing, of what is not written since `dirty`.
/// A program in the middle of drawing (mode 2026) is not shown until it says it is done, or the
/// oldest of what is not written is half a second old: nothing it wrote waits longer, so one that
/// never says so, or says it again at once, cannot freeze its pane. Small interactive echoes right
/// after typing publish immediately; other output is shown 25 ms after the last round, or sooner
/// once it has gone quiet for a millisecond (and at least 8 ms after the last round).
pub(crate) fn round_due(
    now: Instant,
    dirty: Dirty,
    published: Instant,
    budget: usize,
    drawing: bool,
) -> Option<Duration> {
    let left = |since: Instant, long: Duration| long.saturating_sub(now.duration_since(since));
    match dirty {
        Dirty::Clean => None,
        Dirty::Prompt(first) | Dirty::Active { first, .. } if drawing => Some(left(first, DRAWING_MAX)),
        Dirty::Prompt(_) if budget > 0 => Some(Duration::ZERO),
        Dirty::Prompt(_) => Some(left(published, PUBLISH_EVERY)),
        Dirty::Active { .. } if budget == 0 => Some(left(published, PUBLISH_EVERY)),
        Dirty::Active { heard, .. } => {
            Some(left(published, PUBLISH_EVERY).min(left(published, PUBLISH_QUIET).max(left(heard, QUIET))))
        }
    }
}

/// The holder loop's timers and read budget: `next` says what is due at a moment.
pub(crate) struct Pace {
    /// Whether there are unpublished changes and their urgency.
    pub(crate) dirty: Dirty,
    /// The last round and look, when the budget was filled, and when small interactive input arrived.
    published: Instant,
    looked: Instant,
    filled: Instant,
    typed: Option<Instant>,
    /// What may still be read from the program before the next round or refill.
    pub(crate) budget: usize,
}

/// What the holder's loop does next: a round of writing, a look whether its directory is there, or a wait (ms).
#[derive(Debug, PartialEq)]
pub(crate) enum Tick {
    Round,
    Look,
    Wait(i32),
}

/// One write of a round: a cached pane file (`Sync`, `None` removes it), the clipboard (`Clipboard`),
/// a notice (`Notice`), or the program's working directory (`Cwd(host, path)`).
enum Step {
    Sync(&'static str, Option<Vec<u8>>),
    Clipboard(Vec<u8>),
    Notice(Vec<u8>),
    Cwd(String, String),
}

impl Pace {
    /// The last round, look, and budget refill: at the start.
    pub(crate) fn new([published, looked, filled]: [Instant; 3]) -> Self {
        Pace { dirty: Dirty::Clean, published, looked, filled, typed: None, budget: READ_BUDGET }
    }

    /// Notes `bytes` arriving on `in`: small interactive typing arms immediate echo publishing,
    /// while a large paste disarms it so burst echoes coalesce normally.
    pub(crate) fn on_input(&mut self, now: Instant, bytes: usize) {
        self.typed = (bytes > 0 && bytes <= PROMPT_INPUT_MAX).then_some(now);
    }

    /// Notes `bytes` read from the program's pty at `now`.
    pub(crate) fn on_output(&mut self, now: Instant, bytes: usize) {
        let first = match self.dirty {
            Dirty::Clean => now,
            Dirty::Prompt(first) | Dirty::Active { first, .. } => first,
        };
        let prompt = bytes <= PROMPT_OUTPUT_MAX
            && self.budget > 0
            && !matches!(self.dirty, Dirty::Active { .. })
            && self.typed.is_some_and(|at| now.saturating_duration_since(at) <= PROMPT_WINDOW);
        self.dirty = if prompt { Dirty::Prompt(first) } else { Dirty::Active { first, heard: now } };
    }

    /// Marks the pane dirty from a control command or an unfinished (odd-generation) round.
    pub(crate) fn mark_dirty(&mut self, now: Instant) {
        if self.dirty == Dirty::Clean {
            self.dirty = Dirty::Active { first: now, heard: self.published };
        }
    }

    /// What is due at `now`, one thing at a time; the wait is for the first of them, and none after one was
    /// done (what is next is worked out anew). To the millisecond above.
    pub(crate) fn next(&mut self, now: Instant, drawing: bool) -> Tick {
        // How long it still is until `long` after a moment: no time, once that has come.
        let left = |since: Instant, long: Duration| long.saturating_sub(now.duration_since(since));
        let round = round_due(now, self.dirty, self.published, self.budget, drawing);
        // The budget is for what is read between two screens; while a program in the middle
        // of drawing is not shown, for what is read in the time of one.
        let refill = (self.budget == 0).then(|| left(self.filled, PUBLISH_EVERY));
        let look = left(self.looked, LOOK_EVERY);
        if round == Some(Duration::ZERO) {
            return Tick::Round;
        } else if refill == Some(Duration::ZERO) {
            (self.budget, self.filled) = (READ_BUDGET, now);
        } else if look.is_zero() {
            self.looked = now;
            return Tick::Look;
        }
        // (In milliseconds, a wait too long to say is the longest that can be.)
        let wait = round.into_iter().chain(refill).fold(look, Duration::min).as_nanos().div_ceil(1_000_000);
        Tick::Wait(i32::try_from(wait).unwrap_or(i32::MAX))
    }

    /// A round was written (well or not) at `now`.
    pub(crate) fn published(&mut self, now: Instant) {
        (self.dirty, self.published, self.filled, self.typed, self.budget) =
            (Dirty::Clean, now, now, None, READ_BUDGET);
    }
}

impl Holder {
    /// A holder with no program, whose directory has only `main` in it.
    pub(crate) fn new(term: Term) -> Self {
        Holder {
            term,
            #[cfg(test)]
            fake: None,
            pty: None,
            written: HashMap::from([("main", Some(Vec::new()))]),
            generation: 0,
            noticed: 0,
            ctl_line: Vec::new(),
            pictures: BTreeSet::new(),
            logged: 0,
            owed: Vec::new(),
        }
    }

    /// The birth of a pane: the FIFOs, `generation` 1, `holder` and `run`, which commits it; then the program
    /// is started, its number written to `pid`, and the pane kept until it ends or goes: the holder's end.
    fn start(mut self, mut program: Command) -> Result<(), Failed> {
        // Which run this is: 128 bits that no other run has, written once and in no round.
        let run = || {
            let mut bits = [0; 16];
            sys::open("/dev/urandom", false)?.read_exact(&mut bits)?;
            replace("run", format!("{:032x}\n", u128::from_ne_bytes(bits)).as_bytes())
        };
        let fifos = sys::fifo("in").and_then(|input| Ok((input, sys::fifo("ctl")?)));
        let born = fifos.and_then(|fifos| {
            self.turn(true)?;
            replace("holder", format!("{}\n", std::process::id()).as_bytes())?;
            run().map(|()| fifos)
        });
        let (input, ctl) = born.map_err(|e| format!("cannot make the FIFOs, the holder or the run: {e}"))?;
        // The program's end arrives as a line on a pipe, so the loop waits on it
        // like on everything else.
        let (mut ended, mut end_writer) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
        // 127 when the system says there is no such file (the program, its `#!` interpreter, its directory), else
        // 126. The folder keeps its `run` with no `pid` and no `state`: it reads as lost.
        let mut child = match program.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = fs::remove_file("in");
                let _ = fs::remove_file("ctl");
                let code = if e.kind() == ErrorKind::NotFound { 127 } else { 126 };
                return Err(Failed(code, format!("cannot start {}: {e}", program.get_program().to_string_lossy())));
            }
        };
        // The program's number, which leads its own process group: what `kill SIGNAL` is sent to. (A pid_t
        // always fits; one that did not could not be signalled, so the program is not kept.)
        let Ok(pid) = i32::try_from(child.id()) else {
            let _ = child.kill().and_then(|()| child.wait());
            return Err(format!("the program's number {} is out of range", child.id()).into());
        };
        // From here the program runs, and is held whatever cannot be written of it: a holder that
        // left now would leave it running with nothing that keeps it.
        if let Err(e) = replace("pid", format!("{pid}\n").as_bytes()) {
            self.log(&format!("the program runs, but its `pid` could not be written: {e}"));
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
        Ok(self.run(pid, &input, &ctl, &mut ended)?)
    }

    /// Keeps the pane of the program `pid` until it ends, or the pane is closed: either is the holder's end.
    fn run(mut self, pid: i32, input: &File, ctl: &File, ended: &mut PipeReader) -> Result<(), String> {
        // The program runs (it may have removed its folder already): what cannot be written is logged.
        if let Err(e) = self.publish(None) {
            self.log(&format!("cannot write the pane's files: {e}"));
        }
        // (The pane is up: `fux start` waits for this line.)
        let _ = crate::say(b"");

        let mut buffer = vec![0u8; 64 << 10];
        let mut pace = Pace::new([Instant::now(); 3]);
        loop {
            let now = Instant::now();
            let wait = match pace.next(now, self.term.shown().sync() && self.pty.is_some()) {
                Tick::Round => {
                    // What could not be written waits, or is still changed: the next round writes it,
                    // which the program's next output, a command, its end or an odd generation on the
                    // look tick brings.
                    if let Err(e) = self.publish(None) {
                        self.log(&format!("cannot write the pane's files: {e}"));
                    }
                    pace.published(Instant::now());
                    0
                }
                // The directory is the pane: when it is gone, so is this.
                Tick::Look if fs::symlink_metadata("ctl").is_err() => return Ok(()),
                Tick::Look => {
                    if !self.generation.is_multiple_of(2) {
                        pace.mark_dirty(now);
                    }
                    0
                }
                Tick::Wait(wait) => wait,
            };
            let waiting = self.pty.as_ref().map_or(0, |(_, waiting)| waiting.len());
            let read = if pace.budget > 0 { sys::POLLIN } else { 0 };
            let write = if waiting == 0 { 0 } else { sys::POLLOUT };
            let wanted = [
                (Some(ended.as_fd()), sys::POLLIN),
                (Some(ctl.as_fd()), sys::POLLIN),
                (self.pty.as_ref().map(|(master, _)| master.as_fd()), read | write),
                (Some(input.as_fd()), if waiting < INPUT_MAX { sys::POLLIN } else { 0 }),
            ];
            // (What fails here is said in the log, while `generation` is odd, and nowhere else.)
            let [ended_now, commanded, program, typed] = match sys::wait(wanted, wait) {
                Ok(ready) => ready,
                Err(e) => {
                    self.log(&format!("cannot wait: {e}"));
                    return Err(String::new());
                }
            };
            // The program's end comes before what `ctl` says in the same wake: no signal is sent after it.
            // The last round writes `state` and removes the FIFOs.
            if ended_now != 0 {
                let mut state = String::new();
                let _ = ended.read_to_string(&mut state);
                self.end(&state);
                return Ok(());
            }
            // `ctl` is the sentinel: a holder that finds it gone (the pane closed, its folder removed) leaves
            // at once, and writes no `state`.
            if commanded != 0 {
                if fs::symlink_metadata("ctl").is_err() {
                    return Ok(());
                }
                let n = (&*ctl).read(&mut buffer).unwrap_or(0);
                let lines = crate::lines(&mut self.ctl_line, buffer.get(..n).unwrap_or(&[]), CTL_LINE_MAX);
                for line in lines {
                    let dirty = match line {
                        None => {
                            self.log(&format!("ctl: a line over {CTL_LINE_MAX} bytes was dropped"));
                            true
                        }
                        Some(line) if line.trim().is_empty() => false,
                        Some(line) => self.command(pid, &line).unwrap_or_else(|e| {
                            self.log(&format!("ctl: {line}: {e}"));
                            true
                        }),
                    };
                    if dirty {
                        pace.mark_dirty(Instant::now());
                    }
                }
            }
            if program & !sys::POLLOUT != 0 && pace.budget > 0 {
                let n = self.read_program(&mut buffer, &mut pace.budget);
                if n > 0 {
                    pace.on_output(Instant::now(), n);
                }
            }
            if typed != 0 {
                let room = INPUT_MAX.saturating_sub(self.pty.as_ref().map_or(0, |pty| pty.1.len())).min(buffer.len());
                let n = buffer.get_mut(..room).and_then(|b| (&*input).read(b).ok()).unwrap_or(0);
                if n > 0 {
                    pace.on_input(Instant::now(), n);
                }
                self.pty.iter_mut().for_each(|(_, waiting)| waiting.extend_from_slice(buffer.get(..n).unwrap_or(&[])));
            }
            for (master, waiting) in self.pty.iter_mut().filter(|(_, waiting)| !waiting.is_empty()) {
                let n = master.write(waiting).unwrap_or(0);
                waiting.drain(..n.min(waiting.len()));
            }
        }
    }

    /// The program ended (`state`): the last round, which takes the FIFOs away. It takes the holder, so
    /// nothing is done after it.
    fn end(mut self, state: &str) {
        // What the program wrote last is still in the pty: read it, up to 4 MiB.
        self.drain(4 << 20);
        self.pty = None;
        // (What cannot be written of the last screen is said in the log.)
        if let Err(e) = self.publish(Some(state)) {
            self.log(&format!("cannot write the last screen (the program {state}): {e}"));
        }
    }

    /// A line in `log` (the holder's standard error). The file never passes
    /// 64 KiB: its last line says that it is full. Control characters in what
    /// is quoted are written as `?`, so `cat log` is as safe as the screens.
    fn log(&mut self, line: &str) {
        const FULL: &str = "the log is full: nothing more is written here";
        let line = plain(line);
        // It is written while `generation` is odd, as every other change is (the next round makes it even);
        // a line that cannot be is lost.
        if self.turn(true).is_err() {
            return;
        }
        // Only what was written counts, so a write that fails does not close the log.
        if self.logged + line.len() + 1 + FULL.len() < LOG_MAX {
            if writeln!(io::stderr(), "{line}").is_ok() {
                self.logged += line.len() + 1;
            }
        } else if self.logged < LOG_MAX && writeln!(io::stderr(), "{FULL}").is_ok() {
            self.logged = LOG_MAX;
        }
    }

    /// Feeds the emulator one read of what the program wrote, of no more bytes than are `left`, and takes
    /// them from that; returns how many bytes were read.
    fn read_program(&mut self, buffer: &mut [u8], left: &mut usize) -> usize {
        let buffer = buffer.get_mut(..(*left).min(buffer.len())).unwrap_or_default();
        let Some(n @ 1..) = self.pty.as_ref().and_then(|(m, _)| (&*m).read(buffer).ok()) else { return 0 };
        self.term.feed(buffer.get(..n).unwrap_or(&[]));
        // (Past answers, refusals and history, an `Out` taken with `over` above 0 has nothing: so too below.)
        let _ = self.collect(READ_BUDGET);
        *left = left.saturating_sub(n);
        n
    }

    /// Reads what the program has written and was not read yet, `most` bytes of it at most.
    fn drain(&mut self, mut most: usize) {
        let mut buffer = vec![0u8; 64 << 10];
        while most > 0 && self.read_program(&mut buffer, &mut most) > 0 {}
    }

    /// Takes what the emulator produced: answers go to the program and refusals to the log now,
    /// and history to its files once `over` bytes of it wait. What the program said once (a
    /// clipboard, a directory, a notice) comes with `over` 0 alone, and is the caller's to write.
    fn collect(&mut self, over: usize) -> Out {
        // (History is written under an odd `generation`: while that cannot be written, it waits where it is.)
        // (And while what was taken before is not written, the rest waits behind it.)
        let wait = over > 0 && self.term.waits() >= over && (!self.owed.is_empty() || self.turn(true).is_err());
        let over = if wait { usize::MAX } else { over };
        let mut out = self.term.take(over);
        match &mut self.pty {
            Some((_, waiting)) if waiting.len() + out.reply.len() <= INPUT_MAX => waiting.extend_from_slice(&out.reply),
            Some(_) => out
                .refused
                .push("an answer to the program was dropped: as many typed bytes as are kept were waiting for it"),
            None => {}
        }
        out.refused.drain(..).for_each(|refused| self.log(refused));
        if !out.history.is_empty() {
            self.owed.extend_from_slice(out.history.as_bytes());
            // (What cannot be written now fails the next round, which tries it again.)
            let _ = self.history();
        }
        out
    }

    fn command(&mut self, pid: i32, line: &str) -> Result<bool, String> {
        let mut dirty = true;
        match line.parse::<Ctl>()? {
            // Anyone may have something noticed, as a program's own notice.
            Ctl::Notify(text) => self.term.notice(&text),
            // Closing the master is the hangup. What the program and its
            // children do about it is theirs to decide.
            Ctl::Kill(None) => {
                self.pty = None;
                return Ok(true);
            }
            // A signal goes to the group the program leads. (The holder has not seen it end: while any
            // member of the group lives its number is not given out again.)
            Ctl::Kill(Some(signal)) => return sys::signal_to(-pid, signal).map(|()| true).map_err(|e| e.to_string()),
            Ctl::Resize { cols, rows, cell } => {
                // (A cell is cut to what the pty's size in pixels holds, so that what a program is told agrees everywhere.)
                let cell =
                    cell.and_then(|c| CellPx::new(c.w.get().min(u16::MAX / cols), c.h.get().min(u16::MAX / rows)));
                // What the program has written so far, it wrote for the old size:
                // it is drawn at that size first (up to 1 MiB of it).
                self.drain(1 << 20);
                let Some((master, _)) = &self.pty else {
                    return Err("the program was hung up".into());
                };
                sys::set_winsize(master, winsize(cols.get(), rows.get(), cell)).map_err(|e| e.to_string())?;
                // (The size reported in-band, mode 2048, goes to the program below, whether it printed or not.)
                self.term.resize(usize::from(cols.get()), usize::from(rows.get()), cell);
            }
            // The colours of the terminal a viewer shows the pane on, for a program that asks about one
            // (memory only: changes no pane file on its own).
            Ctl::Colours(colours) => {
                self.term.tell_colours(colours);
                dirty = false;
            }
        }
        let _ = self.collect(READ_BUDGET);
        Ok(dirty)
    }

    /// Appends the lines that scrolled off (`owed`): history only grows. When it has passed 4 MiB it
    /// is put aside, at a line's end, as `history.1`. What could not be written stays owed, and is
    /// written first by the next try: `history` is never cut.
    fn history(&mut self) -> io::Result<()> {
        let said = |e: io::Error| io::Error::new(e.kind(), format!("history: {e}"));
        // (A line that passed 8 MiB is ended before what is owed of it is written.)
        for _ in 0..end_lines(&mut self.term, &mut self.owed) {
            self.log("a line that never ends was ended in history: the text has a line's end there");
        }
        let size = || fs::metadata("history").map_or(0, |m| m.len());
        // (A fake's history is never put aside: so no test reads or renames a real one.)
        #[cfg(test)]
        let size = || if self.fake.is_some() { 0 } else { size() };
        let mut size = size();
        // History past 4 MiB that ends a line is put aside before more is written to it: so a
        // rotation that failed is tried again first, and nothing is written past it meanwhile.
        let last = |file: File| {
            let mut last = [0];
            file.read_exact_at(&mut last, size.saturating_sub(1)).map(|()| last == *b"\n")
        };
        if size > HISTORY_MAX && sys::open("history", false).and_then(last).unwrap_or(false) {
            fs::rename("history", "history.1").map_err(said)?;
            // (`history` is there again at once, even with nothing owed: the round ends with one.)
            self.append(0).map_err(said)?;
            size = 0;
        }
        if self.owed.is_empty() {
            return Ok(());
        }
        let aside = size > HISTORY_MAX;
        if let Some(end) = self.owed.iter().rposition(|byte| *byte == b'\n').filter(|_| aside) {
            self.append(end + 1).map_err(said)?;
            fs::rename("history", "history.1").map_err(said)?;
        }
        self.append(self.owed.len()).map_err(said)
    }

    /// Appends the first `upto` bytes of what is owed to `history`, and takes off it what was written.
    fn append(&mut self, upto: usize) -> io::Result<()> {
        let text = self.owed.get(..upto).unwrap_or_default();
        let append = || {
            let mut written = 0;
            let done = OpenOptions::new().append(true).create(true).open("history").and_then(|mut file| {
                while let Some(rest) = text.get(written..).filter(|rest| !rest.is_empty()) {
                    match file.write(rest) {
                        Ok(0) => return Err(ErrorKind::WriteZero.into()),
                        Ok(n) => written += n,
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            });
            (written, done)
        };
        #[cfg(test)]
        let mut append = || self.fake.as_mut().map_or_else(append, |fake| fake.append(text));
        let (written, done) = append();
        self.owed.drain(..written);
        done
    }

    /// Writes the file `name` (`main` and `alt` are folders, `shown` a link to one, and `history` is only
    /// made), or removes it (`None`; a folder with all that is in it). An error says which file it was.
    #[cfg_attr(not(test), expect(clippy::unused_self, clippy::needless_pass_by_ref_mut, reason = "tests' fake"))]
    fn put(&mut self, name: &str, bytes: Option<&[u8]>) -> io::Result<()> {
        let absent = |made: io::Result<()>, kind| made.or_else(|e| if e.kind() == kind { Ok(()) } else { Err(e) });
        let put = || match (name, bytes) {
            ("history", Some(_)) => OpenOptions::new().create(true).append(true).open(name).map(drop),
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
        #[cfg(test)]
        let mut put = || self.fake.as_mut().map_or_else(put, |fake| fake.put(name, bytes));
        put().map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))
    }

    /// Says in `generation` that the files are being written (`odd`: nothing, if it says so) or agree again (even).
    fn turn(&mut self, odd: bool) -> io::Result<()> {
        if odd == self.generation.is_multiple_of(2) {
            self.put("generation", Some(format!("{}\n", self.generation.wrapping_add(1)).as_bytes()))?;
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    /// A round of writing: `generation` is odd, what changed is written, history first, and
    /// `generation` is even, last of all (after a round that failed it stays odd until a later
    /// one ends well). `ended` is what became of the program (`exited CODE`, `killed SIGNAL`), once
    /// it has ended: the `state` file, which until then is absent, or `hungup` once the pty is closed.
    /// `state` is tried after the rest of the round, even one that failed: the last screen is surely there
    /// only when `generation` is even after it. Once the round is open, a failed write leaves it odd and
    /// `log` says why. A round that cannot be opened writes no `state`, and maybe no `log` line.
    pub(crate) fn publish(&mut self, ended: Option<&str>) -> io::Result<()> {
        // (Nothing is changed while `generation` says the files agree.)
        self.turn(true)?;
        // What history a round before could not write is tried first. While some is owed, the rest of what
        // the emulator made waits in it (and with it what the program said once: so the round is planned only
        // now), and the round fails once every other write has been tried.
        let owed = self.history();
        let out = self.collect(if self.owed.is_empty() { 0 } else { usize::MAX });
        for (id, data) in self.term.new_pictures() {
            // (One that cannot be written is not on the screen: it goes, its file below, and the log says why.)
            self.pictures.insert(id);
            if let Err(e) = self.put(&format!("pic-{id}.sixel"), Some(&data)) {
                self.term.keep_pictures(|kept| kept != id);
                self.log(&format!("a picture was dropped, as its file could not be written: {e}"));
            }
        }
        // (One file that cannot be written fails the round: it is written in a later one, the newest of each.)
        let wrote = self.plan(out).into_iter().try_for_each(|step| match step {
            Step::Sync(name, bytes) => {
                // (What a file that goes had is forgotten first, with `alt` all that was in it: removing may fail
                // with it gone.)
                if bytes.is_none() {
                    self.written.retain(|file, _| *file != name && (name != "alt" || !ALT.contains(file)));
                }
                self.put(name, bytes.as_deref())?;
                self.written.insert(name, bytes);
                Ok(())
            }
            Step::Clipboard(bytes) => self.put("clipboard", Some(&bytes)),
            Step::Notice(bytes) => {
                self.put("notice", Some(&bytes))?;
                self.noticed = self.noticed.wrapping_add(1);
                Ok(())
            }
            // The directory the program says it is in: kept if it is one of this machine (no host named,
            // or this one's name or address, asked only now), and forgotten if it is another machine's (a
            // shell at the far end of ssh): a path of there means nothing here.
            Step::Cwd(host, path) => {
                let same = |name: &str| name.eq_ignore_ascii_case(&host);
                let here = host.is_empty()
                    || ["localhost", "127.0.0.1", "[::1]"].into_iter().any(same)
                    || sys::host().is_some_and(|name| same(&name));
                match (here, path.starts_with('/')) {
                    (true, true) => self.put("cwd", Some(format!("{path}\n").as_bytes())),
                    (true, false) => Ok(()),
                    (false, _) => self.put("cwd", None),
                }
            }
        });
        let wrote = wrote.and(owed).and_then(|()| self.history());
        // A picture neither screen has any more has no reader left, after a round that failed too.
        let gone: Vec<u32> = self.pictures.iter().copied().filter(|id| !self.term.has_picture(*id)).collect();
        for id in gone {
            let _ = self.put(&format!("pic-{id}.sixel"), None);
            self.pictures.remove(&id);
        }
        let state = ended.or(self.pty.is_none().then_some("hungup")).map(|state| format!("{state}\n").into_bytes());
        if let Some(bytes) = state.as_deref().filter(|_| self.written.get("state") != Some(&state)) {
            // (When both fail, both are said.)
            match (&wrote, self.put("state", Some(bytes))) {
                (Err(e), Err(state)) => return Err(io::Error::new(e.kind(), format!("{e}; and {state}"))),
                (_, stated) => stated?,
            }
            self.written.insert("state", state);
        }
        wrote?;
        // The last round, after the program's end, takes the FIFOs away: nothing reads them from here on.
        if ended.is_some() {
            for fifo in ["in", "ctl"] {
                self.put(fifo, None)?;
            }
        }
        self.turn(false)
    }

    /// A round's writes, in memory and in order: the pane's files that changed since they were written last
    /// (every file is written when it changes), then what the program said once.
    fn plan(&self, out: Out) -> Vec<Step> {
        let (term, screen) = (&self.term, self.term.shown());
        // The title is one line: with none, or an empty one, no file.
        let title = Some(term.title()).filter(|title| !title.is_empty()).map(|title| format!("{title}\n"));
        let pane = [
            ("title", title),
            ("marks", Some(files::marks(term))),
            ("marks.dropped", Some(format!("{}\n", term.marks_dropped()))),
            ("size", Some(format!("{} {}\n", screen.cols(), screen.rows()))),
            ("modes", Some(files::modes(term) + "\n")),
        ];
        // Each screen has a folder, the same five names in each: `main` always, `alt` while a program
        // has that screen. (`lines`: how many lines are before the first row, then the rows that go on.)
        let folder = |names: [&'static str; 6], which| {
            let files = files::render(term, which)?;
            let texts = [String::new(), files.lines, files.pictures, files.screen, files.styled, files.cursor];
            Some(names.into_iter().zip(texts.map(Some)))
        };
        let (main, alt) = (folder(MAIN, Which::Main), folder(ALT, Which::Alt));
        // `shown` is a link to the folder of the screen drawn: `alt` is filled before it is
        // turned there, and goes (with all that is in it) after it is turned back.
        let hist = [("history", Some(String::new()))];
        let turn = [("shown", Some(if alt.is_some() { "alt" } else { "main" }.to_string()))];
        let gone = alt.is_none().then_some(("alt", None));
        let files = pane.into_iter().chain(hist).chain(main.into_iter().flatten()).chain(alt.into_iter().flatten());
        let files = files.chain(turn).chain(gone).map(|(name, text)| (name, text.map(String::into_bytes)));
        let files = files.filter(|(name, bytes)| self.written.get(name) != Some(bytes));
        let mut plan: Vec<_> = files.map(|(name, bytes)| Step::Sync(name, bytes)).collect();
        // What the program said once is this round's to write, as history is: what a round that
        // fails did not write of it is lost, and the log has the failure. A clipboard set again is
        // written again (what is on the terminal's clipboard may be another's by now).
        plan.extend(out.clipboard.map(Step::Clipboard));
        // The directory the program says it is in, and on which host: whether it is kept is asked when it is
        // written. (The file is the program's to write too: what it says is written, whatever was written last.)
        plan.extend(out.cwd.map(|(host, path)| Step::Cwd(host, path)));
        // What the program wanted noticed last: a number that grows with each round that writes
        // one (so that the same words twice are two), then the words; the number alone is the bell.
        if let Some(text) = &out.notice {
            let notice = format!("{} {text}", self.noticed.wrapping_add(1)).trim_end().to_string() + "\n";
            plan.push(Step::Notice(notice.into_bytes()));
        }
        plan
    }
}

/// Ends the line history ends in where it passes 8 MiB, again after each 8 MiB of what follows, in
/// `owed` (the end of history the emulator gave): a line break the program did not print (marks
/// count from there), before a character, not in it. Says how many it put in.
pub(crate) fn end_lines(term: &mut Term, owed: &mut Vec<u8>) -> usize {
    let mut ended = 0;
    while let Some(back) = term.open_line().and_then(|open| open.checked_sub(LINE_MAX)).filter(|back| *back > 0) {
        let first = owed.len().saturating_sub(back);
        let at = (0..=first).rev().find(|at| owed.get(*at).is_none_or(|byte| byte & 0xC0 != 0x80)).unwrap_or(0);
        if !term.end_line(owed.len() - at) {
            break;
        }
        owed.insert(at, b'\n');
        ended += 1;
    }
    ended
}
