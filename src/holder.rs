//! The holder: the one small process that keeps a pane. It owns the pty and
//! the emulator, publishes what the terminal shows as files in the pane's
//! directory (its working directory), and takes bytes and commands from two
//! FIFOs. It handles no signals: killed, it is gone, and the kernel hangs up
//! the program of a pane with a terminal.

use crate::sys::{self, Winsize};
use crate::term::{Colours, Out, SIZE_MAX, TERM, Term, colour, files};
use crate::{Failed, plain, replace};
use std::collections::HashMap;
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
/// `history` becomes `history.1` when it is longer than this.
const HISTORY_MAX: u64 = 4 << 20;
const LINE_MAX: usize = 8 << 20;
const CTL_LINE_MAX: usize = 1280;
const LOG_MAX: usize = 64 << 10;
/// The longest a program may hold its screen back while it draws (mode 2026).
const DRAWING_MAX: Duration = Duration::from_millis(500);

/// A holder looks this often whether its directory is still there.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A screen's folder, then its files in it, in the order they are written: the facts, then the text.
const MAIN: [&str; 5] = ["main", "main/lines", "main/screen", "main/screen.styled", "main/cursor"];
const ALT: [&str; 5] = ["alt", "alt/lines", "alt/screen", "alt/screen.styled", "alt/cursor"];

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
    logged: usize,
    /// History taken from the emulator and not yet in `history`, in order: while there is any, no
    /// more is taken and no round ends well.
    owed: Vec<u8>,
    /// The program's number, which leads its own process group: what `kill SIGNAL` is sent to.
    program: i32,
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
    let mut holder = Holder {
        term: Term::new(usize::from(cols), usize::from(rows)),
        pty: Some((master, Vec::new())),
        written: HashMap::from([("main", Some(Vec::new()))]),
        generation: 0,
        noticed: 0,
        ctl_line: Vec::new(),
        logged: 0,
        owed: Vec::new(),
        program: 0,
    };
    holder.term.told().name = format!("{} {}", crate::TERM_PROGRAM, env!("CARGO_PKG_VERSION"));
    holder.start(child)
}

/// A pty's size: in cells, and in pixels by the cell (width, height) of the terminal a viewer shows the
/// pane on, as the emulator tells a program that asks (0 when not known; at most what a winsize holds).
fn winsize(cols: u16, rows: u16, cell: Option<(u16, u16)>) -> Winsize {
    let (w, h) = cell.unwrap_or_default();
    let (xpixel, ypixel) = (cols.saturating_mul(w), rows.saturating_mul(h));
    Winsize { cols, rows, xpixel, ypixel }
}

/// How long it is from `now` until the next round of writing, of what is not written since `dirty`.
/// A program in the middle of drawing (mode 2026) is not shown until it says it is done, or the
/// oldest of what is not written is half a second old: nothing it wrote waits longer, so one that
/// never says so, or says it again at once, cannot freeze its pane. Any other is shown 25 ms after
/// the last round, or sooner once it has gone quiet: nothing more from it for a millisecond
/// (whatever else the holder was woken for meanwhile), and not because it is not being read.
pub(crate) fn round_due(
    now: Instant,
    dirty: Option<Instant>,
    published: Instant,
    heard: Instant,
    budget: usize,
    drawing: bool,
) -> Option<Duration> {
    let left = |since: Instant, long: Duration| long.saturating_sub(now.duration_since(since));
    dirty.map(|first| match budget {
        _ if drawing => left(first, DRAWING_MAX),
        0 => left(published, PUBLISH_EVERY),
        _ => left(published, PUBLISH_EVERY).min(left(published, PUBLISH_QUIET).max(left(heard, QUIET))),
    })
}

impl Holder {
    /// The birth of a pane: the FIFOs, `generation` 1, `holder` and `run`, which commits it; then the program
    /// is started, its number written to `pid`, and the pane kept until the program ends.
    fn start(&mut self, mut program: Command) -> Result<(), Failed> {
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
        self.program = child.id() as i32;
        // From here the program runs, and is held whatever cannot be written of it: a holder that
        // left now would leave it running with nothing that keeps it.
        if let Err(e) = replace("pid", format!("{}\n", self.program).as_bytes()) {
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
        Ok(self.run(&input, &ctl, &mut ended)?)
    }

    fn run(&mut self, input: &File, ctl: &File, ended: &mut PipeReader) -> Result<(), String> {
        // The program runs (it may have removed its folder already): what cannot be written is logged.
        if let Err(e) = self.publish(None) {
            self.log(&format!("cannot write the pane's files: {e}"));
        }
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
            let round = round_due(now, dirty, published, heard, budget, self.term.shown().sync() && self.pty.is_some());
            // The budget is for what is read between two screens; while a program in the middle
            // of drawing is not shown, for what is read in the time of one.
            let refill = (budget == 0).then(|| left(filled, PUBLISH_EVERY));
            let look = left(looked, LOOK_EVERY);
            // What is due is done, one thing at a time; the wait is for the first of them, and none
            // after one was done (what is next is worked out anew). To the millisecond above.
            let wait = round.into_iter().chain(refill).fold(look, Duration::min).as_nanos().div_ceil(1_000_000) as i32;
            if round == Some(Duration::ZERO) {
                // What could not be written waits, or is still changed: the next round writes it,
                // which the program's next output, a command, its end or an odd generation on the
                // look tick brings.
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
                if fs::symlink_metadata("ctl").is_err() {
                    return Ok(());
                }
                if !self.generation.is_multiple_of(2) {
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
                // What the program wrote last is still in the pty: read it, up to 4 MiB.
                self.drain(4 << 20);
                self.pty = None;
                // (What cannot be written of the last screen is said in the log.)
                if let Err(e) = self.publish(Some(&state)) {
                    self.log(&format!("cannot write the last screen (the program {state}): {e}"));
                }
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
                    match line {
                        None => {
                            dirty.get_or_insert_with(Instant::now);
                            self.log(&format!("ctl: a line over {CTL_LINE_MAX} bytes was dropped"));
                        }
                        Some(line) if line.trim().is_empty() => {}
                        Some(line) => {
                            dirty.get_or_insert_with(Instant::now);
                            self.command(&line).unwrap_or_else(|e| self.log(&format!("ctl: {line}: {e}")));
                        }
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
    /// them from that; says whether there were any.
    fn read_program(&mut self, buffer: &mut [u8], left: &mut usize) -> bool {
        let buffer = buffer.get_mut(..(*left).min(buffer.len())).unwrap_or_default();
        let Some(n @ 1..) = self.pty.as_ref().and_then(|(m, _)| (&*m).read(buffer).ok()) else { return false };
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

    fn command(&mut self, line: &str) -> Result<(), String> {
        let mut words = line.split_whitespace();
        match words.next() {
            // Anyone may have something noticed: the words after `notify`, as a program's own notice.
            Some("notify") => self.term.notice(line.trim_start().strip_prefix("notify").unwrap_or_default().trim()),
            Some("kill") => match (words.next(), words.next()) {
                // Closing the master is the hangup. What the program and its
                // children do about it is theirs to decide.
                (None, _) => {
                    self.pty = None;
                    return Ok(());
                }
                // A signal goes to the group the program leads. (The holder has not seen it end: while any
                // member of the group lives its number is not given out again.)
                (Some(number), None) => {
                    let signal = number.parse().ok().filter(|n| *n > 0).ok_or("a signal is a number from 1")?;
                    return sys::signal_to(-self.program, signal).map_err(|e| e.to_string());
                }
                _ => return Err("kill takes one SIGNAL, a number, or none".into()),
            },
            Some("resize") => {
                // (With the size of a cell in pixels of the viewer's terminal, when it knows it: else none is known.
                // A number is its digits, with no sign or 0 before them. A cell is cut to what the pty's size in pixels
                // holds, so that what a program is told agrees everywhere.)
                let number = |word: &str| if word.starts_with(['+', '0']) { 0 } else { word.parse().unwrap_or(0) };
                let numbers: Vec<u16> = words.map(number).collect();
                let (cols, rows, cell) = match numbers[..] {
                    [cols @ 1..=500, rows @ 1..=500] => (cols, rows, None),
                    [cols @ 1..=500, rows @ 1..=500, w @ 1..=u16::MAX, h @ 1..=u16::MAX] => {
                        (cols, rows, Some((w.min(u16::MAX / cols), h.min(u16::MAX / rows))))
                    }
                    _ => {
                        return Err(
                            "resize takes COLS ROWS, each 1 to 500, and then CELLW CELLH, each 1 to 65535, or none"
                                .into(),
                        );
                    }
                };
                // What the program has written so far, it wrote for the old size:
                // it is drawn at that size first (up to 1 MiB of it).
                self.drain(1 << 20);
                let Some((master, _)) = &self.pty else {
                    return Err("the program was hung up".into());
                };
                sys::set_winsize(master, winsize(cols, rows, cell)).map_err(|e| e.to_string())?;
                // (The size reported in-band, mode 2048, goes to the program below, whether it printed or not.)
                self.term.told().cell = cell.map(|(w, h)| (usize::from(w), usize::from(h)));
                self.term.resize(usize::from(cols), usize::from(rows));
            }
            // The colours of the terminal a viewer shows the pane on, for a program that asks about one.
            Some("colours") => {
                let told = |word: &str| match word {
                    "-" => Some(None),
                    _ => Some(Some(colour(word).filter(|_| word.len() == 7 && word.starts_with('#'))?)),
                };
                let wrong = || "colours takes FG BG C0 to C15, 18 in all, each #rrggbb or -".to_string();
                let given: Vec<_> = words.map(told).collect::<Option<_>>().ok_or_else(wrong)?;
                let [foreground, background, palette @ ..] = &given[..] else { return Err(wrong()) };
                let palette = palette.try_into().map_err(|_| wrong())?;
                self.term.tell_colours(Colours { foreground: *foreground, background: *background, palette });
            }
            _ => {
                return Err(
                    "not a command (kill [SIGNAL], resize COLS ROWS [CELLW CELLH], colours FG BG C0..C15, notify TEXT)"
                        .into(),
                );
            }
        }
        self.collect(READ_BUDGET);
        Ok(())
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
        let mut size = fs::metadata("history").map_or(0, |m| m.len());
        // History past 4 MiB that ends a line is put aside before more is written to it: so a
        // rotation that failed is tried again first, and nothing is written past it meanwhile.
        let last = |file: File| {
            let mut last = [0];
            file.read_exact_at(&mut last, size.saturating_sub(1)).map(|()| last == *b"\n")
        };
        if size > HISTORY_MAX && sys::open("history", false).and_then(last).unwrap_or(false) {
            fs::rename("history", "history.1").map_err(said)?;
            // (`history` is there again at once, even with nothing owed: the round ends with one.)
            append(&mut self.owed, 0).map_err(said)?;
            size = 0;
        }
        if self.owed.is_empty() {
            return Ok(());
        }
        let aside = size > HISTORY_MAX;
        if let Some(end) = self.owed.iter().rposition(|byte| *byte == b'\n').filter(|_| aside) {
            append(&mut self.owed, end + 1).map_err(said)?;
            fs::rename("history", "history.1").map_err(said)?;
        }
        let all = self.owed.len();
        append(&mut self.owed, all).map_err(said)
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
    /// it has ended: the `state` file, which until then is absent, or `hungup` once the pty is closed.
    fn publish(&mut self, ended: Option<&str>) -> io::Result<()> {
        // (Nothing is changed while `generation` says the files agree.)
        self.turn(true)?;
        self.write(ended)?;
        self.turn(false)
    }

    fn write(&mut self, ended: Option<&str>) -> io::Result<()> {
        // What history a round before could not write is tried first. While some is owed, the rest of what
        // the emulator made waits in it, and the round fails once every other write has been tried.
        let owed = self.history();
        let out = self.collect(if self.owed.is_empty() { 0 } else { usize::MAX });
        // Every file is written when it changes.
        let words = files::modes(&self.term);
        let (term, screen) = (&self.term, self.term.shown());
        // The title is one line: with none, or an empty one, no file.
        let title = Some(term.title()).filter(|title| !title.is_empty()).map(|title| format!("{title}\n"));
        // No `state` until there is an outcome: the hangup, then the program's end.
        let state = ended.or(self.pty.is_none().then_some("hungup")).map(|state| format!("{state}\n"));
        let pane = [
            ("title", title),
            ("marks", Some(files::marks(term))),
            ("marks.dropped", Some(format!("{}\n", term.marks_dropped()))),
            ("size", Some(format!("{} {}\n", screen.cols(), screen.rows()))),
            ("modes", Some(format!("{}\n", words))),
            ("state", state),
        ];
        // Each screen has a folder, the same four names in each: `main` always, `alt` while a program
        // has that screen. (`lines`: how many lines are before the first row, then the rows that go on.)
        let folder = |names: [&'static str; 5], alt: bool| {
            let files = files::render(term, alt)?;
            let texts = [String::new(), files.lines, files.screen, files.styled, files.cursor];
            Some(names.into_iter().zip(texts.map(Some)))
        };
        let (main, alt) = (folder(MAIN, false), folder(ALT, true));
        // `shown` is a link to the folder of the screen drawn: `alt` is filled before it is
        // turned there, and goes (with all that is in it) after it is turned back.
        let hist = [("history", Some(String::new()))];
        let turn = [("shown", Some(if alt.is_some() { "alt" } else { "main" }.to_string()))];
        let gone = alt.is_none().then_some(("alt", None));
        let files = pane.into_iter().chain(hist).chain(main.into_iter().flatten()).chain(alt.into_iter().flatten());
        let files = files.chain(turn).chain(gone).map(|(name, text)| (name, text.map(String::into_bytes)));
        let absent = |made: io::Result<()>, kind| made.or_else(|e| if e.kind() == kind { Ok(()) } else { Err(e) });
        let write = |name: &str, bytes: Option<&[u8]>| match (name, bytes) {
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
        // (One that cannot be written fails the round: it is written in a later one, the newest of each.)
        for (name, bytes) in files {
            if self.written.get(name) != Some(&bytes) {
                // (What was in a folder that goes is forgotten first: removing it may fail with its files gone.)
                self.written.retain(|file, _| bytes.is_some() || !file.starts_with(name));
                write(name, bytes.as_deref())?;
                self.written.insert(name, bytes);
            }
        }
        // What the program said once is this round's to write, as history is: what a round that
        // fails did not write of it is lost, and the log has the failure. A clipboard set again is
        // written again (what is on the terminal's clipboard may be another's by now).
        if let Some(bytes) = &out.clipboard {
            replace("clipboard", bytes)?;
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
                (true, true) => replace("cwd", format!("{path}\n").as_bytes())?,
                (true, false) => {}
                (false, _) => write("cwd", None)?,
            }
        }
        // What the program wanted noticed last: a number that grows with each round that writes
        // one (so that the same words twice are two), then the words; the number alone is the bell.
        if let Some(text) = &out.notice {
            self.noticed = self.noticed.wrapping_add(1);
            replace("notice", (format!("{} {text}", self.noticed).trim_end().to_string() + "\n").as_bytes())?;
        }
        owed.and_then(|()| self.history())?;
        // The last round, after the program's end, takes the FIFOs away: nothing reads them from here on.
        if ended.is_some() {
            write("in", None)?;
            write("ctl", None)?;
        }
        Ok(())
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

/// Appends the first `upto` bytes of `text` to `history`, and takes off `text` what was written.
fn append(text: &mut Vec<u8>, upto: usize) -> io::Result<()> {
    let mut written = 0;
    let done = OpenOptions::new().append(true).create(true).open("history").and_then(|mut file| {
        while let Some(rest) = text.get(written..upto).filter(|rest| !rest.is_empty()) {
            match file.write(rest) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => written += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    });
    text.drain(..written);
    done
}
