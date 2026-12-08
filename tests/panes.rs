//! The program itself, driven the way a person drives it: with files.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, clippy::disallowed_methods)]

use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

mod world;

/// How long a test has, all of it: two minutes (the whole of them takes a third of one), or the
/// seconds `TEST_LIMIT` says. The helpers below end their waits at the one moment a test's first
/// session set (`deadline`): a command that has not ended by then is killed and named, and a FIFO
/// nobody reads is an error at once. (A test that waits another way is not held to it by anything
/// here: its watcher stops it, and the tests with it.)
fn limit() -> Duration {
    let seconds = std::env::var("TEST_LIMIT").ok().and_then(|seconds| seconds.parse().ok());
    Duration::from_secs(seconds.unwrap_or(120))
}
/// A test that is not over this long after its deadline is held where no deadline is asked (a call that
/// waits by itself): its watcher ends every session of the tests and the tests with them.
fn grace() -> Duration {
    limit() / 6
}
/// How long the end of a session may take, and the end of all of them where a watcher stops the tests:
/// what it asks of other programs (`ps`, `kill`) may not return either.
fn budget() -> Duration {
    (limit() / 12).max(Duration::from_secs(1))
}

/// The test on a thread: how many sessions it has, when it must be over, and the word to its
/// watcher that it is.
type Scenario = Option<(usize, Instant, Arc<AtomicBool>)>;
thread_local! {
    static SCENARIO: RefCell<Scenario> = const { RefCell::new(None) };
}
/// A pane a session started itself: its holder's number and its program's, as `holder` and `pid` had them
/// when `fux start` had just said that it was up.
type Started = (u32, u32);
/// The sessions of the tests that run now, each with what it started: what a watcher ends.
static SESSIONS: Mutex<Vec<(PathBuf, Vec<Started>)>> = Mutex::new(Vec::new());
/// (Taken whatever became of a test that had it: a session that ends must not fail at its end, which
/// in a test that is failing would stop every test where it is, its panes left running.)
fn sessions() -> std::sync::MutexGuard<'static, Vec<(PathBuf, Vec<Started>)>> {
    locked(&SESSIONS)
}

/// When the test on this thread must be over (one with no session: `limit` from now).
fn deadline() -> Instant {
    SCENARIO
        .with(|scenario| scenario.borrow().as_ref().map(|scenario| scenario.1))
        .unwrap_or_else(|| Instant::now() + limit())
}

/// Ends a session. Each pane's holder leads a session of its own, and its program another: neither
/// goes with the test, nor at once with the directory (a holder looks every two seconds, and a program
/// may ignore the hangup). So of the panes the session `started` itself, the holder and the program
/// are killed, the program with its process group; then the directory goes. All of it is over by
/// the moment `by`: what was not done by then, or could not be, is what is given back.
///
/// Only those: no file of the session says whom to kill (a `status` there may be a test's own
/// making, and name anything). A pane that was started another way (by a key's script, by
/// a `fux start` that a test runs as a command of its own and not through `start` or
/// `started`) ends as panes did before: its holder finds the folder gone within two seconds and
/// hangs up its program. None of the tests starts a program that ignores the hangup that way.
fn end(session: &Path, started: &[Started], by: Instant) -> Vec<String> {
    let mut wrong = Vec::new();
    let numbers: Vec<u32> = started.iter().flat_map(|(holder, program)| [*holder, *program]).collect();
    match processes(&numbers, by) {
        Err(why) => wrong.push(format!("{}: what it started was not asked after: {why}", session.display())),
        Ok(processes) => {
            // A number noted is not for ever the process it was. The holder is still ours if it is
            // this fux holding, and the program if it is that holder's child: both go. With its
            // holder gone (killed, and nobody left to hang the program up), the program is still
            // ours if it leads the process group it was started to lead: it goes.
            let of = |pid: u32| processes.iter().find(|process| process.pid == pid);
            let holds = |holder: u32| {
                of(holder).is_some_and(|holder| holder.line.contains(concat!(env!("CARGO_BIN_EXE_fux"), " hold ")))
            };
            let targets: Vec<String> = started
                .iter()
                .flat_map(|&(holder, program)| match (holds(holder), of(program)) {
                    (true, Some(process)) if process.parent == holder => {
                        vec![format!("-{program}"), holder.to_string()]
                    }
                    (false, Some(process)) if process.group == program => vec![format!("-{program}")],
                    _ => Vec::new(),
                })
                .collect();
            // (`kill` says no when one of them has gone meanwhile, which is nothing: what is said
            // here is a `kill` that could not be run, or did not end.)
            let mut kill = Command::new("kill");
            if let (false, Err(why)) =
                (targets.is_empty(), output_by(kill.args(["-KILL", "--"]).args(&targets), by, false))
            {
                wrong.push(format!("{}: {targets:?} were not killed: {why}", session.display()));
            }
        }
    }
    // (A holder may write a file while its folder is being removed: then once more, so that
    // no pane of a test outlives it.)
    while fs::remove_dir_all(session).is_err() && session.exists() {
        if Instant::now() >= by {
            wrong.push(format!("{}: not removed", session.display()));
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    wrong
}

/// A process as `ps` tells of it: its number, its parent's, its process group's, and the whole line
/// (which ends in its command line).
struct Process {
    pid: u32,
    parent: u32,
    group: u32,
    line: String,
}

/// What `ps` says of the processes of these numbers that there are, with their command lines in full
/// (whatever width the tests' own terminal is said to have: `ps` cuts its lines to that, and a line
/// cut short is another command's).
fn processes(pids: &[u32], by: Instant) -> Result<Vec<Process>, String> {
    if pids.is_empty() {
        return Ok(Vec::new());
    }
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let mut ps = Command::new("ps");
    ps.args(["-ww", "-o", "pid=,ppid=,pgid=,args=", "-p", &pids]).env_remove("COLUMNS").stdin(Stdio::null());
    let out = output_by(&mut ps, by, false)?;
    // (It ends with 1, and says nothing, when none of them is there any more: that is an answer.)
    if !matches!((out.status.code(), out.stderr.is_empty()), (Some(0), _) | (Some(1), true)) {
        return Err(format!("ps ended with {:?}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let process = |line: &str| {
        let mut numbers = line.split_whitespace().map_while(|word| word.parse().ok());
        Some(Process { pid: numbers.next()?, parent: numbers.next()?, group: numbers.next()?, line: line.to_string() })
    };
    said.lines().map(|line| process(line).ok_or(format!("ps said `{line}`"))).collect()
}

/// A session directory of the test's own: the default one (`fux`) of a runtime directory that is the
/// test's, beside a home and a config directory that are. Dropped, it is ended: its panes with it.
struct Session(PathBuf);
impl Drop for Session {
    fn drop(&mut self) {
        // (Looked at before the end takes the folder away; a test that is failing says that, not this.)
        let config = self.root().join("config/fux");
        let strangers =
            if std::thread::panicking() { Vec::new() } else { world::closed_world(&self.0, Some(&config), false) };
        let mut wrong = self.end();
        wrong.extend(strangers);
        sessions().retain(|session| session.0 != self.root());
        // (The test's last session: its watcher is told that it is over.)
        SCENARIO.with(|scenario| {
            let mut scenario = scenario.borrow_mut();
            if let Some((sessions, _, over)) = scenario.as_mut() {
                *sessions -= 1;
                if *sessions == 0 {
                    over.store(true, Ordering::Relaxed);
                    *scenario = None;
                }
            }
        });
        // What a session's end could not do fails its test (one that is failing already says it and
        // no more: a second failure there would stop every test where it is).
        match (wrong.is_empty(), std::thread::panicking()) {
            (true, _) => {}
            (false, true) => eprintln!("{}", wrong.join("\n")),
            (false, false) => panic!("{}", wrong.join("\n")),
        }
    }
}

impl Session {
    fn new(name: &str) -> Session {
        // Short, as a deep path would not fit a Unix path limit on macOS. (And the folder's own path:
        // `fux start` prints that of a pane named by a path, whatever links lead to it.)
        let tmp = std::env::temp_dir();
        let dir = tmp.canonicalize().unwrap_or(tmp).join(format!("fux-{name}-{}", std::process::id()));
        // (A name is one test's: two that run at once in one directory end each other's panes.)
        let mine = {
            let mut sessions = sessions();
            let mine = sessions.iter().all(|session| session.0 != dir);
            sessions.push((dir.clone(), Vec::new()));
            mine
        };
        assert!(mine, "two tests at once have a session called {name}");
        let _ = fs::remove_dir_all(&dir);
        // A test's first session sets its deadline, and starts the watcher of it.
        SCENARIO.with(|scenario| match &mut *scenario.borrow_mut() {
            Some((sessions, ..)) => *sessions += 1,
            scenario @ None => {
                let (end, over) = (Instant::now() + limit(), Arc::new(AtomicBool::new(false)));
                *scenario = Some((1, end, over.clone()));
                watch(name.to_string(), end + grace(), over);
            }
        });
        fs::create_dir_all(dir.join("home")).unwrap();
        Session(dir.join("fux"))
    }
    /// The folder that is the test's: the session is in it, and all else that fux looks for by itself.
    fn root(&self) -> &Path {
        self.0.parent().unwrap()
    }
    /// A command that is told this session's surroundings and no others: where the default session
    /// is (`XDG_RUNTIME_DIR`), where the keys are (`XDG_CONFIG_HOME`), and a home.
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env("XDG_RUNTIME_DIR", self.root()).env("XDG_CONFIG_HOME", self.root().join("config"));
        command.env("HOME", self.root().join("home"));
        command
    }
    /// This `fux`, with itself first in `PATH`, as a person has it: what a pane runs finds it (`fux lib`).
    fn fux(&self) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_fux"));
        let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
        command.env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()));
        command.env_remove("COLUMNS").env_remove("LINES");
        command
    }
    /// A key's script (its path in the keys' directory), to be run as a viewer runs it: in a folder of
    /// its own in the folder of a viewer of this session that is not there (`.view.tests0`), which tells it
    /// of the workspace, of the pane that has the keys if one is given, of the session, the keys and
    /// the viewer's FIFO; with this `fux` first in `PATH`, and no size of a terminal.
    /// The folder goes when the script has ended, as a viewer removes it: what the script started
    /// or left running has it no more.
    fn key(&self, keys: &Path, script: &str, workspace: &str, pane: Option<&Path>) -> Command {
        let own = self.0.join(".view.tests0");
        let folder = (1..).map(|n| own.join(n.to_string())).find(|folder| !folder.exists()).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(own.join("cwd"), format!("{}\n", self.root().join("home").display())).unwrap();
        let links = [("workspace", self.0.join(workspace)), ("session", self.0.clone()), ("keys", keys.to_path_buf())];
        let links = links.into_iter().chain([("ctl", own.join("ctl"))]).chain(pane.map(|pane| ("pane", pane.into())));
        for (name, to) in links {
            std::os::unix::fs::symlink(to, folder.join(name)).unwrap();
        }
        let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
        let mut command = self.command("sh");
        // (The folder is named to the shell that removes it: nothing is removed on a variable's word.)
        let runs = "folder=$0 script=$1; shift; \"$script\" \"$@\"; code=$?; rm -rf \"$folder\"; exit $code";
        command.args(["-c", runs]).arg(&folder).arg(keys.join(script));
        command.current_dir(&folder).env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()));
        command.env_remove("COLUMNS").env_remove("LINES");
        command
    }
    /// Ends the session now, as it is ended when it is let go: what could not be done is given back.
    fn end(&self) -> Vec<String> {
        let started = sessions()
            .iter_mut()
            .find(|session| session.0 == self.root())
            .map(|session| std::mem::take(&mut session.1));
        end(self.root(), &started.unwrap_or_default(), Instant::now() + budget())
    }
    /// Starts a pane by its name (`PANE`, in `main`, or `WORKSPACE/PANE`). Its program is told the
    /// pane's folder in a variable of the tests' own, `PANE`: what a starter has set is the program's.
    fn start(&self, name: &str, program: &[impl AsRef<std::ffi::OsStr>]) -> PathBuf {
        let pane = self.0.join(if name.contains('/') { name.to_string() } else { format!("main/{name}") });
        self.started(self.fux().env("PANE", pane).arg("start").arg(name).arg("--").args(program))
    }
    /// Runs a `fux start` (this one, with what a test has added to it) and notes whose the pane is:
    /// its holder and its program, as its `status` names them now that `fux start` has said the
    /// pane is up (one that has ended by now names two that are gone).
    fn started(&self, start: &mut Command) -> PathBuf {
        let out = start.run();
        assert!(out.status.success(), "start failed: {}", String::from_utf8_lossy(&out.stderr));
        let pane = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let number = |name: &str| fact(&pane, name).parse::<u32>().ok();
        if let (Some(holder @ 2..), Some(program @ 2..)) = (number("holder"), number("pid")) {
            sessions()
                .iter_mut()
                .filter(|session| session.0 == self.root())
                .for_each(|session| session.1.push((holder, program)));
        }
        pane
    }
}

/// Watches a test from a thread of its own: one that is not `over` at `last` waits where nothing
/// asks its deadline. It is named, the tests are shut, and they stop.
fn watch(test: String, last: Instant, over: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !over.load(Ordering::Relaxed) {
            if Instant::now() >= last {
                eprintln!(
                    "the test of the session `{test}` was not over {:?} after its deadline: the tests stop",
                    grace()
                );
                shut().iter().for_each(|wrong| eprintln!("{wrong}"));
                std::process::exit(124);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

/// Whether the tests are being shut: no command is started from then on.
static SHUT: AtomicBool = AtomicBool::new(false);

/// Shuts the tests: no command is started any more, what was started and is still waited for is
/// stopped, and every session is ended. What could not be done is given back. All of it is another
/// thread's work, and this one waits for it only so long: a command that does not die when it is
/// killed, a list another thread has in hand, a `ps` that does not return, hold nothing up here.
fn shut() -> Vec<String> {
    SHUT.store(true, Ordering::SeqCst);
    let (by, (done, ended)) = (Instant::now() + budget(), mpsc::channel());
    std::thread::spawn(move || {
        // First what the tests have started (those who wait for it find it ended), then the sessions.
        locked(&RUNNING).iter().for_each(|child| stop(child));
        let sessions = sessions().clone();
        done.send(sessions.iter().flat_map(|(session, started)| end(session, started, by)).collect::<Vec<_>>())
    });
    let late = |_| vec![format!("the tests were not shut in {:?}", budget())];
    ended.recv_timeout(budget() + Duration::from_secs(1)).unwrap_or_else(late)
}

/// What the tests have started and not yet seen end. A watcher that stops the tests stops these
/// first: a command that waits (a `fux start` whose holder never comes) is no pane's yet, and no
/// session's end finds it.
static RUNNING: Mutex<Vec<Arc<Mutex<Child>>>> = Mutex::new(Vec::new());
/// (Taken whatever became of a test that had it, as `sessions` is.)
fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A command a test started, which is known to the tests from that moment. It is waited for until
/// a moment and killed there; and one that is let go while it runs is killed too.
struct Run {
    child: Arc<Mutex<Child>>,
    what: String,
}

impl Run {
    /// How it ended, if it has.
    fn over(&self) -> Option<ExitStatus> {
        locked(&self.child).try_wait().unwrap_or_else(|e| panic!("{}: {e}", self.what))
    }
    /// Waits for its end until the moment `by`, where it is killed, and named.
    fn end_by(&self, by: Instant) -> Result<ExitStatus, String> {
        loop {
            if let Some(status) = self.over() {
                return Ok(status);
            }
            if Instant::now() >= by {
                stop(&self.child);
                return Err(format!("not ended by its deadline, and killed: {}", self.what));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    /// Waits for its end until the test's deadline: one that has not ended by then fails the test.
    fn end(&self) -> ExitStatus {
        self.end_by(deadline()).unwrap_or_else(|why| panic!("{why}"))
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        stop(&self.child);
        locked(&RUNNING).retain(|child| !Arc::ptr_eq(child, &self.child));
    }
}

/// Kills a command and waits for it (one that has ended is only waited for, which is nothing).
fn stop(child: &Mutex<Child>) {
    let mut child = locked(child);
    let _ = child.kill();
    let _ = child.wait();
}

/// What a test runs ends by the test's deadline, or is killed there and named.
trait Bounded {
    /// Starts the command, to be waited for as the test says (`Run`).
    fn begin(&mut self) -> Run;
    /// As `output`: what the command printed, and how it ended. It is given nothing to read, unless
    /// `from` is a file for it.
    fn run_from(&mut self, from: Option<fs::File>) -> Output;
    fn run(&mut self) -> Output {
        self.run_from(None)
    }
    /// As `status`: how the command ended; what it prints is the test's own output.
    fn ended(&mut self) -> ExitStatus;
}

impl Bounded for Command {
    fn begin(&mut self) -> Run {
        launch(self, true).unwrap_or_else(|why| panic!("{why}"))
    }
    fn run_from(&mut self, from: Option<fs::File>) -> Output {
        let command = self.stdin(from.map_or(Stdio::null(), Stdio::from));
        output_by(command, deadline(), true).unwrap_or_else(|why| panic!("{why}"))
    }
    fn ended(&mut self) -> ExitStatus {
        self.stdin(Stdio::null()).begin().end()
    }
}

/// Starts a command, and puts it on the list as it is started: none is started and not on it.
/// One a test asks for (`asked`) is not started once the tests are being shut; that is looked at
/// with the list in hand, so whoever then stops what is on the list finds every command that was
/// let through. (What the end of a session asks of `ps` and `kill` is started then too.)
fn launch(command: &mut Command, asked: bool) -> Result<Run, String> {
    // No command of a test finds the session, the keys or the home of whoever runs the tests: one
    // that was not told a test's own (`Session::command`) is told of places where nothing can be made.
    for name in ["XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "HOME"] {
        if !command.get_envs().any(|(set, _)| set == name) {
            command.env(name, "/dev/null");
        }
    }
    let what = format!("{command:?}");
    let mut running = locked(&RUNNING);
    if asked && SHUT.load(Ordering::SeqCst) {
        return Err(format!("not started, as the tests are stopping: {what}"));
    }
    let child = Arc::new(Mutex::new(command.spawn().map_err(|e| format!("{what}: {e}"))?));
    running.push(child.clone());
    Ok(Run { child, what })
}

/// Runs a command to its end, or to the moment `by`, where it is killed: what it printed and how
/// it ended, or why neither is known.
fn output_by(command: &mut Command, by: Instant, asked: bool) -> Result<Output, String> {
    let run = launch(command.stdout(Stdio::piped()).stderr(Stdio::piped()), asked)?;
    // What it prints is read meanwhile, by threads: one that prints more than a pipe holds ends too.
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        let (read, bytes) = mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = pipe.map(|mut pipe| pipe.read_to_end(&mut all));
            let _ = read.send(all);
        });
        bytes
    };
    let stdout = reader(locked(&run.child).stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = reader(locked(&run.child).stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let status = run.end_by(by)?;
    // (Something the command started may still hold its pipes: that too is waited for no longer.)
    // (A moment for it also where the command ended as `by` came: what it printed is there to read.)
    let all = |bytes: mpsc::Receiver<Vec<u8>>| {
        let left = by.saturating_duration_since(Instant::now()).max(Duration::from_millis(200));
        bytes.recv_timeout(left).map_err(|_| format!("{}: what it started still holds its output", run.what))
    };
    Ok(Output { status, stdout: all(stdout)?, stderr: all(stderr)? })
}

/// Writes to a FIFO (a pane's `in` or `ctl`, a viewer's own) as a client that never waits does:
/// one that nobody reads fails the test at once, and one that stays full fails it at its deadline.
fn send(fifo: &Path, bytes: impl AsRef<[u8]>) {
    let (mut bytes, end) = (bytes.as_ref(), deadline());
    let mut file = fuxix::open(fifo, true).unwrap_or_else(|e| panic!("{}: {e}", fifo.display()));
    while !bytes.is_empty() {
        match file.write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("{}: {e}", fifo.display()),
        }
    }
}

/// A file's text, read without waiting: a FIFO of that name has none.
fn read(path: &Path) -> String {
    let mut text = String::new();
    let _ = fuxix::open(path, false).and_then(|mut file| file.read_to_string(&mut text));
    text
}

/// Styled text without its colours (SGR codes).
fn bare(styled: &str) -> String {
    let parts = styled.split("\x1b[").enumerate();
    parts.map(|(i, part)| if i == 0 { part } else { part.split_once('m').map_or("", |(_, text)| text) }).collect()
}

#[test]
fn what_a_test_runs_and_writes_to_ends_at_the_tests_one_deadline() {
    // The session of a test ended: a program that ignores the hangup, in a session of its own, is
    // gone with it, and so is its holder (removing the directory ends neither at once).
    let session = Session::new("bounded");
    let pane = session.start("deaf", &["sh", "-c", "trap '' HUP; echo r''eady; while :; do sleep 1; done"]);
    until("the program ignores the hangup", || read(&pane.join("shown/screen")).contains("ready"));
    let numbers = [fact(&pane, "holder"), fact(&pane, "pid")];
    assert!(numbers.iter().all(|pid| alive(pid)), "{numbers:?}");
    assert_eq!(session.end(), [""; 0]);
    until("the holder and the program are gone", || !numbers.iter().any(|pid| alive(pid)));
    assert!(!session.0.exists());

    // From here the test has three seconds. A command that would run for ten minutes is
    // killed at that moment, and the failure names it.
    let hurried = Instant::now() + Duration::from_secs(3);
    SCENARIO.with(|scenario| scenario.borrow_mut().as_mut().unwrap().1 = hurried);
    let said = |failed: std::thread::Result<()>| *failed.unwrap_err().downcast::<String>().unwrap();
    let sleeps = said(std::panic::catch_unwind(|| drop(Command::new("sleep").arg("600").run())));
    assert!(sleeps.contains("\"sleep\" \"600\"") && Instant::now() >= hurried, "{sleeps}");
    // It is one deadline, not one for each wait: whatever waits after it is over at once (all of it
    // in less than the three seconds one more wait would have).
    let after = Instant::now();
    let waits = said(std::panic::catch_unwind(|| until("something that never is", || false)));
    let sleeps = said(std::panic::catch_unwind(|| _ = Command::new("sleep").arg("600").ended()));
    assert!(waits.contains("something that never is") && sleeps.contains("\"sleep\" \"600\""), "{waits} {sleeps}");
    assert!(after.elapsed() < Duration::from_secs(3), "{:?}", after.elapsed());
    // A FIFO nobody reads holds no test: writing to it fails, and reading it finds nothing.
    fs::create_dir_all(&session.0).unwrap();
    let fifo = session.0.join(".fifo");
    // (This test's deadline is over: the command has a moment of its own.)
    let made = Command::new("mkfifo").arg(&fifo).begin().end_by(Instant::now() + Duration::from_secs(10));
    assert!(made.is_ok_and(|made| made.success()));
    let refused = said(std::panic::catch_unwind(|| send(&fifo, "typed")));
    assert!(refused.contains("fifo") && read(&fifo).is_empty(), "{refused}");
    assert!(after.elapsed() < Duration::from_secs(3), "{:?}", after.elapsed());
}

#[test]
fn a_session_ends_a_program_whose_holder_has_died() {
    // A holder killed outright leaves its program with nobody to hang it up, and nothing holding
    // the pane's lock. The program is still the pane's: it is the one `status` names, it leads its
    // own process group, and it was born when that `status` was written. The session's end ends it.
    let session = Session::new("orphan");
    let deaf = ["sh", "-c", "trap '' HUP; echo r''eady; exec sh -c 'trap \"\" HUP; while :; do sleep 1; done'"];
    let pane = session.start("deaf", &deaf);
    until("the program ignores the hangup", || read(&pane.join("shown/screen")).contains("ready"));
    let numbers = [fact(&pane, "holder"), fact(&pane, "pid")];
    assert!(Command::new("kill").args(["-KILL", &numbers[0]]).ended().success(), "{numbers:?}");
    until("the holder is gone", || !alive(&numbers[0]));
    assert!(alive(&numbers[1]), "the program went with its holder: the test means one that does not");
    assert_eq!(session.end(), [""; 0]);
    until("the program is gone", || !alive(&numbers[1]));
}

#[test]
fn a_session_ends_no_process_that_a_file_in_it_names() {
    // A folder made by hand in a session, with a `status` that names a process which is no pane's
    // (a `sleep` of the test's own, leading a process group of its own, born as the file is
    // written). The session's end is not told by a file whom to end: the process lives on.
    use std::os::unix::process::CommandExt;
    let session = Session::new("named");
    let sleeps = Command::new("sleep").arg("600").process_group(0).begin();
    let pid = locked(&sleeps.child).id();
    fs::create_dir_all(session.0.join("main/made")).unwrap();
    fs::write(session.0.join("main/made/holder"), format!("{pid}\n")).unwrap();
    fs::write(session.0.join("main/made/pid"), format!("{pid}\n")).unwrap();
    assert_eq!(session.end(), [""; 0]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sleeps.over(), None, "the session's end killed a process a file named");
}

/// The tests themselves, run anew for the tests named, with what `set` says of their surroundings.
fn tests(names: &[&str], set: &[(&str, &str)]) -> Output {
    let mut tests = Command::new(std::env::current_exe().unwrap());
    tests.arg("--exact").args(names).args(["--nocapture", "--test-threads", "4"]);
    tests.envs(set.iter().copied()).run()
}

#[test]
fn a_session_ends_its_panes_in_a_terminal_of_twenty_columns_too() {
    // What is asked of `ps` is asked in full, whatever the terminal the tests run in is said to be:
    // told of twenty columns, `ps` cut the holder's command line short, the holder was taken for
    // another's, and the program that ignores the hangup was left running.
    let out = tests(
        &["what_a_test_runs_and_writes_to_ends_at_the_tests_one_deadline"],
        &[("COLUMNS", "20"), ("TEST_LIMIT", "20")],
    );
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// Where the tests that were run anew said their sessions are (`a_test_that_opens_a_fifo_nobody_writes`).
fn said_sessions(out: &Output) -> Vec<PathBuf> {
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    said.lines().filter_map(|line| line.strip_prefix("its session: ")).map(PathBuf::from).collect()
}

#[test]
fn a_test_held_where_nothing_asks_its_deadline_is_named_and_the_tests_stop() {
    // The tests themselves, run for the one test below with two seconds to its name: it waits for
    // good, so its watcher ends its session (the pane's program with it) and the run.
    let began = Instant::now();
    let out = tests(&["a_test_that_opens_a_fifo_nobody_writes"], &[("TEST_LIMIT", "2"), ("TEST_HELD", "1")]);
    let (said, sessions) = (String::from_utf8_lossy(&out.stderr).into_owned(), said_sessions(&out));
    assert_eq!(out.status.code(), Some(124), "{said}");
    assert!(said.contains("the test of the session `held` was not over"), "{said}");
    assert!(began.elapsed() < Duration::from_secs(30) && sessions.len() == 1 && !sessions[0].exists(), "{said}");
}

#[test]
fn the_tests_stop_also_when_what_ends_their_sessions_does_not_return() {
    // The same, where `ps` waits for good (it is a script that reads a FIFO nobody writes): ending
    // the sessions has a time of its own, the tests stop when it is over, and what was not done is said.
    let shim = Session::new("shim");
    fs::create_dir_all(&shim.0).unwrap();
    fs::write(shim.root().join("ps"), "#!/bin/sh\nexec cat \"$0.fifo\"\n").unwrap();
    assert!(Command::new("chmod").arg("+x").arg(shim.root().join("ps")).ended().success());
    assert!(Command::new("mkfifo").arg(shim.root().join("ps.fifo")).ended().success());
    let path = format!("{}:{}", shim.root().display(), std::env::var("PATH").unwrap());
    let began = Instant::now();
    let set = [("TEST_LIMIT", "2"), ("TEST_HELD", "1"), ("PATH", path.as_str())];
    let out = tests(&["a_test_that_opens_a_fifo_nobody_writes"], &set);
    let (said, sessions) = (String::from_utf8_lossy(&out.stderr).into_owned(), said_sessions(&out));
    assert_eq!(out.status.code(), Some(124), "{said}");
    assert!(began.elapsed() < Duration::from_secs(30) && said.contains("was not asked after"), "{said}");
    // (Its pane was not ended, as nobody could say whose its numbers are: it goes with its folder,
    // which a holder looks for every two seconds, and its program is one a hangup ends.)
    assert!(sessions.len() == 1 && !sessions[0].exists(), "{said}");
    let holder = said.lines().find_map(|line| line.strip_prefix("its holder: ")).unwrap().to_string();
    until("its holder has left", || !alive(&holder));
}

#[test]
fn a_command_begun_as_the_tests_stop_is_not_started() {
    // The tests run anew for the one test below, which shuts them itself, as a watcher does before
    // it stops them: what it had started is ended, and what it starts after that is refused.
    let out = tests(&["a_test_that_shuts_the_tests_itself"], &[("TEST_HELD", "1")]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_test_that_shuts_the_tests_itself() {
    // (Where the test above tells it to: that one runs it, alone.)
    if std::env::var_os("TEST_HELD").is_none() {
        return;
    }
    let (before, sessions) =
        (Command::new("sleep").arg("600").begin(), [Session::new("shutone"), Session::new("shuttwo")]);
    assert_eq!(shut(), [""; 0]);
    assert!(before.over().is_some(), "what the tests had started was not stopped");
    assert!(sessions.iter().all(|session| !session.root().exists()), "a session was not ended");
    let said = |failed: std::thread::Result<()>| *failed.unwrap_err().downcast::<String>().unwrap();
    let after = said(std::panic::catch_unwind(|| drop(Command::new("sleep").arg("600").begin())));
    assert!(after.contains("\"sleep\" \"600\"") && after.contains("as the tests are stopping"), "{after}");
}

#[test]
fn a_test_that_opens_a_fifo_nobody_writes() {
    // (It waits for good, where a test above tells it to: that one runs it.)
    if std::env::var_os("TEST_HELD").is_none() {
        return;
    }
    let session = Session::new("held");
    eprintln!("its session: {}", session.0.display());
    let pane = session.start("p", &["sleep", "600"]);
    eprintln!("its holder: {}", fact(&pane, "holder"));
    assert!(Command::new("mkfifo").arg(pane.join("fifo")).ended().success());
    // (To open a FIFO to read is to wait for its writer: nothing here has a deadline.)
    drop(fs::File::open(pane.join("fifo")));
}

#[test]
fn history_is_put_aside_where_a_line_ends_however_the_lines_come() {
    // Lines of 252 bytes, three rows each, in bursts: more than twice what `history` holds, so
    // it is put aside twice. No line is cut by that: `history.1` ends with a whole line, and
    // `history` goes on with the next one. (Each line's number has a colour. Half way, past the first
    // time, the program waits until the test has seen that one.)
    let session = Session::new("turns");
    let prints = "awk 'BEGIN { pad = sprintf(\"%245s\", \"\"); gsub(/ /, \"x\", pad); \
        for (i = 0; i < 36000; i++) { if (i == 18000) { fflush(); while (system(\"[ -e \\\"$PANE/.go\\\" ]\")) system(\"sleep 0.05\") } printf \"\\033[3%dm%06d\\033[m%s\\n\", i % 8, i, pad; if (i % 700 == 699) { fflush(); system(\"sleep 0.01\") } } }'";
    let mut start = session.fux();
    start.env("COLUMNS", "120").env("LINES", "36").env("PANE", session.0.join("main/lines"));
    start.args(["start", "lines", "--", "sh", "-c", prints]);
    let pane = session.started(&mut start);
    let mut turns = Vec::new();
    until("the program has ended", || {
        // (Each `history.1` is looked at as it appears, after the program's end: its last line is whole,
        // and the last is seen. Told apart by the number its first line begins with: two may be of one size.)
        let over = fact(&pane, "state") == "exited 0";
        let aside = fs::read(pane.join("history.1")).unwrap_or_default();
        let first = aside.get(..6).map(<[u8]>::to_vec);
        if aside.len() > 252 && turns.last().map(|(_, _, first)| first) != Some(&first) {
            turns.push((aside.len(), aside.ends_with(b"\n") && aside.len().is_multiple_of(252), first));
            fs::write(pane.join(".go"), "").unwrap();
        }
        over
    });
    assert!(turns.len() >= 2 && turns.iter().all(|(size, whole, _)| *whole && *size < 5 << 20), "{turns:?}");
    let (aside, history) = (read(&pane.join("history.1")), read(&pane.join("history")));
    let number = |line: Option<&str>| line.and_then(|line| line.get(..6)?.parse::<usize>().ok());
    let (last, next) = (number(aside.lines().last()), number(history.lines().next()));
    assert!(last.is_some() && next == last.map(|n| n + 1), "{last:?} {next:?}");
    assert!(history.lines().take(100).all(|line| line.len() == 251));
}

#[test]
fn history_put_aside_by_a_round_with_no_new_line_is_there_again_empty() {
    // 65,537 lines of 64 bytes scroll off a screen of 36 rows: one line more than 4 MiB, so the
    // last line's append is what takes `history` past it, and it is put aside by a round after it
    // (at the latest the one of an `x` on the screen), which scrolls nothing off: `history` is
    // there all the same, empty.
    let session = Session::new("asideempty");
    let line = "a".repeat(63);
    let prints = format!(
        "yes {line} | head -n {}; until [ -e \"$PANE/.go\" ]; do sleep 0.02; done; printf x; exec cat",
        65_537 + 35
    );
    let mut start = session.fux();
    start.env("COLUMNS", "80").env("LINES", "36").env("PANE", session.0.join("main/p"));
    let pane = session.started(start.args(["start", "p", "--", "sh", "-c", &prints]));
    let size = |name: &str| fs::metadata(pane.join(name)).map(|file| file.len()).ok();
    let even = || fact(&pane, "generation").parse::<u64>().is_ok_and(|n| n % 2 == 0);
    // (Put aside by then, or not yet.)
    let full = Some((4 << 20) + 64);
    until("the lines have scrolled off", || (size("history.1") == full || size("history") == full) && even());
    fs::write(pane.join(".go"), "").unwrap();
    until("the x is shown", || read(&pane.join("main/screen")).contains("\nx") && even());
    assert_eq!((size("history.1"), size("history")), (full, Some(0)));
}

#[test]
fn a_pane_that_is_moved_is_held_where_it_went_and_its_name_is_anothers_to_start() {
    // A holder keeps the folder it was started in, whatever that is called by now (it works in it,
    // and never by its name). Moved, the pane lives on under its new name, and the old name is free
    // for another: each holder has its own folder, never two in one.
    // (What this does not cover: a folder moved between a start's taking its lock and the holder's
    // first screen. A pane is one run, so nothing can be put into a pane's folder before its holder
    // to make that holder wait there, as this test did while a start took a folder that was there.)
    let session = Session::new("twostarts");
    let (pane, old) = (session.0.join("main/p"), session.0.join("main/old"));
    assert_eq!(session.start("p", &["sh", "-c", "read x; echo mo''ved; exec sleep 600"]), pane);
    let held = read(&pane.join("pid"));
    fs::rename(&pane, &old).unwrap();
    assert_eq!(session.start("p", &["sleep", "600"]), pane);
    let second = read(&pane.join("pid"));
    send(&old.join("in"), "\n");
    until("the first holder writes where its folder went", || read(&old.join("shown/screen")).contains("moved"));
    assert_eq!((read(&old.join("pid")), read(&pane.join("pid"))), (held.clone(), second.clone()));
    assert!(held != second && !read(&pane.join("shown/screen")).contains("moved"));
}

#[test]
fn each_screen_has_a_folder_of_its_own_and_shown_leads_to_the_one_that_is_drawn() {
    let session = Session::new("covered");
    let shows = "printf '\\033[32mgreen\\033[m and a line of forty characters or so\\n\\033[?1049hfull'; read x; \
        printf '\\033[?1049l'; read x";
    let pane = session.start("p", &["sh", "-c", shows]);
    let file = |name: &str| read(&pane.join(name));
    let shown = || fs::read_link(pane.join("shown")).unwrap_or_default();
    // `alt` is filled before `shown` is turned to it: whoever finds the link there finds the screen.
    until("the program has the alternate screen", || shown() == Path::new("alt"));
    assert!(file("alt/screen").contains("\nfull\n") && file("shown/screen") == file("alt/screen"));
    // The main screen has the names it always has, and is told as before it was covered. The
    // alternate screen is in no text: its lines are counted from its own first row.
    let (main, styled) = (file("main/screen"), file("main/screen.styled"));
    assert!(main.starts_with("green and a line of forty characters or so\n") && main.lines().count() == 24, "{main:?}");
    assert!(styled.starts_with("\x1b[0;32mgreen\x1b[") && bare(&styled) == main, "{styled:?}");
    assert!(!file("alt/screen").contains("green") && file("alt/lines") == "0\n\n");
    let folder = |name: &str| {
        let mut names: Vec<_> = fs::read_dir(pane.join(name)).unwrap().flatten().map(|file| file.file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(folder("alt"), folder("main"), "the same names in each screen's folder");
    // The pane's text, as the keys make it, is the program's screen while the program is open, and no
    // more; for a key that goes by the marks it is the shell's, whose lines they number.
    let text = session.0.join(".text");
    let made = |words: &[&str]| {
        let mut script = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/text"));
        assert!(script.arg(&pane).arg(&text).args(words).ended().success());
        read(&text)
    };
    assert_eq!(made(&[]).trim_end_matches('\n'), file("alt/screen").trim_end_matches('\n'));
    let marked = made(&[&session.0.join(".marks").to_string_lossy()]);
    assert!(
        marked.starts_with("green and a line of forty characters or so\n") && !marked.contains("full"),
        "{marked:?}"
    );
    assert_eq!(folder("main"), ["cursor", "lines", "pictures", "screen", "screen.styled"]);
    assert!(!pane.join("screen").exists() && !pane.join("lines").exists() && !pane.join("screen.main").exists());
    // What the program draws meanwhile is not the main screen's: its files are not written again.
    let stamp = |name: &str| stamp_of(&pane, name);
    let written = (stamp("main/screen"), stamp("main/screen.styled"));
    send(&pane.join("in"), "more");
    until("the program's screen has changed", || file("alt/screen").contains("\nfullmore\n"));
    assert_eq!((stamp("main/screen"), stamp("main/screen.styled")), written);
    // A resize wraps the main screen anew under the program, and its files say so.
    send(&pane.join("ctl"), "resize 20 24\n");
    until("the covered screen is wrapped anew", || {
        file("main/screen").starts_with("green and a line of \nforty characters or \nso\n")
            && bare(&file("main/screen.styled")).starts_with("green and a line of \nforty")
    });
    until("its rows that go on are told", || file("main/lines") == "0\n1 2\n" && file("alt/lines") == "0\n\n");
    // The program leaves: `shown` is turned back, `alt` goes, and the main screen is what its files said.
    let covered = file("main/screen");
    send(&pane.join("in"), "\n");
    until("the main screen is shown again", || shown() == Path::new("main") && !pane.join("alt").exists());
    assert!(file("shown/screen") == covered && file("main/lines") == "0\n1 2\n");
}

/// Waits for something to become true, until the test's deadline.
/// How a test has its editor run: `.editor` in a keys' directory of its own, a line of sh that is
/// given the file as `$1` and the line as `$2`.
fn editor(keys: &Path, line: &str) {
    fs::write(keys.join(".editor"), format!("#!/bin/sh\n{line}\n")).unwrap();
    assert!(Command::new("chmod").arg("+x").arg(keys.join(".editor")).ended().success());
}

fn until(what: &str, ready: impl FnMut() -> bool) {
    until_or(what, String::new, ready);
}

/// The same, and when it does not become true, says what `more` has to say of it.
fn until_or(what: &str, more: impl Fn() -> String, mut ready: impl FnMut() -> bool) {
    let end = deadline();
    while !ready() {
        assert!(Instant::now() < end, "at the test's deadline, still waiting until {what}{}", more());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a process of this number is there (a zombie too).
fn alive(pid: &str) -> bool {
    pid.parse().is_ok_and(|pid| fuxix::signal_to(pid, 0).is_ok())
}

/// Which file a pane has of a name, and when it was written.
fn stamp_of(pane: &Path, name: &str) -> Option<(u64, i64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(pane.join(name)).map(|file| (file.ino(), file.mtime_nsec())).ok()
}

/// One of a pane's facts: the text of its file, without the line end.
fn fact(pane: &Path, name: &str) -> String {
    read(&pane.join(name)).trim_end().to_string()
}

/// Whether a pane's program runs as its files say: born, and no `state` yet.
fn runs(pane: &Path) -> bool {
    fux::run_of(pane).is_some() && !pane.join("state").exists()
}

/// A pane's program's command line, as `ps` tells it.
fn command_of(pane: &Path) -> String {
    let out = Command::new("ps").args(["-ww", "-o", "args=", "-p", &fact(pane, "pid")]).env_remove("COLUMNS").run();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// What `look` reads of a pane, if it was all of one round of writing: `generation` the same even
/// number before and after.
fn of_one_round<T>(pane: &Path, look: impl FnOnce() -> T) -> Option<T> {
    let (before, seen) = (fact(pane, "generation"), look());
    (before.parse::<u64>().is_ok_and(|n| n % 2 == 0) && fact(pane, "generation") == before).then_some(seen)
}

#[test]
fn what_is_written_to_in_is_typed_and_what_the_program_shows_is_in_screen() {
    let session = Session::new("io");
    let pane = session.start("build", &["env", "PS1=ready$ ", "sh"]);
    assert_eq!(pane, session.0.join("main/build"));
    // (What is typed before the shell's first prompt is answered on that prompt's row.)
    until("the shell's prompt shows", || read(&pane.join("shown/screen")).contains("ready$"));
    send(&pane.join("in"), "echo h''i; stty size\n");
    until("the answers show", || read(&pane.join("shown/screen")).contains("\nhi\n24 80\n"));
    // A resize reaches the program and the `size` file; the screen is its rows and nothing else.
    send(&pane.join("ctl"), "resize 91 17\nfly\n");
    send(&pane.join("in"), "stty size\n");
    until("the new size shows", || read(&pane.join("shown/screen")).contains("\n17 91\n"));
    assert_eq!(fact(&pane, "size"), "91 17");
    assert_eq!(read(&pane.join("shown/screen")).lines().count(), 17, "one line a row");
    // Every fact has its file: where the cursor is, how input is sent, whether the program runs, who it is.
    let cursor: Vec<String> = fact(&pane, "shown/cursor").split(' ').map(str::to_string).collect();
    assert!(cursor.len() == 4 && cursor[2] == "shown", "{cursor:?}");
    assert_eq!((fact(&pane, "state").as_str(), read(&pane.join("main/lines")).as_str()), ("", "0\n\n"));
    assert!(fact(&pane, "pid").parse::<u32>().is_ok());
    until("the refusal is logged", || read(&pane.join("log")).contains("fly: not a command"));
    send(&pane.join("ctl"), "kill \x1b]0;now\x07\n");
    until("a refused line is logged without its control codes", || read(&pane.join("log")).contains("kill ?]0;now?"));
    send(&pane.join("in"), "exit 3\n");
    let waited = session.fux().arg("wait").arg(&pane).run();
    assert!(String::from_utf8_lossy(&waited.stdout).contains("state exited 3"));
    assert!(!pane.join("in").exists() && !pane.join("ctl").exists(), "the FIFOs go with the holder");
    // A name is any of its letters, but none that starts with `-`; no word is kept back.
    assert!(!session.fux().args(["start", "-x", "--", "true"]).run().status.success(), "a name starting with -");
    assert!(session.fux().args(["start", "layout", "--", "true"]).run().status.success(), "no word is taken");
}

#[test]
fn a_pane_is_one_run_and_a_name_that_is_there_is_refused_whatever_is_there() {
    let session = Session::new("onerun");
    let refused = |name: &str| {
        let out = session.fux().args(["start", name, "--", "sleep", "600"]).run();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.code() == Some(1) && out.stdout.is_empty() && said.contains("rm -r"), "{name}: {out:?}");
    };
    // A pane that runs is not started again; nor is it when its program has ended, and nothing of
    // that run is touched: a pane is one run, and its folder is the record of it.
    let pane = session.start("p", &["sh", "-c", "echo first; read x; exit 3"]);
    refused("p");
    send(&pane.join("in"), "\n");
    assert!(String::from_utf8_lossy(&session.fux().arg("wait").arg(&pane).run().stdout).contains("state exited 3"));
    let files = || ["pid", "state", "generation", "main/screen", "log"].map(|name| stamp_of(&pane, name));
    let was = files();
    refused("p");
    assert_eq!(files(), was);
    assert!(fact(&pane, "state") == "exited 3" && read(&pane.join("main/screen")).starts_with("first\n"));
    // A pane that never came up stays as it is too, with the `log` that says why. Its start ends 127
    // when the system says there is no such file, 126 for any other error on starting the program.
    assert_eq!(session.fux().args(["start", "none", "--", "/no/such/program"]).run().status.code(), Some(127));
    assert_eq!(session.fux().args(["start", "root", "--", "/"]).run().status.code(), Some(126));
    refused("none");
    assert!(read(&session.0.join("main/none/log")).contains("cannot start /no/such/program"));
    // A folder nobody started is a name that is there (making the folder is the claim to a name),
    // and a number that is there is not free.
    for made in ["made", "1"] {
        fs::create_dir(session.0.join("main").join(made)).unwrap();
    }
    refused("made");
    assert!(fs::read_dir(session.0.join("main/made")).unwrap().next().is_none(), "nothing was put into it");
    assert_eq!(session.start("", &["sleep", "600"]), session.0.join("main/2"));
    // Removed, the name is free, and its pane is a new one.
    fs::remove_dir_all(&pane).unwrap();
    assert_eq!(session.start("p", &["sleep", "600"]), pane);
    assert!(fact(&pane, "state").is_empty() && fact(&pane, "generation") == "2");
}

#[test]
fn a_panes_run_is_written_once_after_its_fifos_and_its_holder() {
    use std::os::unix::fs::MetadataExt;
    let session = Session::new("runfile");
    // 128 bits as 32 hex digits and a line end (`read -r run < run`), and every start draws its own.
    let pane = session.start("p", &["sh", "-c", "echo first; read x"]);
    let other = session.start("q", &["sleep", "600"]);
    let run = read(&pane.join("run"));
    let digits = run.strip_suffix('\n').unwrap_or_default();
    assert!(digits.len() == 32 && digits.bytes().all(|digit| b"0123456789abcdef".contains(&digit)), "{run:?}");
    assert_eq!(fux::run_of(&pane), u128::from_str_radix(digits, 16).ok());
    assert!(fux::run_of(&other).is_some() && fux::run_of(&other) != fux::run_of(&pane));
    // Written once: it is the file it was (one written again is another file) after a round of
    // writing, and after the pane's end.
    let file = fs::metadata(pane.join("run")).unwrap().ino();
    send(&pane.join("ctl"), "resize 40 12\n");
    until("a round was written", || fact(&pane, "size") == "40 12");
    send(&pane.join("in"), "\n");
    assert!(String::from_utf8_lossy(&session.fux().arg("wait").arg(&pane).run().stdout).contains("state exited 0"));
    assert!(read(&pane.join("run")) == run && fs::metadata(pane.join("run")).unwrap().ino() == file);
    // A holder as `fux start` starts it, in a folder where a folder that is not empty has a name
    // the holder needs: it cannot make what is to have that name, and leaves. With no FIFOs it has
    // written no `holder` and no `run` (a folder that has a `run` has had its FIFOs and its `holder`).
    let hold = |blocked: &str| {
        let folder = session.0.join("main").join(format!("no-{blocked}"));
        fs::create_dir_all(folder.join(blocked).join("full")).unwrap();
        let mut hold = session.fux();
        let out = hold.args(["hold", ".", "true"]).current_dir(&folder).run_from(fuxix::open(&folder, false).ok());
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains("cannot make the FIFOs, the holder or the run"), "{out:?}");
        folder
    };
    let folder = hold("ctl");
    assert!(!folder.join("run").exists() && !folder.join("holder").exists());
    let folder = hold("run");
    assert!(folder.join("run").is_dir() && folder.join("holder").exists() && !folder.join("pid").exists());
}

#[test]
fn a_pane_and_a_workspace_are_named_by_a_path_as_by_a_name() {
    // An argument that begins with `/` or `.` is a directory's path, and any other a name in the
    // default session. A pane named by a path is the last part of it, in the workspace that the
    // rest is, wherever that is: here in a folder that is no session of anyone's.
    let session = Session::new("paths");
    let other = session.root().join("elsewhere");
    let start = |pane: &Path, from: &Path| {
        fs::create_dir_all(from).unwrap();
        let mut start = session.fux();
        session.started(start.current_dir(from).arg("start").arg(pane).args(["--", "sleep", "600"]))
    };
    assert_eq!(start(&other.join("w/p"), session.root()), other.join("w/p"));
    assert_eq!(fact(&other.join("w/p"), "state"), "");
    // What ends in `/` is the workspace, and the pane the first free number there. From where the
    // starter stands, with a `.` first: `./` is that folder itself.
    assert_eq!(start(&other.join("w/"), session.root()), other.join("w/1"));
    assert_eq!(start(Path::new("./w/q"), &other), other.join("w/q"));
    assert_eq!(start(Path::new("./"), &other.join("w")), other.join("w/2"));
    assert_eq!(start(Path::new("../v/r"), &other.join("w")), other.join("v/r"));
    // What is printed is the pane's folder by its own path, whatever led there: through a link to
    // the workspace (a key script's folder has such links, and goes when its script ends), the pane
    // is in the workspace and is said to be. And `..` is read as the system reads it, after the
    // link: the folder beside the workspace, not the one beside the link.
    let links = session.root().join("links");
    fs::create_dir_all(&links).unwrap();
    std::os::unix::fs::symlink(other.join("w"), links.join("workspace")).unwrap();
    assert_eq!(start(Path::new("./workspace/"), &links), other.join("w/3"));
    assert_eq!(start(&links.join("workspace/named"), session.root()), other.join("w/named"));
    assert_eq!(start(Path::new("./workspace/../u/s"), &links), other.join("u/s"));
    assert!(!links.join("u").exists() && !session.0.exists(), "a pane was started beside the link, or by a name");
    // The trailing `/` is looked at before anything is split: `.`, `..` and a name with a dot
    // first are no pane's name, with a path before them as without.
    for odd in [".", "..", ".hidden", "./w/.", "./w/..", "./w/.hidden"] {
        let out = session.fux().current_dir(&other).args(["start", odd, "--", "true"]).run();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains("a name is letters"), "{odd}: {out:?}");
    }
    // A path that is no text is refused, to start in and to view: it is not read as another path
    // (with a sign in place of what is no text), and no folder is made for it.
    let none = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"./\xff/p");
    for verb in ["start", "view"] {
        let out = session.fux().current_dir(&other).arg(verb).arg(none).run();
        assert!(!out.status.success() && !other.join("\u{fffd}").exists(), "{verb}: {out:?}");
    }
    // A name is a name still: in `main` of the default session, or in the workspace named.
    assert_eq!(start(Path::new("p"), &other), session.0.join("main/p"));
    assert_eq!(start(Path::new("w/p"), &other), session.0.join("w/p"));
    assert_eq!(start(Path::new("w/"), &other), session.0.join("w/1"));
    for odd in ["a/b/c", "w//p", "w/.p"] {
        assert!(!session.fux().args(["start", odd, "--", "true"]).run().status.success(), "{odd}");
    }

    // The viewer takes a workspace by its path too, and then the keys' directory: here in a pane, to
    // show the workspace started above, with keys that are not there yet (it writes the defaults).
    let keys = session.root().join("my keys");
    let viewer = [env!("CARGO_BIN_EXE_fux"), "view", links.join("workspace").to_str().unwrap(), keys.to_str().unwrap()]
        .map(String::from);
    let mut start = session.fux();
    start.env("COLUMNS", "60").env("LINES", "10").args(["start", "v/view", "--"]).args(&viewer);
    let view = session.started(&mut start);
    until("the viewer has written its keys", || keys.join("C-b.d/c").exists());
    // It is the viewer of the session that workspace is in: its FIFO is there, and a workspace it is
    // told to show is one of that session.
    // (A viewer that is up: `cwd` is the last it writes into its folder, after its FIFO is open.)
    let viewers = |session: &Path| {
        let files = fs::read_dir(session).unwrap().flatten().map(|entry| entry.path());
        files.filter(|path| path.to_string_lossy().contains("/.view.") && path.join("cwd").exists()).count()
    };
    until("the viewer's FIFO is in the workspace's session", || viewers(&other) == 1);
    send(&view_fifo(&other), "workspace v\n");
    until("the other workspace of that session is shown", || fact(&other.join("v/r"), "size") == "60 10");
    send(&view_fifo(&other), "quit\n");
    assert!(session.fux().arg("wait").arg(&view).ended().success());
    // A name is a name to the viewer too: a workspace of the default session, whatever the folder of
    // that name is a link to. Here it leads to the workspace elsewhere, and the viewer is the default
    // session's all the same: only a path says another session.
    std::os::unix::fs::symlink(other.join("w"), session.0.join("alias")).unwrap();
    let mut start = session.fux();
    start.env("COLUMNS", "60").env("LINES", "10").args(["start", "v/named", "--", env!("CARGO_BIN_EXE_fux")]);
    let view = session.started(start.args(["view", "alias"]).arg(&keys));
    until("the viewer of a name has its folder", || viewers(&session.0) + viewers(&other) == 1);
    assert_eq!((viewers(&session.0), viewers(&other)), (1, 0), "a name's viewer is another session's");
    send(&view_fifo(&session.0), "quit\n");
    assert!(session.fux().arg("wait").arg(&view).ended().success());
    // With no terminal there is no viewer, and nothing is made for one: not the folders of a path
    // that are not there, nor a name's. More than two arguments are refused.
    let view = |odd: &[&str]| {
        let out = session.fux().current_dir(session.root()).arg("view").args(odd).run();
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(view(&["./off/w"]).contains("needs a terminal") && view(&["new"]).contains("needs a terminal"));
    assert!(!session.root().join("off").exists() && !session.0.join("new").exists(), "a folder was made");
    assert!(view(&["main", "keys", "more"]).contains("view takes"));
    // A folder that is no workspace's name cannot be shown (asked where there is a terminal: in a pane).
    let asks = "cd \"$0\"; for odd in / './my keys'; do \"$1\" view \"$odd\"; done 2> said; echo done >> said";
    let mut start = session.fux();
    start.args(["start", "v/odd", "--", "sh", "-c", asks]).arg(session.root()).arg(env!("CARGO_BIN_EXE_fux"));
    session.started(&mut start);
    let said = || read(&session.root().join("said"));
    until("the two have answered", || said().ends_with("done\n"));
    assert_eq!(said().matches(": view takes a workspace").count(), 2, "{}", said());
}

#[test]
fn fux_has_no_variable_of_its_own_and_a_command_typed_in_a_pane_means_what_it_means_anywhere() {
    // A pane's program gets what its starter had, with the terminal's own four names and without the
    // starter's size. fux sets, reads and takes away no variable named for itself: the names an older
    // fux had are another program's now, passed on as they are, and nothing is read from them (here
    // they name another session, another workspace and another pane: the pane is started where its
    // argument says).
    let session = Session::new("names");
    let elsewhere = session.root().join("elsewhere");
    let mut start = session.fux();
    start.env("FUX_DIR", &elsewhere).env("FUX_WS", "w9").env("FUX_PANE", elsewhere.join("w9/p"));
    start.env("FUX_KEYS", elsewhere.join("keys")).env("FUX_SOCKET", "/another").env("COLUMNS", "90");
    // (The four an older holder took away from a program, and the one an older `.edit` read.)
    start.env("FUX_VIEW", "/a/viewer").env("FUX_ROW", "40x24").env("FUX_COL", "80x12").env("FUX_EDIT", "ed");
    let pane = session.started(start.args(["start", "w2/p", "--", "sh"]));
    assert_eq!(pane, session.0.join("w2/p"));
    // A command typed in a pane means what it means anywhere: a name is one of the default session,
    // and no workspace named is `main`, not the pane's own (the binary does not know its pane).
    let me = env!("CARGO_BIN_EXE_fux");
    let typed = format!(
        "env | grep -E '^(FUX_|TERM=|TERM_PROGRAM|COLORTERM|COLUMNS|LINES)' | LC_ALL=C sort > '{0}/.env'; \
         '{me}' start q -- sleep 600 > '{0}/.started'; '{me}' dir > '{0}/.dir'\n",
        pane.display()
    );
    send(&pane.join("in"), typed);
    until("the commands typed in the pane have answered", || read(&pane.join(".dir")).ends_with('\n'));
    assert_eq!(read(&pane.join(".started")), format!("{}\n", session.0.join("main/q").display()));
    assert_eq!(read(&pane.join(".dir")), format!("{}\n", session.0.display()));
    assert!(!elsewhere.exists(), "something was made where a variable said");
    let expected = format!(
        "COLORTERM=truecolor\nFUX_COL=80x12\nFUX_DIR={0}\nFUX_EDIT=ed\nFUX_KEYS={0}/keys\nFUX_PANE={0}/w9/p\nFUX_ROW=40x24\nFUX_SOCKET=/another\nFUX_VIEW=/a/viewer\nFUX_WS=w9\nTERM=xterm-256color\nTERM_PROGRAM=fux\nTERM_PROGRAM_VERSION={1}\n",
        elsewhere.display(),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(read(&pane.join(".env")), expected);
    assert_eq!(fact(&pane, "size"), "90 24");
    // The viewer reads none of them either. Told no workspace and no keys, it is the default session's,
    // shows `main` and writes the keys into the config directory: not what the three variables name.
    let mut start = session.fux();
    start.env("FUX_DIR", &elsewhere).env("FUX_WS", "w9").env("FUX_KEYS", elsewhere.join("keys"));
    let view = session.started(start.args(["start", "v/view", "--", me, "view"]));
    // (Its folder is the last of what it makes as it starts, and `cwd` the last in that: the
    // workspace's folder, the keys, its own with the FIFO.)
    until("the viewer has its folder in the default session", || {
        let files = fs::read_dir(&session.0).unwrap().flatten().map(|entry| entry.path());
        files.into_iter().any(|path| path.to_string_lossy().contains("/.view.") && path.join("cwd").exists())
    });
    assert!(session.root().join("config/fux/keys/C-b.d/c").exists(), "the keys are not in the config directory");
    assert!(!elsewhere.exists() && !session.0.join("w9").exists(), "the viewer went where a variable said");
    send(&view_fifo(&session.0), "quit\n");
    assert!(session.fux().arg("wait").arg(&view).ended().success());
    // A size that is set and is none is refused: the pane is not started at a size made up for it.
    let odd = session.fux().env("COLUMNS", "wide").args(["start", "w2/odd", "--", "sh"]).run();
    assert!(
        !odd.status.success() && String::from_utf8_lossy(&odd.stderr).contains("COLUMNS is not a number"),
        "{odd:?}"
    );
    // The default session is told by its whole path, also where the runtime directory is named from
    // where the asker stands.
    let (above, named) = (session.root().parent().unwrap(), session.root().file_name().unwrap());
    let out = session.fux().current_dir(above).env("XDG_RUNTIME_DIR", named).arg("dir").run();
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{}\n", session.0.display()));
    assert!(!session.fux().args(["dir", "extra"]).run().status.success());
    // And a command of a test that was told no session of a test's has none it can make anything in:
    // not the one of whoever runs the tests.
    let none = Command::new(me).arg("dir").run();
    assert_eq!(String::from_utf8_lossy(&none.stdout), "/dev/null/fux\n");
    assert!(!Command::new(me).args(["start", "x", "--", "true"]).run().status.success());
}

#[test]
fn kill_hangs_up_the_program_and_removing_the_directory_ends_the_pane() {
    let session = Session::new("end");
    let pane = session.start(
        "a",
        &["sh", "-c", "trap 'echo hup > \"$PANE/.saw\"; exit 0' HUP; echo r''eady; while :; do sleep 1; done"],
    );
    until("the program has set its trap", || read(&pane.join("shown/screen")).contains("ready"));
    send(&pane.join("ctl"), "kill\n");
    until("the program saw the hangup", || read(&pane.join(".saw")) == "hup\n");
    until("its end is in `state`", || fact(&pane, "state") == "exited 0");

    // A program that ends without a word: `state` changes and the text does not. `generation` is
    // written again all the same, an even number, after the fact: who watches that one file finds the end.
    let quiet = session.start("q", &["sh", "-c", "until [ -e \"$PANE/.go\" ]; do sleep 0.05; done"]);
    let stamp = || stamp_of(&quiet, "generation");
    let (running, first, text) = (fact(&quiet, "state"), stamp(), stamp_of(&quiet, "main/screen.styled"));
    fs::write(quiet.join(".go"), "").unwrap();
    until("its end is written", || {
        stamp() != first && fact(&quiet, "generation").parse::<u64>().is_ok_and(|n| n % 2 == 0)
    });
    assert_eq!((running.as_str(), fact(&quiet, "state").as_str()), ("", "exited 0"));
    assert_eq!(stamp_of(&quiet, "main/screen.styled"), text, "a screen that did not change is not written again");
    // `generation` is written last of all: in a pane that has ended, no file is younger than it.
    let written = |name: &str| fs::metadata(quiet.join(name)).unwrap().modified().unwrap();
    let wait = session.fux().arg("wait").arg(&quiet).run();
    assert!(String::from_utf8_lossy(&wait.stdout).ends_with("state exited 0\n"));
    for name in ["size", "main/cursor", "modes", "state", "pid", "main/lines", "main/screen", "main/screen.styled"] {
        assert!(written(name) <= written("generation"), "{name} was written after generation");
    }

    // Whoever starts a pane may ignore signals; its program does not inherit that.
    let start = format!("trap '' INT HUP; exec '{}' start c -- sleep 600", env!("CARGO_BIN_EXE_fux"));
    assert!(session.command("sh").args(["-c", &start]).ended().success());
    let interrupted = session.0.join("main/c");
    until("the program runs", || runs(&interrupted));
    send(&interrupted.join("in"), "\x03");
    until("Ctrl-C ended it", || fact(&interrupted, "state") == "killed 2");

    // The program says its own number, outside the folder: a file it made in the folder while that
    // is removed would leave it not empty, and the holder's `pid` would not show the program gone.
    let said = session.root().join("b.pid");
    let other = session.start("b", &["sh", "-c", "echo $$ > \"$0\"; exec sleep 600", &said.display().to_string()]);
    until("the program runs", || read(&said).ends_with('\n'));
    let pid = read(&said).trim().to_string();
    assert!(alive(&pid));
    fs::remove_dir_all(&other).unwrap();
    until("the program is gone with its directory", || !alive(&pid));
}

#[test]
fn state_is_tried_after_the_rest_of_the_last_round() {
    // `state` comes after the rest of its round: free, it is the last name put in place before `generation`
    // (Linux: inotify); with a folder in its place, all else the program ended on is written still. With
    // `title` blocked too, the last round's line in `log` says both, and neither is a final word.
    let session = Session::new("last");
    let body = "read x; printf '\\033]0;end\\033\\\\main\\n\\033[?1049halt\\n\\007'; exit 3";
    #[cfg(target_os = "linux")]
    {
        let pane = session.start("p0", &["sh", "-c", body]);
        let arrivals = arrivals(&[pane.clone(), pane.join("main")]);
        send(&pane.join("in"), "\n");
        assert!(String::from_utf8_lossy(&session.fux().arg("wait").arg(&pane).run().stdout).contains("exited 3"));
        let names: Vec<String> = arrivals().into_iter().filter(|name| !name.starts_with('.')).collect();
        assert!(names.ends_with(&["state".into(), "generation".into()]), "{names:?}");
    }
    for blocked in [1, 2] {
        let pane = session.start(&format!("p{blocked}"), &["sh", "-c", body]);
        ["state", "title"].iter().take(blocked).for_each(|name| fs::create_dir(pane.join(name)).unwrap());
        send(&pane.join("in"), "\n");
        let waited = session.fux().arg("wait").arg(&pane).run();
        assert!(String::from_utf8_lossy(&waited.stdout).contains("state lost"));
        let log = read(&pane.join("log"));
        let last = log.lines().last().unwrap_or_default();
        assert!(last.contains("last screen") && last.matches("os error").count() == blocked, "{log}");
        let shown = fs::read_link(pane.join("shown")).unwrap_or_default();
        let has = |file: &str, line: &str| read(&pane.join(file)).lines().any(|row| row == line);
        let ended = shown == Path::new("alt") && has("alt/screen", "alt") && has("main/screen", "main");
        assert!(blocked > 1 || ended && fact(&pane, "title") == "end" && fact(&pane, "notice") == "1", "{log}");
    }
}

/// The names made or renamed into `dirs`, in order, from now until the reader it gives is called.
#[cfg(target_os = "linux")]
fn arrivals(dirs: &[PathBuf]) -> impl FnOnce() -> Vec<String> + use<> {
    use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn inotify_init1(flags: i32) -> i32;
        fn inotify_add_watch(fd: i32, path: *const std::ffi::c_char, mask: u32) -> i32;
    }
    // No flags: their values differ between architectures. The read comes after `fux wait`, when events are queued.
    let fd = unsafe { inotify_init1(0) };
    assert!(fd >= 0, "{}", std::io::Error::last_os_error());
    let mut events = fs::File::from(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) });
    for dir in dirs {
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        assert!(unsafe { inotify_add_watch(fd, path.as_ptr(), 0x80 | 0x100) } >= 0); // IN_MOVED_TO | IN_CREATE
    }
    move || {
        // One read takes all that is queued: wd, mask, cookie, len (4 bytes each), the name NUL-padded.
        let (mut names, mut buffer, mut at) = (Vec::new(), vec![0; 1 << 20], 0);
        let n = events.read(&mut buffer).unwrap();
        while let Some(len) = buffer.get(at + 12..at + 16).filter(|_| at < n) {
            let len = u32::from_ne_bytes(len.try_into().unwrap()) as usize;
            names.push(String::from_utf8_lossy(&buffer[at + 16..at + 16 + len]).trim_end_matches('\0').into());
            at += 16 + len;
        }
        names
    }
}

#[test]
fn what_is_written_to_in_after_a_kill_goes_nowhere_and_its_writer_does_not_wait() {
    // A program that ignores the hangup lives on with no terminal. What is then written to `in`
    // is read and dropped: more than a FIFO holds is written at once, by a process of its own.
    let session = Session::new("afterkill");
    let pane = session.start("a", &["sh", "-c", "trap '' HUP; echo r''eady; exec sleep 600"]);
    until("the program ignores the hangup", || read(&pane.join("shown/screen")).contains("ready"));
    send(&pane.join("ctl"), "kill\n");
    until("the pty is closed", || fact(&pane, "state") == "hungup");
    let writer = Command::new("sh").args(["-c", "head -c 100000 /dev/zero > in"]).current_dir(&pane).begin();
    assert!(writer.end().success(), "100,000 bytes to `in` after kill");
    assert_eq!(fact(&pane, "state"), "hungup");
}

#[test]
fn a_pane_made_narrow_and_wide_again_loses_no_text_and_history_only_grows() {
    let session = Session::new("resize");
    let lines: Vec<String> = (1..=8).map(|n| format!("line{n}-{}", "abcdefghij".repeat(n % 4 + 1))).collect();
    let script = format!("printf '%s\\n' {}; printf ready; sleep 600", lines.join(" "));
    let pane = session.start("p", &["sh", "-c", &script]);
    let screen = || read(&pane.join("shown/screen"));
    let rows = screen;
    until("the program has printed", || screen().contains("\nready\n"));
    let history = || read(&pane.join("history"));
    // Narrow: lines wrap, rows leave by the top into `history`, and every line is whole in
    // `history` and `screen` together (the screen's rows that go on are joined to tell). Wide
    // again, `history` keeps what it was sent: it only grows.
    let mut kept = history();
    for size in ["12 24", "7 24", "40 5", "80 24"] {
        send(&pane.join("ctl"), format!("resize {size}\n"));
        // (The size is written a moment before the text that was wrapped for it.)
        until("the pane has the size and every line whole", || {
            fact(&pane, "size") == size && (history() + &rows()).replace('\n', "") == lines.concat() + "ready"
        });
        assert!(history().starts_with(&kept), "history took rows back at {size}");
        kept = history();
    }
    assert!(!kept.is_empty());
    // A size that is refused changes nothing and is in the log.
    send(&pane.join("ctl"), "resize 0 5\n");
    until("the log says so", || read(&pane.join("log")).contains("resize"));
    assert_eq!(fact(&pane, "size"), "80 24");
}

#[test]
fn a_flood_is_published_a_bounded_number_of_times_and_loses_no_line() {
    let session = Session::new("flood");
    // (~2.25 MB, `y\r\n` with ONLCR: more than four times what is read between two rounds, 512 KiB.)
    let floods = "until [ -e \"$PANE/.go\" ]; do sleep 0.05; done; yes | head -n 750000; echo done; sleep 600";
    let pane = session.start("yes", &["sh", "-c", floods]);
    // Each round of writing ends with the next even number in `generation`: how many there were is
    // read from the numbers, however often the file was looked at.
    let rounds = || fact(&pane, "generation").parse::<f64>().map_or(0.0, |n| (n / 2.0).floor());
    let (start, first, screen) = (Instant::now(), rounds(), || read(&pane.join("shown/screen")));
    fs::write(pane.join(".go"), "").unwrap();
    until("the flood has ended", || of_one_round(&pane, || screen().contains("\ndone\n")) == Some(true));
    let (publishes, seconds) = (rounds() - first, start.elapsed().as_secs_f64() + 0.1);
    // A round waits 8 ms after the one before, however the program and the holder are scheduled.
    assert!(publishes >= 3.0, "{publishes} publishes: the flood was watched");
    assert!(publishes <= 125.0 * seconds + 2.0, "{publishes} publishes in {seconds} s is over 125 a second");
    let history = read(&pane.join("history.1")) + &read(&pane.join("history")) + &read(&pane.join("shown/screen"));
    assert_eq!(history.lines().filter(|line| *line == "y").count(), 750_000);
}

#[test]
fn a_program_that_draws_frame_after_frame_without_a_pause_is_shown_while_it_does() {
    let session = Session::new("frames");
    // Each frame says that it is being drawn and that it is done (mode 2026), and the next
    // follows at once, faster than it is read. The frame's number is on the first row, which
    // stays while the rest of the frame scrolls under it.
    let frames = "f=$(head -c 200000 /dev/zero | tr '\\0' x); printf 'start\\033[?1049h\\033[2;24r'; i=0; while :; do i=$((i + 1)); printf '\\033[?2026h\\033[H%s\\033[2;1H%s\\033[?2026l' $i \"$f\"; done";
    let pane = session.start("frames", &["sh", "-c", frames]);
    let frame = || read(&pane.join("shown/screen")).lines().next().and_then(|n| n.parse::<u32>().ok());
    // (Not `until`: a pane that is never written again says so in a few seconds, not a minute.)
    let (start, mut first) = (Instant::now(), None);
    while first.is_none() || frame() == first {
        first = first.or_else(frame);
        assert!(start.elapsed() < Duration::from_secs(6), "no later frame than {first:?} was shown");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_keys_script_is_told_by_a_folder_of_its_own_which_goes_with_it() {
    // The viewer has a folder of its own in the session, `.view.XXXXXX`: its FIFO (`ctl`), where it
    // was started (`cwd`), and for each key's script that runs a folder that is the script's working
    // directory, with links to what the script is about. Here a viewer of 100 by 30 in a pane,
    // started in a folder of its own.
    use std::os::unix::fs::MetadataExt;
    let (outer, inner) = (Session::new("ownouter"), Session::new("owninner"));
    let (keys, project) = (inner.root().join("keys"), inner.root().join("project"));
    fs::create_dir_all(&keys).unwrap();
    fs::create_dir_all(&project).unwrap();
    let script = |name: &str, text: &str, mode: &str| {
        fs::write(keys.join(name), format!("#!/bin/sh\n# {name}\n{text}")).unwrap();
        assert!(Command::new("chmod").arg(mode).arg(keys.join(name)).ended().success());
    };
    // A key that writes down all it is told, and then stays until it is let go.
    let tells = r#"s=$(readlink session)
{ pwd -P; for l in pane workspace session keys ctl; do echo "$l $(readlink $l)"; done
  echo "size $COLUMNS $LINES"; ls | tr '\n' ' '; } > "$s/.told.new" 2>&1 && mv "$s/.told.new" "$s/.told.${PWD##*/}"
until [ -e "$s/.go" ]; do sleep 0.05; done
"#;
    script("C-t", tells, "755");
    script("C-n", "echo ran\n", "644");
    // (What is run for a workspace with no pane: it notes its folder, its number and what it has, and stays too.)
    let empty = r#"s=$(readlink session)
echo "${PWD##*/} $$ $(basename "$(readlink workspace)") $(ls | tr '\n' ' ')" >> "$s/.ran"
until [ -e "$s/.go" ]; do sleep 0.05; done
"#;
    script(".empty", empty, "755");
    let a = inner.start("a", &["sh", "-c", "echo i-am-a; exec cat"]);
    inner.start("b", &["sh", "-c", "echo i-am-b; exec cat"]);
    let mut start = outer.fux();
    start.env("COLUMNS", "100").env("LINES", "30").current_dir(&project).args(["start", "view", "--"]);
    let view = outer.started(start.args(viewer(&inner, &keys)));
    until("the first tab is drawn", || read(&view.join("shown/screen")).starts_with("i-am-a"));
    let own = view_fifo(&inner.0).parent().unwrap().to_path_buf();
    let has = |folder: &Path| {
        let mut names: Vec<String> =
            fs::read_dir(folder).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap()).collect();
        names.sort();
        names.join(" ")
    };
    assert_eq!(has(&own), "ctl cwd", "the viewer's folder");
    assert_eq!(read(&own.join("cwd")), format!("{}\n", project.display()));
    assert_eq!(own.metadata().unwrap().mode() & 0o777, 0o700);

    // A key's script: its folder is made whole before it starts, and is where it runs.
    send(&view.join("in"), "\x14");
    until("the first script has said what it was told", || inner.0.join(".told.1").exists());
    let told = |n: u32, pane: &str| {
        let (folder, session, ctl) = (own.join(n.to_string()), inner.0.display(), own.join("ctl"));
        let links = format!(
            "pane {session}/main/{pane}\nworkspace {session}/main\nsession {session}\nkeys {}\n",
            keys.display()
        );
        format!("{}\n{links}ctl {}\nsize 100 30\nctl keys pane session workspace ", folder.display(), ctl.display())
    };
    assert_eq!(read(&inner.0.join(".told.1")), told(1, "a"));
    // The next key has a folder of its own, with the focus as it is at that key; the script that
    // still runs keeps its own as it was. (The keys waited two seconds for the first.)
    send(&own.join("ctl"), "pane b\n");
    until("the other tab is drawn", || read(&view.join("shown/screen")).starts_with("i-am-b"));
    send(&view.join("in"), "\x14");
    until("the second script has said what it was told", || inner.0.join(".told.2").exists());
    assert_eq!(read(&inner.0.join(".told.2")), told(2, "b"));
    assert_eq!((has(&own), fs::read_link(own.join("1/pane")).unwrap()), ("1 2 ctl cwd".to_string(), a));
    // A script's folder goes when the script has ended.
    fs::write(inner.0.join(".go"), "").unwrap();
    until("the folders of the two scripts are gone", || has(&own) == "ctl cwd");
    fs::remove_file(inner.0.join(".go")).unwrap();
    // A key whose file cannot be run says so, and leaves no folder.
    send(&view.join("in"), "\x0e");
    until("the viewer says that the key's file cannot be run", || {
        read(&view.join("shown/screen")).contains("Permission denied")
    });
    assert_eq!(has(&own), "ctl cwd");

    // 32 scripts at once and no more: here the one a workspace with no pane is first shown with,
    // 32 times (it has no `pane`: nothing has the keys there). One more is refused, and has no folder.
    for name in ["e1", "e2"] {
        fs::create_dir_all(inner.0.join(name)).unwrap();
    }
    let ran = || read(&inner.0.join(".ran")).lines().map(String::from).collect::<Vec<_>>();
    for n in 1..=32 {
        send(&own.join("ctl"), format!("workspace e{}\n", n % 2 + 1));
        until("the script of the empty workspace runs", || ran().len() == n);
    }
    let pids: Vec<String> = ran().iter().map(|line| line.split(' ').nth(1).unwrap().to_string()).collect();
    assert!(ran()[31].starts_with("35 ") && ran()[31].ends_with(" e1 ctl keys session workspace "), "{:?}", ran());
    assert_eq!(fs::read_dir(&own).unwrap().count(), 34);
    // (The keys wait two seconds for each script, and the viewer says so in its corner when a wait is
    // over: all 32 are over before one more is asked for, so that what it says of that one stays.)
    std::thread::sleep(Duration::from_millis(2500));
    send(&own.join("ctl"), "workspace e2\n");
    until("the viewer says that one more was not started", || {
        read(&view.join("shown/screen")).contains("32 key scripts are still running")
    });
    assert_eq!((ran().len(), fs::read_dir(&own).unwrap().count()), (32, 34));
    // The viewer leaves: its folder goes, with the folders of the scripts that still run.
    send(&own.join("ctl"), "quit\n");
    assert!(outer.fux().arg("wait").arg(&view).ended().success());
    assert!(!own.exists(), "the viewer left its folder: {}", has(&own));
    // (The scripts are let go, and end: none of the tests' is left running.)
    fs::write(inner.0.join(".go"), "").unwrap();
    until("the scripts have ended", || {
        !Command::new("kill").arg("-0").args(&pids).stderr(Stdio::null()).ended().success()
    });
}

#[test]
fn a_viewer_whose_panes_do_not_change_does_no_work_and_draws_the_next_change() {
    // The viewer on a terminal of 500 by 500 cells: putting a frame of that size together is
    // work that shows in its processor time, which `ps` tells (in whole seconds, on Linux).
    let (outer, inner) = (Session::new("iouter"), Session::new("iinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let one = inner.start("one", &["sh", "-c", "echo r''eady; exec cat"]);
    let mut start = outer.fux();
    start.env("COLUMNS", "500").env("LINES", "500").args(["start", "view", "--"]).args(viewer(&inner, &keys));
    let view = outer.started(&mut start);
    until("the pane has its tile's size and is drawn", || {
        fact(&one, "size") == "500 500" && read(&view.join("shown/screen")).starts_with("ready\n")
    });
    let pid = fact(&view, "pid");
    let worked = || {
        let told = Command::new("ps").args(["-o", "time=", "-p", &pid]).run().stdout;
        let told = String::from_utf8(told).unwrap();
        told.trim().split(':').fold(0.0, |seconds, part| seconds * 60.0 + part.parse::<f64>().unwrap())
    };
    // Six seconds in which nothing changes: no frame is put together. (One that were put together
    // each time the viewer looks would take all of them here; however slow the machine, a viewer
    // that does nothing uses none.)
    let before = worked();
    std::thread::sleep(Duration::from_secs(6));
    let work = worked() - before;
    assert!(work <= 2.0, "the viewer worked for {work} s of 6 in which nothing changed");
    // And what changes next is drawn.
    send(&one.join("in"), "next\n");
    until("the change is drawn", || read(&view.join("shown/screen")).starts_with("ready\nnext\nnext\n"));
}

#[test]
fn a_workspace_with_no_pane_gets_a_shell_when_it_is_first_shown() {
    // The viewer in a pane of an outer session, with no keys directory yet: it writes the
    // default keys, and `.empty` among them starts a shell in the workspace it finds empty.
    let (outer, inner) = (Session::new("eouter"), Session::new("einner"));
    let keys = inner.0.join(".keys");
    let mut start = outer.fux();
    start.env("SHELL", "/bin/sh").args(["start", "view", "--"]).args(viewer(&inner, &keys));
    let view = outer.started(&mut start);
    let first = inner.0.join("main/1");
    until("the first pane runs a shell", || runs(&first) && command_of(&first).contains(".keys/.shell"));
    // What is typed to the viewer is the shell's, and the viewer shows it.
    until("the shell's prompt is shown", || {
        read(&view.join("shown/screen")).lines().next().is_some_and(|row| row.ends_with(['$', '#']))
    });
    send(&view.join("in"), "echo $((6*7))\r");
    until("the shell answered", || read(&view.join("shown/screen")).contains("\n42\n"));
    // The shell ends, and its pane with it: the workspace has no tab, and `.empty` runs again.
    let run = read(&first.join("run"));
    send(&view.join("in"), "exit\r");
    until("the next shell is shown", || {
        let again = read(&first.join("run"));
        !again.is_empty() && again != run && read(&view.join("shown/screen")).trim_end().ends_with(['$', '#'])
    });
    // A workspace the viewer is taken to runs the keys' own `.empty`, once: here one that only
    // notes that it ran (in one step: the note is whole when it is there).
    let notes = "#!/bin/sh\n{ cat keys/ran; basename \"$(readlink workspace)\"; } > keys/.ran 2>/dev/null; mv keys/.ran keys/ran\n";
    fs::write(keys.join(".empty"), notes).unwrap();
    fs::create_dir_all(inner.0.join("other")).unwrap();
    let ctl = view_fifo(&inner.0);
    send(&ctl, "workspace other\n");
    until("the other workspace is shown", || read(&view.join("shown/screen")).contains("no panes in other"));
    until("`.empty` ran", || !read(&keys.join("ran")).is_empty());
    assert_eq!(read(&keys.join("ran")), "other\n");
    // The viewer keeps no workspace but the one it shows: `-` is no name, and names none.
    send(&ctl, "workspace -\n");
    until("the viewer says that it is none", || read(&view.join("shown/screen")).contains("no workspace -"));
    assert_eq!(read(&keys.join("ran")), "other\n");
}

#[test]
fn keys_reach_a_program_as_it_asked_for_them_and_the_viewer_still_finds_its_own() {
    // The viewer runs in a pane of an outer session whose terminal is said to take the kitty
    // keyboard protocol; what is written to that pane's `in` is what such a terminal would send.
    let (outer, inner) = (Session::new("kouter"), Session::new("kinner"));
    let keys = inner.0.join(".keys");
    // The prefix's script gives the keys to the pane that has them not: `plain`, or else `asks`.
    let toggles = "#!/bin/sh\n[ \"$(basename \"$(readlink pane)\")\" = plain ] && echo pane asks || echo pane plain\n";
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("C-b"), toggles).unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-b")).ended();
    let asking = "stty raw -echo; printf '\\033[?1049h\\033[>1u\\033[?u'; exec cat -vt";
    let early = inner.start("early", &["sh", "-c", asking]);
    let plain = inner.start("plain", &["sh", "-c", "stty raw -echo; exec cat -vt"]);
    until("the first answer", || read(&early.join("shown/screen")).contains("^[[?1u"));
    // The terminal the viewer finds has flags of its own on its alternate screen (4), and after
    // the viewer it is asked what it has.
    let view = format!(
        "printf '\\033[?1049h\\033[>4u\\033[?1049l'; {} view {}/main {}; stty raw -echo; printf '\\033[?1049h\\033[?u'; exec cat -vt",
        env!("CARGO_BIN_EXE_fux"),
        inner.0.display(),
        keys.display()
    );
    let view = outer.start("view", &["sh", "-c", &view]);
    let modes = |pane: &Path| fact(pane, "modes");
    let shown = |pane: &Path| read(&pane.join("shown/screen")).replace('\n', "");
    // (When the viewer is waited for in vain, what its pane says is printed.)
    let seen = || {
        format!(
            ": the viewer's pane has modes {:?}, state {:?} and shows\n{}",
            modes(&view),
            fact(&view, "state"),
            read(&view.join("shown/screen"))
        )
    };
    // (Started at another size than the viewer's terminal: its resize says the viewer shows it.)
    let mut start = inner.fux();
    start.env("COLUMNS", "79").env("LINES", "23").args(["start", "asks", "--", "sh", "-c", asking]);
    let asks = inner.started(&mut start);
    until("the second answer", || shown(&asks).contains("^[[?1u") && modes(&asks).contains("keys1"));
    send(&view_fifo(&inner.0), "pane asks\n");
    until_or("the viewer asked its terminal for them", seen, || {
        modes(&view).contains("keys1") && fact(&asks, "size") == "80 24"
    });
    // Ctrl-I is not Tab and Shift-Enter is not Enter: each reaches the program as it was sent.
    send(&view.join("in"), "a\x1b[105;5ub\tc\x1b[13;2ud\r");
    until("the keys arrive apart", || shown(&asks).ends_with("^[[?1ua^[[105;5ub^Ic^[[13;2ud^M"));
    // The prefix is found in that form too, its key runs the script, and neither is typed.
    send(&view.join("in"), "\x1b[98;5u");
    // That program asked for nothing: the terminal is put back to telling keys the old way.
    until_or("the viewer took the flags back", seen, || !modes(&view).contains("keys"));
    send(&view.join("in"), "x\ty");
    until("plain keys arrive", || shown(&plain) == "x^Iy");
    assert!(shown(&asks).ends_with("d^M"), "{}", shown(&asks));
    // Back on the pane that asked, they are in force again.
    send(&view.join("in"), "\x02");
    until_or("the flags are asked for again", seen, || modes(&view).contains("keys1"));
    // When the viewer leaves, the terminal has the flags it had: 4, on its alternate screen.
    send(&view_fifo(&inner.0), "quit\n");
    until("the terminal is as it was found", || shown(&view).contains("^[[?4u"));
}

#[test]
fn the_marks_of_a_shell_reach_into_history_and_the_keys_open_an_output_and_a_prompt() {
    let session = Session::new("marks");
    fs::create_dir_all(&session.0).unwrap();
    let keys = session.0.join(".keys");
    assert!(
        Command::new("cp").arg("-R").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/keys")).arg(&keys).ended().success()
    );
    // A program that marks as a shell does: two commands (the first with more output than the
    // screen has rows, and a line that wraps), then a prompt.
    let shell = "m() { printf '\\033]133;%s\\007' \"$1\"; }; \
        m A; printf '$ '; m B; echo first; m C; seq 101 112; printf '\\033[32ma-long-line-\\033[mthat-wraps-in-twelve\\n'; m 'D;0'; \
        m A; printf '$ '; m B; echo second; m C; echo alpha; echo beta; m 'D;1'; m A; printf '$ '; m B; sleep 600";
    let mut start = session.fux();
    start.env("COLUMNS", "12").env("LINES", "5").args(["start", "sh", "--", "sh", "-c", shell]);
    let pane = session.started(&mut start);
    until("the marks are there", || read(&pane.join("marks")).lines().count() == 10);
    let marks = read(&pane.join("marks"));
    let (first, last) =
        ("0 0 prompt\n0 2 command\n1 0 output\n14 0 end 0\n14 0 prompt\n", "17 0 end 1\n17 0 prompt\n17 2 command\n");
    assert!(marks.starts_with(first) && marks.ends_with(last), "{marks}");
    // One file says how the screen's rows are lines of the pane's text: the number of the line
    // its first row is of (the wrapped one, 13 lines in), then the rows that go on from the row
    // above (the first, from history). No other file says either.
    // (Waited for: `marks` is written before it in a round, and was read a moment ago.)
    until_or(
        "`main/lines` has the number of the first row's line, then the rows that go on",
        || read(&pane.join("main/lines")),
        || read(&pane.join("main/lines")) == "13\n0\n",
    );
    assert!(!pane.join("top").exists() && !pane.join("wraps").exists());
    // An editor for the test: it is called `vim`, so it is given a line number; it notes that
    // and copies the file it was to open. (The copy has its name only when it is whole, and the
    // note is written before it: a result that is there is all there, and of this key.)
    let out = session.0.join(".out");
    let fake = |words: &str| {
        format!(
            "#!/bin/sh\nfor a; do f=$a; done\npwd -P > \"$OUT.in\"\necho \"{words}\" > \"$OUT.at\"\ncp \"$f\" \"$OUT.new\" && mv \"$OUT.new\" \"$OUT\"\n"
        )
    };
    fs::write(session.root().join("vim"), fake("$1")).unwrap();
    Command::new("chmod").arg("+x").arg(session.root().join("vim")).ended();
    let clear = || {
        let _ = fs::remove_file(&out);
        let _ = fs::remove_file(session.0.join(".out.at"));
    };
    let key_on = |name: &str, pane: &Path| {
        clear();
        let mut script = session.key(&keys, &format!("C-b.d/{name}"), "main", Some(pane));
        assert!(script.env("EDITOR", session.root().join("vim")).env("OUT", &out).ended().success());
        until("the editor was given the file", || out.exists() && session.0.join(".out.at").exists());
        (read(&out), read(&session.0.join(".out.at")).trim().trim_start_matches('+').parse::<usize>().unwrap())
    };
    let key = |name: &str| key_on(name, &pane);
    // The last command's output, and nothing else.
    assert_eq!(key("o"), ("alpha\nbeta\n".to_string(), 1));
    // What the keys make in the session meanwhile is scratch, each a `.text.XXXXXX` of its own: an
    // `awk` of the test's notes the session's names each time a key runs it.
    let (shim, notes) = (session.root().join("shim"), session.root().join("notes"));
    let awk = String::from_utf8(Command::new("sh").args(["-c", "command -v awk"]).run().stdout).unwrap();
    let noting = format!("#!/bin/sh\nls -a \"$NOTED\" >> \"$NOTES\"\nexec {} \"$@\"\n", awk.trim());
    key_script(&shim, "awk", &noting);
    for name in ["o", "["] {
        clear();
        let mut script = session.key(&keys, &format!("C-b.d/{name}"), "main", Some(&pane));
        let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
        script.env("PATH", format!("{}:{bin}:{}", shim.display(), std::env::var("PATH").unwrap()));
        script.env("NOTED", &session.0).env("NOTES", &notes).env("EDITOR", session.root().join("vim")).env("OUT", &out);
        assert!(script.ended().success());
        until("the editor was given the file", || out.exists());
    }
    let noted = read(&notes);
    let scratch: Vec<_> = noted.lines().filter(|name| name.starts_with(".text.")).collect();
    assert!(!scratch.is_empty() && scratch.iter().all(|name| name.len() == ".text.XXXXXX".len()), "{scratch:?}");
    // The whole text, at the prompt before this one (where the last command was typed); its first
    // command's output is whole, the wrapped line one line, though most of it is in history.
    let (text, line) = key("[");
    assert_eq!(text.lines().nth(line - 1), Some("$ second"), "{text}");
    assert!(
        text.starts_with("$ first\n101\n")
            && text.contains("\n112\na-long-line-that-wraps-in-twelve\n$ second\nalpha\n"),
        "{text}"
    );
    // The editor's pane was started from where the viewer was started, not from the folder of the
    // key's script, which is gone by now.
    assert_eq!(read(&session.0.join(".out.in")), format!("{}\n", session.root().join("home").display()));
    // A shell that marks no prompt: its text in the editor opens at the text's end.
    let plain = session.start("plain", &["sh", "-c", "echo one; echo two; exec sleep 600"]);
    until("the plain shell has written", || read(&plain.join("shown/screen")).contains("two"));
    let (text, line) = key_on("[", &plain);
    assert_eq!((text.lines().count(), text.lines().last()), (line, Some("two")));
    assert_eq!(fs::read_dir(session.0.join(".view.tests0")).unwrap().count(), 1, "a key's folder was left");
    // A command that prints nothing has no output to open, and the key says so; one whose
    // output does not end its line has that output, every character of it whole, without the
    // prompt that follows on the line. (And the editor is run as `.editor` in the keys' directory says.)
    let quiet = "m() { printf '\\033]133;%s\\007' \"$1\"; }; \
        m A; printf '$ '; m B; echo printf; m C; printf 'e\\314\\201\\347\\225\\214'; m 'D;0'; \
        m A; printf '$ '; m B; until [ -e \"$PANE/.go\" ]; do sleep 0.05; done; echo true; m C; m 'D;0'; m A; printf '$ '; m B; sleep 600";
    let pane = session.start("quiet", &["sh", "-c", quiet]);
    until("the first command is done", || read(&pane.join("marks")).lines().count() == 6);
    let run_in = |name: &str, pane: &Path, edit: String| {
        editor(&keys, &edit);
        let mut script = session.key(&keys, &format!("C-b.d/{name}"), "main", Some(pane));
        String::from_utf8(script.env("OUT", &out).run().stdout).unwrap()
    };
    let run = |name: &str| run_in(name, &pane, format!("{} \"line-$2\" \"$1\"", session.root().join("vim").display()));
    clear();
    // (The editor's tab is shown: `.edit` says so to the viewer.)
    assert!(run("o").starts_with("pane "));
    until("the editor was given the output", || read(&out) == "e\u{301}界\n");
    assert_eq!(read(&session.0.join(".out.at")), "line-1\n");
    fs::write(pane.join(".go"), "").unwrap();
    until("the second command is done", || read(&pane.join("marks")).lines().count() == 10);
    assert_eq!(run("o"), "nothing of the last command's output is here (it printed none, or the screen was cleared)\n");
    // An editor still open when its pane is hung up: the file it was given is a
    // dot-named one of the session, not in its pane's folder, and is removed when the pane's end
    // hangs the editor up.
    assert!(run_in("[", &pane, "echo ed''iting; tail -f \"$1\"".into()).starts_with("pane "));
    let editor = || {
        let panes = fs::read_dir(session.0.join("main")).unwrap().flatten();
        panes.map(|pane| pane.path()).find(|pane| read(&pane.join("shown/screen")).contains("editing"))
    };
    until("the editor has its file", || editor().is_some());
    let closing = editor().unwrap();
    assert!(!closing.join("text").exists(), "the text is in the editor's pane");
    assert_eq!(run_in("x/y", &closing, String::new()), "");
    let left =
        || format!(": {:?}", fs::read_dir(&session.0).unwrap().flatten().map(|f| f.file_name()).collect::<Vec<_>>());
    until_or("the pane and its file are gone", left, || {
        !closing.exists()
            && fs::read_dir(&session.0).unwrap().flatten().all(|file| {
                let name = file.file_name().to_string_lossy().into_owned();
                !name.starts_with(".text.") && !name.starts_with(".closed.")
            })
    });
}

#[test]
fn a_shell_that_ends_with_127_closes_its_pane_and_a_command_that_cannot_be_run_stays_to_be_read() {
    // `.shell`'s "it could not be run" is for a program that could not be started. A shell that
    // was started and ends with the status of its last command (127 after a mistyped one) has
    // run: its pane closes as after any other exit.
    let session = Session::new("could");
    fs::create_dir_all(&session.0).unwrap();
    let wrapper = concat!(env!("CARGO_MANIFEST_DIR"), "/keys/.shell");
    fs::write(session.0.join(".sh127"), "#!/bin/sh\nexit 127\n").unwrap();
    assert!(Command::new("chmod").arg("+x").arg(session.0.join(".sh127")).ended().success());
    // (`.shell` is told the session, where it finds its pane's folder when the shell has ended.)
    let here = session.0.to_str().unwrap();
    let mut start = session.fux();
    start.env("SHELL", session.0.join(".sh127")).args(["start", "ran", "--", wrapper, here]);
    let ran = session.started(&mut start);
    let seen = || format!(": its screen is {:?}", read(&ran.join("shown/screen")).trim());
    until_or("the pane of a shell that ended with 127 is gone", seen, || !ran.exists());
    // A command that is not there could not be run: that is said, and stays until Enter.
    let none = session.start("none", &[wrapper, here, "/no/such/program"]);
    until("it says that it could not be run", || {
        read(&none.join("shown/screen")).contains("it could not be run: Enter")
    });
    send(&none.join("in"), "\r");
    until("Enter closed the pane", || !none.exists());
    // A pane that was given another name while its shell ran closes all the same: which folder is
    // its own is asked when the shell has ended, not noted when it began.
    let moved = session.start("moved", &[wrapper, here, "sh", "-c", "echo r''eady; read x"]);
    until("the shell runs", || read(&moved.join("shown/screen")).contains("ready"));
    let renamed = session.0.join("main/renamed");
    fs::rename(&moved, &renamed).unwrap();
    send(&renamed.join("in"), "\r");
    until("the pane that was renamed is gone", || !renamed.exists());
}

#[test]
fn a_key_the_viewer_took_is_its_own_to_its_release_and_a_release_follows_its_press() {
    // As the test before: the viewer in a pane of an outer session whose terminal is said to
    // take every flag of the kitty keyboard protocol.
    let (outer, inner) = (Session::new("router"), Session::new("rinner"));
    let keys = inner.0.join(".keys");
    // The prefix's script gives the keys to the pane that has them not: `plain`, or else `asks`.
    let toggles = "#!/bin/sh\n[ \"$(basename \"$(readlink pane)\")\" = plain ] && echo pane asks || echo pane plain\n";
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("C-b"), toggles).unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-b")).ended();
    fs::create_dir_all(&outer.0).unwrap();
    let raw = "stty raw -echo; exec cat -vt";
    let plain = inner.start("plain", &["sh", "-c", raw]);
    let view = outer.start("view", &viewer(&inner, &keys));
    // A program asks for escape codes told apart, presses and releases, and every key as a code.
    let asking = "stty raw -echo; printf '\\033[>11u\\033[?u'; exec cat -vt";
    let asks = inner.start("asks", &["sh", "-c", asking]);
    let shown = |pane: &Path| read(&pane.join("shown/screen")).replace('\n', "");
    until("it is told they are in force", || shown(&asks) == "^[[?11u" && fact(&asks, "modes") == "keys11");
    send(&view_fifo(&inner.0), "pane asks\n");
    until("the viewer asked its terminal for them", || fact(&view, "modes").contains("keys11"));
    // A key typed: its press and its release reach the program. One held down stays down for now.
    send(&view.join("in"), "\x1b[97;1:1u\x1b[97;1:3u\x1b[120;1:1u");
    until("the keys arrive", || shown(&asks) == "^[[?11u^[[97;1:1u^[[97;1:3u^[[120;1:1u");
    // Ctrl goes down (a terminal that tells of every key tells of that too: the pane has the keys
    // and gets it), then the prefix, held and let go, whose script gives the keys to the other
    // pane: the prefix's repeat and release go nowhere. The keys left the first pane with two of its
    // keys down: it is told there that they are let go, at once (this terminal, asked for no flags
    // now, would never tell of it). What the terminal still tells of those keys reaches no pane, nor
    // does a release of a key nobody pressed. What is typed here arrives here.
    send(&view.join("in"), "\x1b[57442;5:1u\x1b[98;5:1u\x1b[98;5:2u\x1b[98;5:3u\x1b[57442;1:3u");
    until("the terminal is asked for no flags", || !fact(&view, "modes").contains("keys"));
    let held = "^[[?11u^[[97;1:1u^[[97;1:3u^[[120;1:1u^[[57442;5:1u^[[120;1:3u^[[57442;1:3u";
    until("the first pane's keys are let go there", || shown(&asks) == held);
    send(&view.join("in"), "\x1b[120;1:2u\x1b[120;1:3u\x1b[121;1:3uz");
    until("the plain pane has what was typed there", || shown(&plain) == "z");
    assert_eq!(shown(&asks), held);
    // The prefix again: the first pane has the keys, and `b` typed there goes down and up.
    send(&view.join("in"), "\x1b[98;5:1u");
    until("the first pane has the keys", || fact(&view, "modes").contains("keys11"));
    send(&view.join("in"), "\x1b[98;5:3u\x1b[98;1:1u\x1b[98;1:3u");
    until("b went down and up", || shown(&asks) == format!("{held}^[[98;1:1u^[[98;1:3u"));
    // Only a press makes a key someone's: a repeat with no press goes nowhere, and so does the
    // release after it. A sign sent as itself when pressed and as a sequence when let go (the
    // number of its key, then its own) is one key.
    send(&view.join("in"), "\x1b[119;1:2u\x1b[119;1:3u!\x1b[49:33;2:3u");
    let held = format!("{held}^[[98;1:1u^[[98;1:3u!^[[49:33;2:3u");
    until("the sign went down and up", || shown(&asks) == held);
    // The viewer leaves with a key down in the pane: the pane is told that it is let go. Text
    // with no key (number 0) was passed on before it, and is no key that is let go.
    send(&view.join("in"), "\x1b[0;;229u\x1b[99;1:1u");
    let held = format!("{held}^[[0;;229u");
    until("c is down", || shown(&asks) == format!("{held}^[[99;1:1u"));
    send(&view_fifo(&inner.0), "quit\n");
    until("c is let go", || shown(&asks) == format!("{held}^[[99;1:1u^[[99;1:3u"));
    assert_eq!(shown(&plain), "z");
}

#[test]
fn keys_typed_after_the_key_that_leaves_are_not_typed_into_the_pane() {
    // The key to leave and a letter after it, in one read. The key's script stops the viewer,
    // says `quit` and ends, and the viewer goes on a moment later: it finds its script ended and
    // `quit` said at once. It leaves, and the letter is nobody's.
    let (outer, inner) = (Session::new("qouter"), Session::new("qinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let leaves = "#!/bin/sh\nkill -STOP $PPID\n(sleep 0.3; kill -CONT $PPID) > /dev/null 2>&1 &\necho quit\n";
    fs::write(keys.join("C-q"), leaves).unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-q")).ended();
    let one = inner.start("one", &["cat"]);
    send(&one.join("in"), "shown\n");
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the pane is shown", || read(&view.join("shown/screen")).contains("shown\nshown"));
    send(&view.join("in"), "\x11Z");
    until("the viewer has left", || fact(&view, "state").starts_with("exited"));
    send(&one.join("in"), "END\n");
    // (What was typed is echoed, and `cat` says it again a moment later: both are waited for.)
    until("the pane has what was typed", || read(&one.join("shown/screen")).contains("END\nEND\n"));
    assert_eq!(read(&one.join("shown/screen")).trim_end(), "shown\nshown\nEND\nEND");
}

#[test]
fn a_clipboard_set_while_a_workspace_with_no_pane_was_shown_is_not_sent_on_the_way_back() {
    // A pane that copies each word typed to it (OSC 52), shown by a viewer whose keys have no
    // `.empty`: a workspace with no pane stays empty.
    let (outer, inner) = (Session::new("bouter"), Session::new("binner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    fs::create_dir_all(inner.0.join("other")).unwrap();
    // (A word that begins with `-` is only printed.)
    let copies = "stty -echo; echo ready; while read -r word; do case $word in -*) echo \"$word\" ;; \
        *) printf '\\033]52;c;%s\\007did %s\\n' \"$word\" \"$word\" ;; esac; done";
    let pane = inner.start("a", &["sh", "-c", copies]);
    let view = outer.start("view", &viewer(&inner, &keys));
    let (screen, sent) = (|| read(&view.join("shown/screen")), || read(&view.join("clipboard")));
    // What the pane copies while it has the keys reaches the viewer's own terminal.
    until("the viewer has looked at the pane", || screen().contains("ready"));
    send(&pane.join("in"), "b25l\n");
    until("the first copy is passed on", || sent() == "one");
    // What it copies while the viewer shows a workspace with no pane is old when the viewer
    // comes back: it is not sent.
    let ctl = view_fifo(&inner.0);
    send(&ctl, "workspace other\n");
    until("the workspace with no pane is shown", || screen().contains("no panes in other"));
    send(&pane.join("in"), "dHdv\n");
    until("the pane copied again", || read(&pane.join("clipboard")) == "two");
    send(&ctl, "workspace main\n");
    until("the pane is shown again", || screen().contains("did dHdv"));
    // (`clipboard` is written after the screen: a round that is over, after the one that drew the pane.)
    send(&pane.join("in"), "-back\n");
    until("the viewer drew after that", || of_one_round(&view, screen).is_some_and(|screen| screen.contains("-back")));
    assert_eq!(sent(), "one", "a clipboard set while another workspace was shown was sent on the way back");
    send(&pane.join("in"), "dGhyZWU=\n");
    until("the next copy is passed on", || sent() == "three");
}

#[test]
fn a_fifo_where_a_named_pane_would_be_is_refused_at_once() {
    // A FIFO nobody reads or writes, under a pane's name: it is no directory to start a pane
    // in, and the start says so without waiting for its other end.
    let session = Session::new("fifoname");
    fs::create_dir_all(session.0.join("main")).unwrap();
    assert!(Command::new("mkfifo").arg(session.0.join("main/p")).ended().success());
    let refused = session.fux().args(["start", "p", "--", "sleep", "600"]).run();
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && said.contains("main/p: the name is taken"), "{refused:?}");
    // (Nothing of fux's is a FIFO there: the test takes its own away.)
    fs::remove_file(session.0.join("main/p")).unwrap();
}

#[test]
fn a_fifo_where_a_workspace_would_be_is_refused_at_once() {
    // A FIFO nobody reads or writes, under a workspace's name: it is no folder of panes, and
    // `fux start` says so without waiting for its other end.
    let session = Session::new("fifoworkspace");
    fs::create_dir_all(&session.0).unwrap();
    assert!(Command::new("mkfifo").arg(session.0.join("main")).ended().success());
    let refused = session.fux().args(["start", "p", "--", "true"]).run();
    let said = String::from_utf8_lossy(&refused.stderr);
    let named = said.starts_with(&format!("fux: {}: ", session.0.join("main").display()));
    assert!(!refused.status.success() && named, "{refused:?}");
    fs::remove_file(session.0.join("main")).unwrap();
}

#[test]
fn a_link_where_a_file_is_written_anew_is_not_written_through() {
    // Links where the holder makes its files anew: where `state` and `title` are put together,
    // and under the title's own name. Each leads to a file that is none of the pane's.
    // The holder writes none of them: what it writes is its own file, made anew.
    let session = Session::new("nolink");
    let draws = "trap '' HUP; echo r''eady; read x; printf '\\033]0;drawn\\007'; sleep 600";
    let pane = session.start("p", &["sh", "-c", draws]);
    until("the program is there", || read(&pane.join("shown/screen")).contains("ready"));
    let kept = |name: &str| session.root().join(name);
    for (link, file) in [(".state.new", "state-kept"), ("title", "title-kept"), (".title.new", "new-kept")] {
        fs::write(kept(file), "not the pane's\n").unwrap();
        std::os::unix::fs::symlink(kept(file), pane.join(link)).unwrap();
    }
    send(&pane.join("in"), "\n");
    until("the title is written", || fact(&pane, "title") == "drawn");
    send(&pane.join("ctl"), "kill\n");
    until("the program is hung up", || fact(&pane, "state") == "hungup");
    for file in ["state-kept", "title-kept", "new-kept"] {
        assert_eq!(read(&kept(file)), "not the pane's\n", "{file} was written through a link");
    }
    let is_file = |name: &str| fs::symlink_metadata(pane.join(name)).is_ok_and(|file| file.is_file());
    assert!(is_file("state") && is_file("title"), "a link was given the file's name");
    // A file that cannot be given its name (here a folder has it) does not stay under the name it
    // was put together under: the round fails, and nothing is left of it.
    let titled = session.start("t", &["sh", "-c", "read x; printf '\\033]0;a title\\007'; sleep 600"]);
    fs::create_dir(titled.join("title")).unwrap();
    fs::write(titled.join("title/kept"), "").unwrap();
    send(&titled.join("in"), "\n");
    until("the round has failed", || read(&titled.join("log")).contains("cannot write the pane's files"));
    let left: Vec<_> = fs::read_dir(&titled).unwrap().flatten().map(|file| file.file_name()).collect();
    assert!(!left.iter().any(|name| name.to_string_lossy().ends_with(".new")), "{left:?}");
    // The name a file is put together under starts with a dot, in whichever folder the file is: a
    // folder of that name stops the file being written, and one of the name without the dot does not.
    for (folder, stops) in [("main/screen.new", false), ("main/.screen.new", true)] {
        let pane =
            session.start(if stops { "stopped" } else { "written" }, &["sh", "-c", "read x; echo shown; sleep 600"]);
        fs::create_dir(pane.join(folder)).unwrap();
        send(&pane.join("in"), "\n");
        until("the round is over", || {
            read(&pane.join("main/screen")).contains("shown") != stops
                && read(&pane.join("log")).contains("cannot write the pane's files") == stops
        });
        // (The test's own folder goes: it is no name of the pane's.)
        fs::remove_dir(pane.join(folder)).unwrap();
    }
}

#[test]
fn a_line_of_ctl_is_measured_in_the_bytes_that_were_written() {
    // 507 bytes that are no text (each would be three as text) are a line under the bound of
    // 1,280: the notice is taken, whatever its bytes are shown as.
    let session = Session::new("ctlbytes");
    let pane = session.start("p", &["sleep", "600"]);
    send(&pane.join("ctl"), [&b"notify "[..], &[0xff; 500], b"\n"].concat());
    until("the line is taken or refused", || !fact(&pane, "notice").is_empty() || !read(&pane.join("log")).is_empty());
    assert!(fact(&pane, "notice").starts_with("1 \u{fffd}"), "{}", read(&pane.join("log")));
    // A line of 1,280 bytes (its end not counted) is under it too; one over it is dropped whole,
    // however it arrives, and the next one is taken.
    let line = |bytes: usize| [&b"notify "[..], &vec![b'x'; bytes - 7], b"\n"].concat();
    send(&pane.join("ctl"), line(1280));
    until("the line is taken", || fact(&pane, "notice").starts_with("2 xxx"));
    send(&pane.join("ctl"), [line(1281), b"notify next\n".to_vec()].concat());
    until("the next line is taken", || fact(&pane, "notice") == "3 next");
    assert_eq!(read(&pane.join("log")), "ctl: a line over 1280 bytes was dropped\n");
}

#[test]
fn the_viewer_writes_to_a_fifo_under_a_panes_name_and_to_nothing_a_link_there_leads_to() {
    // A pane's folder that another than a holder wrote: under `in` and under `ctl` a link, each to a
    // FIFO that is none of the pane's (the test reads it). The viewer shows the pane, asks it nothing
    // and types nothing into it: what a link leads to is not written, and a pane with no FIFO under
    // `in` is not read.
    let (outer, inner) = (Session::new("wlouter"), Session::new("wlinner"));
    let (keys, pane) = (inner.0.join(".keys"), inner.0.join("main/linked"));
    fs::create_dir_all(&keys).unwrap();
    fs::create_dir_all(&pane).unwrap();
    // (A folder is a pane, and a tab, by its `run`: anyone may write one.)
    fs::write(pane.join("run"), "0123456789abcdef0123456789abcdef\n").unwrap();
    let kept = [("in", inner.0.join(".typed-kept")), ("ctl", inner.0.join(".asked-kept"))];
    assert!(Command::new("mkfifo").args(kept.iter().map(|(_, fifo)| fifo)).ended().success());
    for (name, fifo) in &kept {
        std::os::unix::fs::symlink(fifo, pane.join(name)).unwrap();
    }
    let readers = kept.each_ref().map(|(_, fifo)| fuxix::open(fifo, false).unwrap());
    let view = outer.start("view", &viewer(&inner, &keys));
    let screen = || read(&view.join("shown/screen"));
    let got = std::cell::Cell::new(0);
    let written = || {
        let mut bytes = [0; 4096];
        readers.iter().for_each(|mut fifo| got.set(got.get() + fifo.read(&mut bytes).unwrap_or(0)));
        got.get() > 0
    };
    until("the viewer shows the workspace", || fact(&view, "modes").contains("paste") || !screen().trim().is_empty());
    send(&view.join("in"), "typed\r");
    until("the viewer says what became of the keys", || written() || screen().contains("what you typed"));
    assert!(!written(), "the viewer wrote {} bytes through the links", got.get());
    assert!(screen().contains("linked") && screen().contains("what you typed"), "{}", screen());
    // A file under the two names, and no link: it is not written either, and the viewer says what
    // is wrong with it.
    for (name, _) in &kept {
        fs::remove_file(pane.join(name)).unwrap();
        fs::write(pane.join(name), "not the pane's\n").unwrap();
    }
    send(&view.join("in"), "typed again\r");
    until("the viewer says that it is no FIFO", || screen().contains("linked: its `in` is no FIFO"));
    assert!(["in", "ctl"].iter().all(|name| read(&pane.join(name)) == "not the pane's\n"), "a file was written");
}

#[test]
fn the_viewer_knows_a_pane_by_its_folder_and_asks_no_status_who_its_program_is() {
    // A pane's folder that no holder made, as the picture of a pane kept on another machine is: a
    // `run` of its own, no `status`, and so no program's number; FIFOs under `in` and `ctl`, which the test reads; a
    // `modes` that asks to be told of keys let go. The viewer asks it to take its tile's size, and
    // a key's release follows its press there.
    let (outer, inner) = (Session::new("idouter"), Session::new("idinner"));
    let (keys, pane) = (inner.0.join(".keys"), inner.0.join("main/made"));
    fs::create_dir_all(&keys).unwrap();
    fs::create_dir_all(&outer.0).unwrap();
    // (Made beside the workspace's panes under a name that is no pane's, and then given the name.)
    let make = |count: u8| {
        let new = inner.0.join(format!("main/.made.{count}"));
        fs::create_dir_all(new.join("main")).unwrap();
        std::os::unix::fs::symlink("main", new.join("shown")).unwrap();
        let screen = format!("made {count}\n");
        let run = format!("{count:032x}\n");
        for (name, text) in [("modes", "keys11\n"), ("run", &run), ("main/screen.styled", screen.as_str())] {
            fs::write(new.join(name), text).unwrap();
        }
        assert!(Command::new("mkfifo").arg(new.join("in")).arg(new.join("ctl")).ended().success());
        let fifos = (fuxix::open(new.join("in"), false).unwrap(), fuxix::open(new.join("ctl"), false).unwrap());
        let _ = fs::rename(&pane, inner.0.join(format!("main/.was.{count}")));
        fs::rename(&new, &pane).unwrap();
        (fifos.0, fifos.1, RefCell::new(String::new()))
    };
    // All that was written to a FIFO so far.
    let got = |mut fifo: &fs::File, all: &RefCell<String>| {
        let mut bytes = [0; 4096];
        while let Ok(n @ 1..) = fifo.read(&mut bytes) {
            all.borrow_mut().push_str(&String::from_utf8_lossy(&bytes[..n]));
        }
        all.borrow().clone()
    };
    let (typed, asked, all) = make(1);
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the viewer asks its terminal for the keys the pane asks", || fact(&view, "modes").contains("keys11"));
    until("the pane is asked to take its tile's size", || got(&asked, &all).starts_with("resize 80 24\n"));
    until("its screen is drawn", || read(&view.join("shown/screen")).starts_with("made 1\n"));
    let key = |letter: u8, kind: u8| format!("\x1b[{letter};1:{kind}u");
    let all = RefCell::new(String::new());
    send(&view.join("in"), key(97, 1) + &key(97, 3));
    until("the key's release follows its press", || got(&typed, &all) == key(97, 1) + &key(97, 3));
    // Another folder under the pane's name is another pane: it is asked its size as the first was
    // (no number in a `status` tells the two apart: the folders do), and the release of a key that
    // went down in the folder before is nothing to it.
    send(&view.join("in"), key(98, 1));
    until("the next key is down", || got(&typed, &all).ends_with(&key(98, 1)));
    let (typed, asked, all) = make(2);
    // (It is told the terminal's colours too: none were answered.)
    until("the new folder is asked its size", || got(&asked, &all).contains("resize 80 24\n"));
    // And what is drawn is the new folder's own screen: what was read of the one before is not its
    // (neither has a `generation` to say that its files are others).
    until("the new folder's screen is drawn", || read(&view.join("shown/screen")).starts_with("made 2\n"));
    let all = RefCell::new(String::new());
    send(&view.join("in"), key(98, 3) + &key(99, 1) + &key(99, 3));
    until("a key after it is the new pane's", || got(&typed, &all).ends_with(&key(99, 3)));
    assert_eq!(got(&typed, &all), key(99, 1) + &key(99, 3));
}

#[test]
fn the_windows_focus_is_not_told_to_a_program_that_asks_no_more() {
    // A program that asked to be told of the focus (mode 1004) and was told it has the keys. It
    // stops asking while the viewer is stopped, and the terminal says in that time that its window
    // lost the focus: the viewer, going on, reads that before it draws, and tells the program nothing.
    let (outer, inner) = (Session::new("focusout"), Session::new("focusin"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let asks_then_stops = "stty raw -echo; printf '\\033[?1004h'; until [ -e \"$PANE/.go\" ]; do sleep 0.05; done; printf '\\033[?1004l'; exec cat -vt";
    let one = inner.start("one", &["sh", "-c", asks_then_stops]);
    until("it asks", || fact(&one, "modes") == "focus");
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the viewer asks its terminal for the focus", || fact(&view, "modes").contains("focus"));
    std::thread::sleep(Duration::from_millis(500));
    let pid = fact(&view, "pid");
    assert!(Command::new("kill").args(["-STOP", &pid]).ended().success());
    fs::write(one.join(".go"), "").unwrap();
    until("it asks no more", || fact(&one, "modes").is_empty());
    send(&view.join("in"), "\x1b[O");
    std::thread::sleep(Duration::from_millis(300));
    assert!(Command::new("kill").args(["-CONT", &pid]).ended().success());
    // (Typed through the viewer: whatever it told the program came before.)
    send(&view.join("in"), "END");
    until("the pane has what was typed", || read(&one.join("shown/screen")).contains("END"));
    assert_eq!(read(&one.join("shown/screen")).trim_end(), "^[[IEND");
}

/// The command of a viewer of a session's `main`, with the keys of the directory named: for a pane
/// of another session, where this one is not the default one, and so is named by its path.
fn viewer(session: &Session, keys: &Path) -> Vec<String> {
    let main = session.0.join("main");
    vec![env!("CARGO_BIN_EXE_fux").into(), "view".into(), main.display().to_string(), keys.display().to_string()]
}

/// The FIFO of the one viewer of a session (`.view.XXXXXX/ctl`).
fn view_fifo(session: &Path) -> PathBuf {
    let files = fs::read_dir(session).unwrap().flatten().map(|entry| entry.path());
    let own = files.into_iter().find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".view."));
    own.unwrap().join("ctl")
}

#[test]
fn a_shell_named_by_nothing_is_no_shell_named() {
    // `SHELL=` (set, and empty) is as if it were not set: `/bin/sh`.
    let session = Session::new("noshell");
    let out = session.fux().env("SHELL", "").args(["start", "e"]).run();
    assert!(out.status.success(), "start with SHELL empty: {}", String::from_utf8_lossy(&out.stderr));
    assert!(command_of(&session.0.join("main/e")).starts_with("/bin/sh"));
}

#[test]
fn a_pane_is_born_before_its_program_is_started_and_a_start_that_failed_reads_as_lost() {
    // Birth: `main/`, `in`, `ctl`, `generation` 1, `holder`, `run`, then the program. So a program
    // that looks at once finds the pane it is in (`lib/here` looks so), its holder its parent.
    let session = Session::new("birth");
    let looks = "ls \"$PANE\" > \"$PANE/.first\"; cat \"$PANE/holder\" >> \"$PANE/.first\"; \
        echo \"parent $PPID\" >> \"$PANE/.first\"; exec sleep 600";
    let pane = session.start("p", &["sh", "-c", looks]);
    until("the program has looked", || read(&pane.join(".first")).contains("parent "));
    let (first, holder) = (read(&pane.join(".first")), fact(&pane, "holder"));
    let names: Vec<&str> = first.lines().collect();
    for name in ["ctl", "generation", "holder", "in", "log", "main", "run"] {
        assert!(names.contains(&name), "{name} was not there: {first}");
    }
    assert!(!names.contains(&"state") && first.ends_with(&format!("{holder}\nparent {holder}\n")), "{first}");
    assert_eq!(fact(&pane, "pid"), pid_of(&pane).to_string());
    // A program that cannot be started leaves a `run` with no `pid` and no `state`, and no FIFOs:
    // `fux wait` reads it as lost.
    let none = session.fux().args(["start", "none", "--", "/no/such/program"]).run();
    assert!(String::from_utf8_lossy(&none.stderr).contains("cannot start /no/such/program"), "{none:?}");
    let none = session.0.join("main/none");
    assert!(fux::run_of(&none).is_some() && none.join("holder").exists() && none.join("main").is_dir());
    for name in ["pid", "state", "in", "ctl"] {
        assert!(fs::symlink_metadata(none.join(name)).is_err(), "{name} is there");
    }
    let waited = session.fux().arg("wait").arg(&none).run();
    assert_eq!(String::from_utf8_lossy(&waited.stdout), "pid 0\nstate lost\n", "{waited:?}");
    // A folder with no valid `run` is no pane: `fux wait` refuses it, and waits on nothing.
    fs::create_dir_all(session.0.join("main/made")).unwrap();
    let refused = session.fux().arg("wait").arg(session.0.join("main/made")).run();
    assert!(refused.status.code() == Some(1) && refused.stdout.is_empty(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not a pane"), "{refused:?}");
}

#[test]
fn here_says_which_pane_a_program_is_in_and_believes_only_a_folder_a_holder_keeps() {
    let session = Session::new("here");
    let here = concat!(env!("CARGO_MANIFEST_DIR"), "/lib/here");
    let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    let (dir, out) = (session.0.display(), session.0.join(".out"));
    fs::create_dir_all(&out).unwrap();
    let said = |name: &str| read(&out.join(name));
    // In a pane's shell, in a shell that shell runs, and in a job of it in the background (the
    // session named, as it may be): the pane's folder.
    let pane = session.started(session.fux().env("PATH", &path).args(["start", "w/a", "--", "sh"]));
    let asks = format!(
        "'{here}' > '{0}/direct' 2>&1; sh -c '\"$0\" > \"$1/nested\" 2>&1' '{here}' '{0}'; '{here}' '{dir}' > '{0}/job' 2>&1 &\n",
        out.display()
    );
    send(&pane.join("in"), asks);
    until("the three have answered", || !said("job").is_empty() && !said("nested").is_empty());
    let folder = format!("{}\n", pane.display());
    assert_eq!((said("direct"), said("nested"), said("job")), (folder.clone(), folder.clone(), folder));
    // Outside a pane it fails, and says so. A `pid` is anyone's to write: a folder that names
    // the asker (here its parent, this test) and that no holder keeps is not believed.
    let outside = || session.command(here).arg(&session.0).env("PATH", &path).run();
    let none = outside();
    assert!(none.status.code() == Some(1) && none.stdout.is_empty(), "{none:?}");
    assert!(String::from_utf8_lossy(&none.stderr).contains("not in a pane of "), "{none:?}");
    // With no session given it asks `fux dir`, and says so where there is no `fux` to ask.
    let asks = Command::new(here).env("PATH", "/nowhere").run();
    assert!(
        asks.status.code() == Some(1) && String::from_utf8_lossy(&asks.stderr).starts_with("here: no session"),
        "{asks:?}"
    );
    fs::create_dir_all(session.0.join("w/made")).unwrap();
    fs::write(session.0.join("w/made/holder"), "1\n").unwrap();
    fs::write(session.0.join("w/made/pid"), format!("{}\n", std::process::id())).unwrap();
    let made = outside();
    assert!(made.status.code() == Some(1) && made.stdout.is_empty(), "{made:?}");
    // Two folders that are kept and name one process are no answer: both are named, and it fails.
    let other = session.start("w/b", &["sleep", "600"]);
    fs::write(other.join("pid"), read(&pane.join("pid"))).unwrap();
    send(&pane.join("in"), format!("'{here}' > '{0}/twice' 2>&1; echo $? > '{0}/code'\n", out.display()));
    until("it has answered", || !said("code").is_empty());
    let twice = said("twice");
    assert!(said("code") == "1\n" && twice.contains("more than one pane names process"), "{twice}");
    assert!(twice.contains(&format!("{}\n", pane.display())) && twice.contains(&format!("{}\n", other.display())));
}

#[test]
fn a_program_that_writes_its_cwd_as_soon_as_it_runs_keeps_it() {
    // The program writes where it is (`pwd` into its pane's `cwd`, as the README says a shell may) as
    // its first act, before its holder's first screen or after: the file is the program's to write
    // too, and the holder removes none it did not write.
    let session = Session::new("owncwd");
    let says = "pwd > \"$PANE/cwd.mine\" && mv \"$PANE/cwd.mine\" \"$PANE/cwd\"; echo s''aid; exec sleep 600";
    let pane = session.start("p", &["sh", "-c", says]);
    let here = format!("{}\n", std::env::current_dir().unwrap().display());
    until("the program has said where it is", || read(&pane.join("shown/screen")).contains("said"));
    assert_eq!((fact(&pane, "state").as_str(), read(&pane.join("cwd"))), ("", here));
}

#[test]
fn a_program_that_asked_for_its_size_in_band_is_told_it_after_a_resize_though_it_printed_nothing() {
    // It sets mode 2048, takes the size that answers that (80x24, in pixels 0 and 0: no cell is known), says on a
    // FIFO that it waits, and then reads the next reports, printing nothing: the size of a cell `ctl` told, then none,
    // then the largest.
    let session = Session::new("inband");
    let ready = session.root().join("ready");
    assert!(Command::new("mkfifo").arg(&ready).ended().success());
    // (Reports that come together are read together: a `head` may read past the bytes it prints, as macOS's does.)
    let reads = |reports: &[(u32, u32, u32, u32)]| {
        let reports: String = reports
            .iter()
            .map(|(rows, cols, w, h)| format!("\\033[48;{rows};{cols};{};{}t", rows * h, cols * w))
            .collect();
        let bytes = reports.len() - 3 * reports.matches("\\033").count(); // (`\\033` is one byte)
        format!("[ \"$(head -c {bytes})\" = \"$(printf '{reports}')\" ]")
    };
    let waits = format!(
        "stty raw -echo; printf '\\033[?2048h'; {}; ok=$?; : > \"$1\"; [ $ok = 0 ] || exit 1; {}",
        reads(&[(24, 80, 0, 0)]),
        reads(&[(12, 40, 9, 21), (10, 30, 0, 0), (500, 500, 131, 131)]),
    );
    let pane = session.start("p", &["sh", "-c", &waits, "sh", ready.to_str().unwrap()]);
    // (Opening the FIFO waits for the program to open it.)
    fs::read(&ready).unwrap();
    // (A resize with no cell says none is known any more; one with a sign or a 0 before a number is refused; a cell
    // is cut to what the pty's pixels hold, 65535 each way.)
    send(
        &pane.join("ctl"),
        "resize 40 12 9 21\nresize 30 10 +9 21\nresize 30 10 9 021\nresize 30 10\nresize 500 500 65535 65535\n",
    );
    let waited = session.fux().arg("wait").arg(&pane).run();
    assert!(String::from_utf8_lossy(&waited.stdout).contains("state exited 0"), "{waited:?}");
}

#[test]
fn a_program_that_asks_for_the_background_is_told_the_one_ctl_said() {
    // The program waits on a FIFO until the colours are told, then asks for the background and the theme.
    let session = Session::new("colours");
    let go = session.root().join("go");
    assert!(Command::new("mkfifo").arg(&go).ended().success());
    let asks = "stty raw -echo; read x < \"$1\"; printf '\\033]11;?\\033\\\\\\033[?996n'; \
        [ \"$(head -c 34)\" = \"$(printf '\\033]11;rgb:ffff/ffff/f0f0\\033\\\\\\033[?997;2n')\" ]";
    let pane = session.start("p", &["sh", "-c", asks, "sh", go.to_str().unwrap()]);
    let palette = " -".repeat(15);
    send(&pane.join("ctl"), format!("colours #000000 #fffff0 #102030{palette}\nnotify told\n"));
    // (`ctl`'s lines are taken in order: the notice says the colours were.)
    until("the colours are told", || fact(&pane, "notice") == "1 told");
    fs::write(&go, "\n").unwrap();
    let waited = session.fux().arg("wait").arg(&pane).run();
    assert!(String::from_utf8_lossy(&waited.stdout).contains("state exited 0"), "{waited:?}");
}

/// What a pane's program for the colour tests begins with: `upto END [show]` reads the answers to its
/// questions a byte at a time (into `r`) until they end with END, shown as `cat -v` shows them with
/// `show`; `da` is the device attributes' answer. It sets 2031 and says it did on the FIFO `$1`, then
/// asks the theme (`CSI ? 996 n`) until a viewer told it one, and shows it.
const COLOURED: &str = r#"stty raw -echo; da=$(printf '\033[?62;4;22c')
upto() { r=; while :; do c=$(dd bs=1 count=1 2>/dev/null); r=$r$c; [ -z "$2" ] || printf %s "$c" | cat -v
    case $r in *"$1") return;; esac; done; }
printf '\033[?2031h\033[c'; upto 22c; : > "$1"
while printf '\033[?996n\033[c'; upto 22c; [ "$r" = "$da" ]; do sleep 0.02; done; printf %s "$r" | cat -v
"#;

#[test]
fn a_viewer_tells_the_pane_it_shows_its_terminals_colours_and_their_turns_and_loses_no_key() {
    // The viewer's terminal is a pane of `outer` that is told colours (the first two and palette 1 of 18:
    // what it does not know it does not answer) before the viewer starts and asks it.
    let (outer, inner) = (Session::new("couter"), Session::new("cinner"));
    let keys = inner.0.join(".keys");
    // (Alt-PgDn, one key, runs its script.)
    key_script(&keys, "M-pgdn", "#!/bin/sh\nprintf alt-pgdn 1<>pane/in\n");
    let (go, ready) = (outer.root().join("go"), inner.root().join("ready"));
    assert!(Command::new("mkfifo").arg(&go).arg(&ready).ended().success());
    // The shown pane's program, once told the theme, shows the background and palette 1 and 2 it asks for (2
    // is not answered: DA1 ends it), what is typed up to a turn to dark, then palette 1 asked again.
    let asks = format!(
        r#"{COLOURED}printf '\033]11;?\033\\\033]4;1;?\033\\\033]4;2;?\033\\\033[c'; upto 22c show
upto '997;1n' show; printf '\033]4;1;?\033\\\033[c'; upto 22c show; exec cat -v"#
    );
    inner.start("one", &["sh", "-c", &asks, "sh", ready.to_str().unwrap()]);
    fs::read(&ready).unwrap();
    let viewer = viewer(&inner, &keys).join("' '");
    let view = outer.start("view", &["sh", "-c", &format!("read x < '{}'; exec '{viewer}'", go.display())]);
    let palette = " -".repeat(14);
    send(&view.join("ctl"), format!("colours #000000 #fffff0 - #102030{palette}\nnotify told\n"));
    until("the colours are told", || fact(&view, "notice") == "1 told");
    fs::write(&go, "\n").unwrap();
    let screen = || read(&inner.0.join("main/one/shown/screen")).replace('\n', "");
    let mut told =
        "^[[?997;2n^[[?62;4;22c^[]11;rgb:ffff/ffff/f0f0^[\\^[]4;1;rgb:1010/2020/3030^[\\^[[?62;4;22c".to_string();
    until("the pane is told the colours", || screen().contains(&told));
    // What the terminal sends, each in one write unless parted (300 ms between): answers (whenever they come,
    // however slowly), answers cut short (a control byte, Enter among them, and those after it are keys) or
    // malformed (dropped to their end), an Escape just before an answer or a report, Alt-], 997 that is no theme
    // and a burst of them.
    // Each key reaches the pane in order, and at once: not held for a probe (10 s), and no answer with it.
    let late = "\x1b[?62;22c\x1b]11;rgb:ffff/ffff/f0f0\x1b\\z";
    let burst = format!("{}v", "\x1b[?997;1n".repeat(50));
    let answer = "\x1b]11;rgb:ffff/ffff/ffff";
    for (sent, shown) in [
        (&["\x1b]10;rgb:0000/0000/0000\x1b\\x\x1b]11;rgb:ffff/ffff/f0f0\x07"][..], "x"),
        (&["\x1b]11;rgb:ff/\x1b[?62;22cy"], "y"),
        (&["\x1b]11;rgb:ffff/ffff/f0f0\x1b\\\x07"], "^G"),
        (&["\x1b]11;rgb:ffff/", "ffff/ffff\x1b\\a"], "a"),
        (&[&format!("{answer}\x1b"), "\\b"], "b"),
        (&[&format!("{answer}k\x07m")], "m"),
        (&[answer, "q\r"], "^M"),
        (&["\x1b]11;rgb:fffff/0/0\x07t"], "t"),
        (&["\x1b]11;rgba:ffff/ffff/ffff/junk\x07j"], "j"),
        (&[&format!("{answer}\x01n")], "^An"),
        (&["\x1b]11;rgba:0000/0000/0000/dddd\x1b\\r"], "r"),
        (&["\x1b]11;rgba:0000/", "0000/0000/dddd\x07s"], "s"),
        // (The one limit with keys in the old form: a pause before an answer's head is whole.)
        (&["\x1b]11", ";rgb:ffff/ffff/ffff\x1b\\"], "^[]11;rgb:ffff/ffff/ffff^[\\"),
        (&[&format!("\x1b{answer}\x1b\\q")], "^[q"),
        (&["\x1b\x1b[?62;22cd"], "^[d"),
        // (An ESC before what may be the cell's answer waits with it: Alt-PgDn, or Escape and the answer.)
        (&["\x1b\x1b[6", "~"], "alt-pgdn"),
        (&["\x1b\x1b[6", ";20;9t"], "^["),
        (&["\x1b]xy"], "^[]xy"),
        (&[late], "z"),
        (&["\x1b[?997;9nw"], "w"),
        (&[&burst], "v"),
    ] {
        let at = Instant::now();
        for (i, part) in sent.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
            send(&view.join("in"), part);
        }
        told.push_str(shown);
        until(&format!("{shown} is shown"), || screen().contains(&told));
        assert!(at.elapsed() < Duration::from_secs(5), "{shown} took {:?}", at.elapsed());
    }
    // A real turn: the viewer's terminal turns dark, and knows palette 1 no more, and says so; the pane hears
    // it from the viewer, which asks all its questions again and tells what this set answered, `-` for 1.
    send(&view.join("ctl"), format!("colours #ffffff #000000 - -{palette}\n"));
    told.push_str("^[[?997;1n^[[?62;4;22c");
    until("the pane is told the turn", || screen().contains(&told));
    assert_eq!(screen().trim_end(), told);
}

/// A viewer whose terminal is a pty of the test's own: what the viewer writes is kept (`written`), and what the
/// test writes to `master` is what the terminal sends. Its session's one pane runs `program`, and the viewer
/// shows it. The terminal is 80x24, and its window `pixels` wide and high (0 and 0: it does not say).
struct Fake {
    inner: Session,
    master: fs::File,
    written: Arc<Mutex<Vec<u8>>>,
    over: Arc<AtomicBool>,
    child: std::process::Child,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Fake {
    fn new(name: &str, program: &str, pixels: (u16, u16)) -> Fake {
        Fake::after(name, program, pixels, |_| {})
    }

    /// The same, with something done to the pane before the viewer starts.
    fn after(name: &str, program: &str, (xpixel, ypixel): (u16, u16), before: impl FnOnce(&Session)) -> Fake {
        use std::os::fd::AsFd;
        let inner = Session::new(name);
        let keys = inner.0.join(".keys");
        fs::create_dir_all(&keys).unwrap();
        inner.start("one", &["sh", "-c", program]);
        before(&inner);
        let (master, slave) = fuxix::pty(fuxix::Winsize { rows: 24, cols: 80, xpixel, ypixel }).unwrap();
        let args = viewer(&inner, &keys);
        let mut command = inner.command(&args[0]);
        command.args(&args[1..]).stdin(slave.try_clone().unwrap()).stdout(slave).stderr(Stdio::null());
        let child = command.spawn().unwrap();
        let (written, over) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let reader = {
            let (written, over, mut master) = (written.clone(), over.clone(), master.try_clone().unwrap());
            std::thread::spawn(move || {
                let mut buffer = [0u8; 4096];
                while !over.load(Ordering::Relaxed) {
                    let _ = fuxix::wait([(Some(master.as_fd()), fuxix::POLLIN)], 20);
                    if let Ok(n @ 1..) = master.read(&mut buffer) {
                        written.lock().unwrap().extend_from_slice(&buffer[..n]);
                    }
                }
            })
        };
        Fake { inner, master, written, over, child, reader: Some(reader) }
    }

    fn written(&self) -> String {
        String::from_utf8_lossy(&self.written.lock().unwrap()).into_owned()
    }

    fn screen(&self) -> String {
        read(&self.inner.0.join("main/one/shown/screen")).replace('\n', "")
    }

    /// The terminal sends these, 50 ms apart.
    fn send(&self, parts: &[&str]) {
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            // (A pty takes so much at a time, macOS's about 1 KiB: the rest when the viewer has read it.)
            let mut rest = part.as_bytes();
            while !rest.is_empty() {
                use std::os::fd::AsFd;
                let _ = fuxix::wait([(Some(self.master.as_fd()), fuxix::POLLOUT)], 1000);
                match (&self.master).write(rest) {
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Ok(0) => panic!("the terminal's pty took nothing"),
                    written => rest = &rest[written.unwrap()..],
                }
            }
        }
    }

    /// The viewer is told to quit, and has: the pane's screen then.
    fn quit(mut self) -> String {
        send(&view_fifo(&self.inner.0), "quit\n");
        assert!(self.child.wait().unwrap().success());
        self.over.store(true, Ordering::Relaxed);
        self.reader.take().unwrap().join().unwrap();
        self.screen().trim_end().to_string()
    }
}

#[test]
fn a_pane_is_told_the_cell_its_viewers_terminal_answers_and_none_when_it_answers_none() {
    let asked_of = |fake: &Fake| fake.written().matches("\x1b[16t\x1b[c").count();
    // The pane's program shows its size in-band (mode 2048) as it changes, and its pty's size (rows, columns,
    // pixels wide and high) when `w` is typed.
    let program = r#"stty raw -echo; printf '\033[?2048h'; while c=$(dd bs=1 count=1 2>/dev/null); do case $c in
        w) perl -e '$c = $^O eq "darwin" ? 0x40087468 : 0x5413; ioctl(STDIN, $c, $w = "\0" x 8) or die;
            print "=", join(",", unpack "S4", $w), "."';; *) printf %s "$c" | cat -v;; esac; done"#;
    let shown = |fake: &Fake, report: &str, winsize: &str| {
        until(&format!("the size is told: {report}"), || fake.screen().ends_with(report));
        fake.send(&["w"]);
        until(&format!("the pty's size is shown: {winsize}"), || fake.screen().ends_with(winsize));
    };
    // The terminal says its cell is 9x20 (`CSI 16 t`, before its device attributes), whatever the pixels its
    // window has (725x487): the pane is told the cell by the size. Its font changes (its pixels do, its cells do
    // not): it is asked again, once, and the pane is told the cell it says then.
    let fake = Fake::new("cell", program, (725, 487));
    let asked = || asked_of(&fake);
    until("the viewer asks", || asked() == 1);
    fake.send(&["\x1b[6;20;9t\x1b[?62;22c"]);
    shown(&fake, "^[[48;24;80;480;720t", "=24,80,720,480.");
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 24, cols: 80, xpixel: 885, ypixel: 530 }).unwrap();
    until("the viewer asks again", || asked() == 2);
    // (Until it answers, the pane has no cell: not the old one with the new size.)
    shown(&fake, "^[[48;24;80;0;0t", "=24,80,0,0.");
    fake.send(&["\x1b[6;22;11t\x1b[?62;22c"]);
    shown(&fake, "^[[48;24;80;528;880t", "=24,80,880,528.");
    assert_eq!(asked(), 2);
    // Its size changes, and again while the set asked then is out: that set's cell (13x30) is of a size the
    // terminal no longer has, and is not told; the pane has none until the set asked at the last size is answered.
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 26, cols: 90, xpixel: 995, ypixel: 575 }).unwrap();
    until("the viewer asks at 90x26", || asked() == 3);
    shown(&fake, "^[[48;26;90;0;0t", "=26,90,0,0.");
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 28, cols: 100, xpixel: 1105, ypixel: 620 }).unwrap();
    until("the pane is told 100x28", || fake.screen().ends_with("^[[48;28;100;0;0t"));
    fake.send(&["\x1b[6;30;13t\x1b[?62;22c"]);
    until("the viewer asks at 100x28", || asked() == 4);
    std::thread::sleep(Duration::from_millis(300));
    fake.send(&["\x1b[6;22;11t\x1b[?62;22c"]);
    shown(&fake, "^[[48;28;100;616;1100t", "=28,100,1100,616.");
    // A set asked at a size (a turn of the theme asks one), out as the size goes and comes back: its cell may be of
    // the size between (13x30), and is not told; the set asked after is.
    fake.send(&["\x1b[?997;2n"]);
    until("the viewer asks at the turn", || asked() == 5);
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 30, cols: 110, xpixel: 1215, ypixel: 665 }).unwrap();
    until("the pane is told 110x30", || fake.screen().ends_with("^[[48;30;110;0;0t"));
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 28, cols: 100, xpixel: 1105, ypixel: 620 }).unwrap();
    until("the pane is told 100x28 again", || fake.screen().ends_with("^[[48;28;100;0;0t"));
    fake.send(&["\x1b[6;30;13t\x1b[?62;22c"]);
    until("the viewer asks after the change", || asked() == 6);
    std::thread::sleep(Duration::from_millis(300));
    fake.send(&["\x1b[6;22;11t\x1b[?62;22c"]);
    shown(&fake, "^[[48;28;100;0;0t^[[48;28;100;616;1100t", "=28,100,1100,616.");
    let told = "=24,80,720,480.^[[48;24;80;0;0t=24,80,0,0.^[[48;24;80;528;880t=24,80,880,528.^[[48;26;90;0;0t\
        =26,90,0,0.^[[48;28;100;0;0t^[[48;28;100;616;1100t=28,100,1100,616.^[[48;30;110;0;0t^[[48;28;100;0;0t\
        ^[[48;28;100;616;1100t=28,100,1100,616.";
    assert!(fake.quit().ends_with(told));
    // Keys in the old form: an answer about the cell cut anywhere waits for its rest however long the pause and
    // however long it is (a key's sequence is cut at 1024 bytes; 1021 0s before its 20 are not), none of it keys,
    // and Ctrl-PgDn during a set, which begins as one, reaches the pane whole.
    let fake = Fake::new("cellsplit", program, (725, 487));
    until("the viewer asks", || asked_of(&fake) == 1);
    fake.send(&[&format!("\x1b[6;{}", "0".repeat(1021))]);
    std::thread::sleep(Duration::from_millis(300));
    fake.send(&["20"]);
    std::thread::sleep(Duration::from_millis(300));
    fake.send(&[";9t\x1b[?62;22c"]);
    shown(&fake, "^[[48;24;80;480;720t", "=24,80,720,480.");
    fuxix::set_winsize(&fake.master, fuxix::Winsize { rows: 24, cols: 80, xpixel: 885, ypixel: 530 }).unwrap();
    until("the viewer asks again", || asked_of(&fake) == 2);
    fake.send(&["\x1b[6;5~"]);
    until("Ctrl-PgDn is shown", || fake.screen().ends_with("^[[6;5~"));
    fake.send(&["\x1b[?62;22c"]);
    assert!(fake.quit().ends_with("^[[48;24;80;480;720t=24,80,720,480.^[[48;24;80;0;0t^[[6;5~"));
    // A terminal that answers no cell (only its device attributes), whatever pixels its window has: none.
    let fake = Fake::new("nocell", program, (725, 487));
    until("the viewer asks", || fake.written().contains("\x1b[16t\x1b[c"));
    fake.send(&["\x1b[?62;22c"]);
    shown(&fake, "^[[48;24;80;0;0t", "=24,80,0,0.");
    assert!(fake.quit().ends_with("^[[48;24;80;0;0t=24,80,0,0."));
    // A pane of the viewer's size that has another's cell is told the viewer's, none: it has none then.
    let fake = Fake::after("handoff", program, (725, 487), |session| {
        send(&session.0.join("main/one/ctl"), "resize 80 24 9 20\n");
        let screen = || read(&session.0.join("main/one/shown/screen")).replace('\n', "");
        until("the cell is told", || screen().ends_with("^[[48;24;80;480;720t"));
    });
    shown(&fake, "^[[48;24;80;480;720t^[[48;24;80;0;0t", "=24,80,0,0.");
    fake.quit();
}

#[test]
fn a_wide_character_the_terminals_edge_cuts_is_a_blank_whether_the_terminal_joins_or_not() {
    // A pane 100 columns wide in a terminal of 80, a flag on red's left half in the terminal's last column; at a
    // line typed, the flag again on blue, after a `B`.
    let flag = r"\360\237\207\272\360\237\207\270\033[m";
    let program = format!(
        r#"stty -echo; until [ "$(stty size)" = "24 100" ]; do sleep 0.05; done; printf '%79s\033[41m{flag}' A;
        read line; printf '\033[1;79HB\033[44m{flag}'; exec sleep 600"#
    );
    let fake = Fake::new("cutflag", &program, (0, 0));
    until("the pane is asked the terminal's size", || fake.written().contains("\x1b[m\x1b[2J"));
    send(&fake.inner.0.join("main/one/ctl"), "resize 100 24\n");
    // A column of the first row, as the frames drawn whole show it.
    let edge = |col: usize| {
        let written = fake.written();
        let mut term = fux_vt::Term::new(80, 24);
        term.feed(&written.as_bytes()[..written.rfind("\x1b[?2026l").map_or(0, |end| end + 8)]);
        term.shown().cell_at(0, col).map(|cell| (cell.text.to_string(), cell.style.bg))
    };
    let shown = |text: &str, bg| Some((text.to_string(), bg));
    until("the row is drawn", || edge(78) == shown("A", fux_vt::Color::Default));
    assert_eq!(edge(79), shown(" ", fux_vt::Color::Indexed(1)), "joining off");
    // (A terminal that joins as fux does: it is told so; then the flag is drawn again.)
    fake.send(&["\x1b[?2027;2$y"]);
    until("joining is on", || fake.written().contains("\x1b[?2027h"));
    fake.send(&["\r"]);
    until("the row is drawn again", || edge(78) == shown("B", fux_vt::Color::Default));
    assert_eq!(edge(79), shown(" ", fux_vt::Color::Indexed(4)), "joining on");
    fake.quit();
}

#[test]
fn a_terminal_of_no_rows_or_no_columns_asks_the_pane_no_size_and_its_next_size_is_asked() {
    let fake = Fake::new("zero", r"stty raw -echo; printf '\033[?2048h'; exec cat -v", (0, 0));
    until("the pane is told 80x24", || fake.screen().ends_with("^[[48;24;80;0;0t"));
    let cleared = || fake.written().matches("\x1b[2J").count();
    until("the first frame is drawn", || fake.written().contains("\x1b[m\x1b[2J"));
    for (rows, cols) in [(0, 80), (24, 0), (30, 90)] {
        let drawn = cleared();
        fuxix::set_winsize(&fake.master, fuxix::Winsize { rows, cols, xpixel: 0, ypixel: 0 }).unwrap();
        until(&format!("the viewer draws at {cols}x{rows}"), || cleared() > drawn);
    }
    until("the pane is told 90x30", || fake.screen().ends_with("^[[48;24;80;0;0t^[[48;30;90;0;0t"));
    assert!(!read(&fake.inner.0.join("main/one/log")).contains("resize"), "a resize was refused");
    fake.quit();
}

#[test]
fn a_viewer_whose_terminal_never_answers_its_device_attributes_holds_no_escape_and_asks_no_more_after_its_deadline() {
    // The pane's program is told of turns of the theme (2031), shows the first byte it reads, and asks its
    // background once it reads a second.
    let program = "stty raw -echo; printf '\\033[?2031h'; printf r''eady; dd bs=1 count=1 2>/dev/null | cat -v
        dd bs=1 count=1 >/dev/null 2>&1; printf '\\033]11;?\\033\\\\'; exec cat -v";
    let fake = Fake::new("dasilent", program, (0, 0));
    let asked = || fake.written().matches("\x1b]10;?").count();
    until("the viewer asks its terminal and the pane is ready", || asked() == 1 && fake.screen().contains("ready"));
    let since = Instant::now();
    // A lone Escape reaches the pane at once, not at the probe's deadline.
    fake.send(&["\x1b"]);
    until("the Escape is shown", || fake.screen().contains("ready^["));
    assert!(since.elapsed() < Duration::from_secs(5), "the Escape took {:?}", since.elapsed());
    // The set is answered light, and no more, and a turn comes while it is out. Past its deadline it is told as
    // far as it was answered, and the terminal is asked no more: not the turn, nor its late answer (dark) and
    // device attributes, nor a turn after.
    fake.send(&["\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?997;1n"]);
    until("the deadline is past", || since.elapsed() > Duration::from_millis(10_500));
    fake.send(&["\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[?62;22c\x1b[?997;2nx"]);
    until("the pane is told light", || fake.screen().ends_with("^[]11;rgb:ffff/ffff/ffff^[\\"));
    // (No pane asked for the kitty protocol's flag 1: the terminal is not asked which flags it put in force.)
    assert!(asked() == 1 && !fake.written().contains("\x1b[?u"));
    assert_eq!(fake.quit(), "ready^[^[]11;rgb:ffff/ffff/ffff^[\\");
}

#[test]
fn a_viewer_holds_no_key_behind_a_report_or_answer_cut_short_past_its_deadline() {
    // Keys in the old form; the terminal answers no device attributes.
    let fake = Fake::new("cutshort", "stty raw -echo; printf r''eady; exec cat -v", (0, 0));
    until("the pane is ready", || fake.screen().contains("ready"));
    // Enter inside a device attributes' answer cut short reaches the pane at once, alone: no byte of the answer.
    let since = Instant::now();
    fake.send(&["\x1b[?62;", "\r"]);
    until("Enter is shown", || fake.screen().contains("ready^M"));
    assert!(since.elapsed() < Duration::from_secs(5), "Enter took {:?}", since.elapsed());
    // (A letter typed after one is taken as its end, and dropped with it: the limit of a reply that lost bytes.)
    fake.send(&["\x1b[?62;", "qy"]);
    until("y is shown", || fake.screen().contains("ready^My"));
    // A whole colour with no end yet, then a lone ESC: at the deadline the colour is dropped and ESC is Escape.
    let since = Instant::now();
    fake.send(&["\x1b]11;rgb:ffff/ffff/ffff\x1b"]);
    until("the Escape is shown", || fake.screen().contains("ready^My^["));
    let took = since.elapsed();
    assert!(took > Duration::from_secs(9) && took < Duration::from_secs(12), "the Escape took {took:?}");
    // A report cut short with nothing after it is dropped at the deadline: what comes after is keys.
    fake.send(&["\x1b[?62;"]);
    std::thread::sleep(Duration::from_millis(10_500));
    fake.send(&["2cz"]);
    until("2cz is shown", || fake.screen().contains("ready^My^[2cz"));
    assert_eq!(fake.quit(), "ready^My^[2cz");
}

#[test]
fn bytes_that_come_after_the_deadline_of_what_a_viewer_held_are_never_its_rest() {
    // A key script shows a pane of its own until the test kills it, and then has the keys wait for it (2 s): the
    // bytes the terminal sends meanwhile, after the deadline of what the viewer held, are read with it at once.
    let script = r#"#!/bin/sh
s=$(readlink session); ui=$(mktemp -d "$s/.ui.XXXXXX") || exit 1
p=$(fux start "$ui/" -- sh -c 'echo shown''-p; exec cat') || exit 1
echo "show $p"; echo "$p" > "$s/.p"; fux wait "$p" > /dev/null; sleep 2; rm -rf "$ui"
"#;
    let program = "stty raw -echo; printf r''eady; exec cat -v";
    // A colour's answer begun (then a letter and BEL, or a letter), an ESC before what may be the cell's answer
    // (Escape a key script too, which the keys then wait for: what is left of what was held is past its deadline
    // still, and the fresh `q` no part of it). With keys in the kitty protocol's form, a whole colour, then an ESC:
    // the ESC is Escape, not Alt and the fresh `x`.
    let fakes = [
        ("lateq", "\x1b]11;", "q\x07", "q^G"),
        ("lateq1", "\x1b]11;", "q", "q"),
        ("lateesc", "\x1b\x1b[6", "q", "^[q"),
        ("latescript", "\x1b\x1b[6", "q", "escq"),
        ("latekitty", "\x1b]11;rgb:ffff/ffff/ffff\x1b", "x", "escx"),
    ];
    let fakes = fakes.map(|(name, held, fresh, shown)| {
        let program = if name == "latekitty" { &format!("printf '\\033[>1u'; {program}") } else { program };
        let fake = Fake::after(name, program, (0, 0), |session| {
            let keys = session.0.join(".keys");
            key_script(&keys, "k", script);
            if matches!(name, "latescript" | "latekitty") {
                key_script(&keys, "esc", "#!/bin/sh\nsleep 0.3; printf esc 1<>pane/in\n");
            }
        });
        (fake, held, fresh, shown, name == "latekitty")
    });
    for (fake, .., kitty) in &fakes {
        until("the pane is ready", || fake.screen().contains("ready"));
        if *kitty {
            until("the viewer asks for flag 1", || fake.written().contains("\x1b[?u"));
            fake.send(&["\x1b[?1u"]);
        }
        fake.send(&["k"]);
        until("the script's pane is shown", || fake.written().contains("shown-p"));
    }
    let since = Instant::now();
    for (fake, held, ..) in &fakes {
        fake.send(&[held]);
    }
    std::thread::sleep(Duration::from_millis(9_200));
    for (fake, ..) in &fakes {
        send(&Path::new(read(&fake.inner.0.join(".p")).trim()).join("ctl"), "kill\n");
    }
    until("the deadline is past", || since.elapsed() > Duration::from_millis(10_600));
    for (fake, _, fresh, ..) in &fakes {
        fake.send(&[fresh]);
    }
    // What was held is dropped at its deadline (an ESC before it is Escape), and what came after it is keys.
    for (fake, _, _, shown, _) in fakes {
        until_or(&format!("{shown} is shown"), || fake.screen(), || fake.screen().contains(&format!("ready{shown}")));
        assert_eq!(fake.quit(), format!("ready{shown}"));
    }
}

#[test]
fn a_viewer_whose_terminal_tells_keys_in_the_kitty_protocol_waits_for_its_words_however_slowly_they_come() {
    // The pane's program asks for keys in the kitty protocol's form (flag 1), which the viewer puts in force
    // on its terminal and asks back: from the terminal's answer on, no key of its is a lone ESC or `ESC ]`.
    let program = "stty raw -echo; printf '\\033[>1u\\033[?2031h'; printf r''eady; exec cat -v";
    let fake = Fake::new("kittyslow", program, (0, 0));
    let asked = || fake.written().split_once("\x1b[=1u").is_some_and(|(_, after)| after.contains("\x1b[?u"));
    until("the viewer puts flag 1 in force and asks", || asked() && fake.screen().contains("ready"));
    // An answer parted anywhere (50 ms between) is an answer still (dark). One cut short is broken off by Enter
    // (a letter typed into it is its value), and one whose alpha is not hex is dropped whole.
    fake.send(&["\x1b[?1u\x1b]11", ";rgb:0000/00", "00/0000\x1b", "\\k"]);
    until("k is shown", || fake.screen().contains("readyk"));
    fake.send(&["\x1b]10;rgb:ffff/ffff/ffff", "q\r"]);
    fake.send(&["\x1b]11;rgba:ffff/ffff/ffff/junk\x07j"]);
    until("Enter and j are shown", || fake.screen().contains("readyk^Mj"));
    // An ESC before an ESC is Escape, and the device attributes' answer parted from its ESC is that answer: it
    // ends the set (dark). A turn asks once more; its answer (light) is told the pane as a turn.
    fake.send(&["\x1b\x1b", "[?62;22ce"]);
    until("e is shown", || fake.screen().contains("readyk^Mj^[e"));
    fake.send(&["\x1b[?997;2n"]);
    until("the turn is asked", || fake.written().matches("\x1b]10;?").count() == 2);
    fake.send(&["\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?62;22c"]);
    until("the pane is told light", || fake.screen().contains("^[[?997;2n"));
    // A whole colour with no end yet, then a lone ESC: at the deadline the colour is dropped and the ESC goes on
    // at once, not held again for another deadline.
    let since = Instant::now();
    fake.send(&["\x1b]11;rgb:ffff/ffff/ffff\x1b"]);
    until("the Escape is shown", || fake.screen().contains("^[[?997;2n^["));
    let took = since.elapsed();
    assert!(took > Duration::from_secs(9) && took < Duration::from_secs(12), "the Escape took {took:?}");
    assert_eq!(fake.quit(), "readyk^Mj^[e^[[?997;2n^[");
}

#[test]
fn a_viewer_whose_terminal_answers_no_colour_takes_back_those_another_viewer_told() {
    // Two viewers' terminals, panes of `outer`: one told white, one told nothing.
    let (outer, inner) = (Session::new("souter"), Session::new("sinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let (go, ready) = (outer.root().join("go"), inner.root().join("ready"));
    assert!(Command::new("mkfifo").arg(&go).arg(&ready).ended().success());
    // Told white, the pane's program asks for the background until it is not answered (only DA1 is).
    let asks = format!(
        r#"{COLOURED}while printf '\033]11;?\033\\\033[c'; upto 22c; [ "$r" != "$da" ]; do sleep 0.02; done
printf %s "$r" | cat -v; exec cat -v"#
    );
    inner.start("one", &["sh", "-c", &asks, "sh", ready.to_str().unwrap()]);
    fs::read(&ready).unwrap();
    let viewer = viewer(&inner, &keys);
    let quoted = viewer.join("' '");
    let white = outer.start("white", &["sh", "-c", &format!("read x < '{}'; exec '{quoted}'", go.display())]);
    send(&white.join("ctl"), format!("colours #000000 #ffffff{}\nnotify told\n", " -".repeat(16)));
    until("the colours are told", || fact(&white, "notice") == "1 told");
    fs::write(&go, "\n").unwrap();
    let screen = || read(&inner.0.join("main/one/shown/screen")).replace('\n', "");
    until("the pane is told light", || screen().contains("^[[?997;2n^[[?62;4;22c"));
    // The silent viewer shows it: it is told nothing is known (and no turn, from light to none).
    outer.start("silent", &viewer);
    let both = "^[[?997;2n^[[?62;4;22c^[[?62;4;22c";
    until("the background is not answered", || screen().contains(both));
    assert_eq!(screen().trim_end(), both);
}

#[test]
fn a_line_of_ctl_that_has_not_ended_writes_no_screen() {
    // The first half of a line is no command yet: who watches `generation` of a quiet pane is
    // not woken for it. The line's end is what has the notice written, and `generation` after it.
    let session = Session::new("halfline");
    let pane = session.start("p", &["sleep", "600"]);
    let (first, next) = (stamp_of(&pane, "generation"), fact(&pane, "generation").parse::<u64>().unwrap() + 2);
    send(&pane.join("ctl"), "notify the first");
    std::thread::sleep(Duration::from_millis(300));
    let now = (stamp_of(&pane, "generation"), fact(&pane, "notice"));
    assert_eq!(now, (first, String::new()), "a round was written for half a line");
    send(&pane.join("ctl"), " half\n");
    until("the whole line is taken", || fact(&pane, "notice") == "1 the first half");
    until("the round has ended", || fact(&pane, "generation") == next.to_string());
}

#[test]
fn a_key_typed_before_the_viewer_starts_is_told_the_terminals_size_and_none_where_there_is_none() {
    // A key typed before the viewer starts: it is waiting on the terminal when the viewer starts (`dd`
    // took the byte before it). Its script is told the terminal's size, not 0.
    let (outer, inner) = (Session::new("preouter"), Session::new("preinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("x"), "#!/bin/sh\necho \"$COLUMNS $LINES\" > session/.told\n").unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("x")).ended();
    inner.start("one", &["sleep", "600"]);
    let views = |session: &Session, keys: &Path, first: &str| {
        let (dir, keys, fux) = (session.0.display(), keys.display(), env!("CARGO_BIN_EXE_fux"));
        format!("{first}; SHELL=/bin/sh exec '{fux}' view '{dir}/main' '{keys}'")
    };
    let view =
        outer.start("view", &["sh", "-c", &views(&inner, &keys, "stty raw -echo; dd bs=1 count=1 >/dev/null 2>&1")]);
    send(&view.join("in"), "gx");
    until("the key's script ran", || read(&inner.0.join(".told")).ends_with('\n'));
    assert_eq!(read(&inner.0.join(".told")), "80 24\n");
    // A terminal that says it has no rows (a pty whose size nobody set) has told no size: the workspace's
    // first shell is started all the same, at 80 by 24, as `fux start` has it when it is told none.
    // (Its `.empty` notes whether it was told any rows.)
    let (outer, inner) = (Session::new("tsouter"), Session::new("tsinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&inner.0).unwrap();
    assert!(
        Command::new("cp").arg("-R").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/keys")).arg(&keys).ended().success()
    );
    let empty = "#!/bin/sh\necho \"${LINES+told}\" > session/.lines\nexec \"$(readlink keys)/.new-shell\"\n";
    fs::write(keys.join(".empty"), empty).unwrap();
    let view = outer.start("view", &["sh", "-c", &views(&inner, &keys, "stty rows 0")]);
    let first = inner.0.join("main/1");
    let log = || format!(": its log says {:?}, the viewer's {:?}", read(&first.join("log")), read(&view.join("log")));
    until_or("the first pane was started", log, || {
        (runs(&first) && first.join("size").exists()) || !read(&first.join("log")).is_empty()
    });
    assert_eq!((fact(&first, "state").as_str(), fact(&first, "size").as_str()), ("", "80 24"), "{}", log());
    assert_eq!(read(&inner.0.join(".lines")), "\n", "the script was told rows");
}

#[test]
fn what_is_typed_right_after_the_new_tab_key_goes_to_its_shell() {
    // The new tab's shell runs by the time the key's script tells the viewer of the tab: the viewer
    // keeps what is typed after a key until its script ends, and it is then that shell's.
    let (outer, inner) = (Session::new("nwouter"), Session::new("nwinner"));
    let keys = inner.0.join(".keys");
    let mut start = outer.fux();
    start.env("SHELL", "/bin/sh").args(["start", "view", "--"]).args(viewer(&inner, &keys));
    let view = outer.started(&mut start);
    until("the first workspace has its shell", || runs(&inner.0.join("main/1")));
    // (The script by itself, as the viewer runs it: `fux` is the one beside the viewer.)
    let mut script = inner.key(&keys, "C-b.d/c", "main", Some(&inner.0.join("main/1")));
    let said = script.env("SHELL", "/bin/sh").run();
    let state = fact(&inner.0.join("main/2"), "state");
    assert_eq!((String::from_utf8_lossy(&said.stdout).as_ref(), state.as_str()), ("pane 2\n", ""));
    // And the key with a letter after it in one write (here bound to C-w): the letter is typed to the new shell.
    fs::copy(keys.join("C-b.d/c"), keys.join("C-w")).unwrap();
    send(&view.join("in"), "\x17Z");
    let shell = inner.0.join("main/3");
    let seen = || {
        format!(
            ": the new shell shows {:?}, the viewer {:?}",
            read(&shell.join("shown/screen")),
            read(&view.join("shown/screen"))
        )
    };
    until_or("the letter is typed to the new shell", seen, || read(&shell.join("shown/screen")).contains('Z'));
}

#[test]
fn a_paste_ends_marked_as_it_began_whatever_the_program_asks_by_then() {
    // A program that asks for pastes marked, reads the start mark and one letter (seven bytes), asks no
    // more and reads on: the paste began marked, and its end mark follows the rest of it.
    let (outer, inner) = (Session::new("p2outer"), Session::new("p2inner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let reads = "stty raw -echo; printf '\\033[?2004h'; dd bs=1 count=7 2>/dev/null > \"$PANE/.began\"; printf '\\033[?2004l'; exec cat -v";
    let pane = inner.start("a", &["sh", "-c", reads]);
    until("the program asks for pastes marked", || fact(&pane, "modes").contains("paste"));
    let view = outer.start("view", &viewer(&inner, &keys));
    // (A terminal says what it is like before anything is pasted into it: its answers are not part of a paste.)
    until("the terminal has said what it is like", || fact(&view, "modes").contains("paste"));
    send(&view.join("in"), "\x1b[200~a");
    until("the program asks for them no more", || !fact(&pane, "modes").contains("paste"));
    send(&view.join("in"), "b\x1b[201~Z");
    until("the rest arrives", || read(&pane.join("shown/screen")).contains('Z'));
    assert_eq!(read(&pane.join(".began")), "\x1b[200~a", "a paste that was asked marked did not begin marked");
    assert_eq!(
        read(&pane.join("shown/screen")).trim_end(),
        "b^[[201~Z",
        "a paste that began marked did not end marked"
    );
}

#[test]
fn a_paste_larger_than_a_pane_takes_at_once_is_cut_and_said_and_holds_no_key() {
    // A viewer of a workspace waits for no pane: a megabyte pasted into a program that does not read
    // yet is typed as far as the pane's FIFO and its holder have room, the rest is dropped, and the
    // corner says so. A key typed after it is held by none of that: its script runs at once.
    let (outer, inner) = (Session::new("p3outer"), Session::new("p3inner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("C-t"), "#!/bin/sh\necho ran > session/.ran\n").unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-t")).ended();
    let reads = "stty raw -echo && : > \"$PANE/.ready\"; until [ -e \"$PANE/.go\" ]; do sleep 0.05; done; exec cat > \"$PANE/.got\"";
    let pane = inner.start("a", &["sh", "-c", reads]);
    until("the program is raw", || pane.join(".ready").exists());
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the terminal has said what it is like", || fact(&view, "modes").contains("paste"));
    let pasted: String = (0..1 << 17).map(|n| format!("{n:07}\n")).collect();
    send(&view.join("in"), format!("\x1b[200~{pasted}\x1b[201~"));
    until("the corner says what was not typed", || read(&view.join("shown/screen")).contains("typed"));
    send(&view.join("in"), "\x14");
    until("the key's script ran", || inner.0.join(".ran").exists());
    // What the program reads, up to the first whole `\nEND\n` typed after it, is the start of what was
    // pasted (512 B fit the first write on any FIFO), not all of it, and in order: writes that do not
    // fit the FIFO are dropped whole, so a line with no neighbour one apart is where a gap was.
    fs::write(pane.join(".go"), "").unwrap();
    let got = || fs::read(pane.join(".got")).unwrap_or_default();
    until("the program has read what was typed", || {
        send(&view.join("in"), "\nEND\n");
        got().ends_with(b"\nEND\n")
    });
    let got = got();
    let body = &got[..got.windows(5).position(|end| end == b"\nEND\n").unwrap_or(0)];
    let parse = |l: &[u8]| (l.len() == 7).then(|| std::str::from_utf8(l).ok()?.parse().ok()).flatten();
    let n: Vec<u32> = body.split(|&b| b == b'\n').filter_map(parse).collect();
    let whole = (0..n.len()).filter(|&i| n[i.max(1) - 1] + 1 == n[i] || n.get(i + 1) == Some(&(n[i] + 1)));
    let (whole, head): (Vec<u32>, _) = (whole.map(|i| n[i]).collect(), &body[..512.min(body.len())]);
    assert!(body.len() < pasted.len() && head.len() == 512 && pasted.as_bytes().starts_with(head), "{}", body.len());
    assert!(
        whole.is_sorted_by(|a, b| a < b) && whole.iter().all(|&x| x < 1 << 17) && 2 * whole.len() > n.len(),
        "{} lines, {} whole",
        n.len(),
        whole.len()
    );
}

#[test]
fn a_key_script_is_told_the_size_the_terminal_has_when_the_key_is_typed() {
    // The terminal is made larger and a key typed at once, before the viewer has looked at its size
    // again (the holder reads `ctl` before `in`): the key's script is told the size the terminal has now.
    let (outer, inner) = (Session::new("szouter"), Session::new("szinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let tells = "#!/bin/sh\necho \"$COLUMNS $LINES\" > session/.told\n";
    fs::write(keys.join("x"), tells).unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("x")).ended();
    inner.start("one", &["sleep", "600"]);
    let view = outer.start("view", &viewer(&inner, &keys));
    // (At rest the viewer looks at its files, and at its terminal's size, every 50 ms.)
    std::thread::sleep(Duration::from_millis(3200));
    send(&view.join("ctl"), "resize 83 27\n");
    send(&view.join("in"), "x");
    until("the key's script ran", || read(&inner.0.join(".told")).ends_with('\n'));
    assert_eq!(read(&inner.0.join(".told")), "83 27\n");
}

#[test]
fn what_is_typed_before_a_workspace_with_no_pane_is_first_drawn_goes_to_its_shell() {
    // A letter that waits on the terminal when the viewer starts in a workspace with no pane (`dd`
    // took the byte before it): it is typed to the shell that workspace gets, not to nobody.
    let (outer, inner) = (Session::new("fzouter"), Session::new("fzinner"));
    let (dir, keys, fux) = (inner.0.display(), inner.0.join(".keys"), env!("CARGO_BIN_EXE_fux"));
    let views = format!(
        "stty raw -echo; dd bs=1 count=1 >/dev/null 2>&1; SHELL=/bin/sh exec '{fux}' view '{dir}/main' '{}'",
        keys.display()
    );
    let view = outer.start("view", &["sh", "-c", &views]);
    send(&view.join("in"), "gZ");
    let shell = inner.0.join("main/1");
    until("the workspace has its shell", || runs(&shell));
    let seen = || {
        format!(
            ": the shell shows {:?}, the viewer {:?}",
            read(&shell.join("shown/screen")),
            read(&view.join("shown/screen"))
        )
    };
    until_or("the letter is typed to the shell", seen, || read(&shell.join("shown/screen")).contains('Z'));
}

#[test]
fn what_is_typed_after_a_key_that_shows_a_workspace_with_no_pane_goes_to_its_shell() {
    // The key's script names the workspace and is still running when `.empty` is started for it,
    // and has ended before `.empty` has made the pane: the letter typed after the key waits for
    // `.empty`, whose workspace it is typed in, and not only for the script that chose it.
    let (outer, inner) = (Session::new("wtouter"), Session::new("wtinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    // (Each waits for the other to have begun, `.empty` for the folder of the key's script to be gone.)
    let key = "#!/bin/sh\necho workspace other\nuntil [ -e session/.empty ]; do sleep 0.02; done; pwd -P > .k; mv .k session/.key\n";
    fs::write(keys.join("C-w"), key).unwrap();
    let empty = "#!/bin/sh\n: > session/.empty; until [ -e session/.key ]; do sleep 0.02; done\n\
        while [ -e \"$(cat session/.key)\" ]; do sleep 0.02; done\n\
        p=$(fux start ./workspace/1 -- cat) && echo pane 1\n";
    fs::write(keys.join(".empty"), empty).unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-w")).arg(keys.join(".empty")).ended();
    inner.start("one", &["sh", "-c", "echo READY; exec cat"]);
    fs::create_dir_all(inner.0.join("other")).unwrap();
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the viewer shows the first workspace", || read(&view.join("shown/screen")).contains("READY"));
    send(&view.join("in"), "\x17Z");
    let shell = inner.0.join("other/1");
    until("the workspace has its shell", || runs(&shell));
    let seen = || {
        format!(
            ": the shell shows {:?}, the viewer {:?}",
            read(&shell.join("shown/screen")),
            read(&view.join("shown/screen"))
        )
    };
    until_or("the letter is typed to the shell", seen, || read(&shell.join("shown/screen")).contains('Z'));
}

#[test]
fn what_is_typed_after_a_key_whose_script_makes_the_pane_waits_for_it_though_empty_has_ended() {
    // The key's script names a workspace with no pane and starts its pane once `.empty`, started for
    // that workspace meanwhile, has ended at once and been let go: the letter typed after the key waits
    // for every script started before it, the key's own among them, and not only for the last.
    let (outer, inner) = (Session::new("wkouter"), Session::new("wkinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    // (The key's script waits for the folder `.empty` names, which goes as it is let go.)
    let key = "#!/bin/sh\necho workspace other\nuntil [ -e session/.empty ]; do sleep 0.02; done\n\
        while [ -e \"$(cat session/.empty)\" ]; do sleep 0.02; done; exec fux start \"$(readlink session)/other/1\" -- cat >/dev/null\n";
    fs::write(keys.join("C-w"), key).unwrap();
    fs::write(keys.join(".empty"), "#!/bin/sh\npwd -P > .e; mv .e session/.empty\n").unwrap();
    Command::new("chmod").arg("+x").arg(keys.join("C-w")).arg(keys.join(".empty")).ended();
    inner.start("one", &["sh", "-c", "echo READY; exec cat"]);
    fs::create_dir_all(inner.0.join("other")).unwrap();
    let view = outer.start("view", &viewer(&inner, &keys));
    until("the viewer shows the first workspace", || read(&view.join("shown/screen")).contains("READY"));
    send(&view.join("in"), "\x17Z");
    let shell = inner.0.join("other/1");
    until("the workspace has its pane", || runs(&shell));
    let seen = || format!("{}, the viewer {}", read(&shell.join("shown/screen")), read(&view.join("shown/screen")));
    until_or("the letter is typed to it", seen, || read(&shell.join("shown/screen")).contains('Z'));
}

#[test]
fn the_blank_lines_a_command_ended_with_are_in_its_output() {
    // `A` and two blank lines, and then the end mark: the screen's text is taken without the blank
    // rows at its end, and the lines up to the end mark are the output's all the same.
    let session = Session::new("blanks");
    let keys = concat!(env!("CARGO_MANIFEST_DIR"), "/keys");
    let shell = "printf '\\033]133;C\\007A\\n\\n\\n\\033]133;D;0\\007'; sleep 600";
    let pane = session.start("sh", &["sh", "-c", shell]);
    // (The holder writes `marks` before `screen`: the key is pressed when both are there.)
    until("the marks and the output are there", || {
        read(&pane.join("marks")).lines().count() == 2 && read(&pane.join("shown/screen")).starts_with('A')
    });
    let out = session.0.join(".out");
    // (An editor of the test's own, which `.edit` gives the file and no line: it is none it knows.)
    let ed = session.root().join("ed");
    fs::write(&ed, "#!/bin/sh\ncat \"$1\" > \"$OUT.new\" && mv \"$OUT.new\" \"$OUT\"\n").unwrap();
    assert!(Command::new("chmod").arg("+x").arg(&ed).ended().success());
    let mut script = session.key(Path::new(keys), "C-b.d/o", "main", Some(&pane));
    let said = script.env("OUT", &out).env("EDITOR", &ed).run();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(said.is_empty() || said.starts_with("pane "), "{said:?}, marks: {:?}", read(&pane.join("marks")));
    until("the editor was given the output", || out.exists());
    assert_eq!(read(&out), "A\n\n\n");
}

#[test]
fn a_text_stays_in_the_session_and_goes_when_its_script_ends_or_is_hung_up() {
    // The editor's text is a dot-named file of the session, where its key made it: no script writes
    // a name into a pane's folder. It is removed by the script that has it when that ends.
    let session = Session::new("scratch");
    fs::create_dir_all(session.0.join("pane")).unwrap();
    let script = |name: &str| format!("{}/keys/{name}", env!("CARGO_MANIFEST_DIR"));
    let file = |name: &str, text: &str| {
        fs::write(session.0.join(name), text).unwrap();
        session.0.join(name)
    };
    let text = file(".text.case", "a transcript\n");
    let mut helper = session.command("sh");
    helper.arg(script(".edit")).args(["--in", text.to_str().unwrap(), "1", "cat"]);
    let out = helper.run();
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("a transcript\n"), "{out:?}");
    assert!(!text.exists(), "the text was left behind");
    assert!(fs::read_dir(session.0.join("pane")).unwrap().next().is_none(), "something was put into the pane's folder");
    // Also when its pane is hung up under it, started as the keys start it (by `.shell`, which the
    // hangup ends first: that is what hangs up the rest): here the holder is killed outright, under
    // an editor that never ends by itself.
    let text = file(".text.hup", "a transcript\n");
    let (here, edit) = (session.0.to_str().unwrap(), ["sh", "-c", "echo ed''iting; exec sleep 600", "sh"]);
    let mut edits = session.fux();
    edits.args(["start", "w/edits", "--", "sh", &script(".shell"), here]);
    let edits = session.started(edits.args(["sh", &script(".edit"), "--in", text.to_str().unwrap(), "1"]).args(edit));
    until("the editor is open", || read(&edits.join("shown/screen")).contains("editing"));
    assert!(text.exists());
    let holder = fact(&edits, "holder");
    assert!(Command::new("kill").args(["-KILL", &holder]).ended().success());
    until("the text is gone", || !text.exists());
}

#[test]
fn a_start_from_a_directory_that_is_gone_claims_no_name() {
    // What can refuse a start before a folder is made refuses it before: no name is taken for nothing.
    let session = Session::new("nowhere");
    let gone = session.0.join("gone");
    fs::create_dir_all(&gone).unwrap();
    let mut start = session.command("sh");
    start.args(["-c", r#"rmdir "$PWD" && exec "$0" start w/ -- true"#, env!("CARGO_BIN_EXE_fux")]);
    let out = start.current_dir(&gone).run();
    assert!(!out.status.success() && !session.0.join("w/1").exists(), "{out:?}");
}

#[test]
fn a_start_waits_for_a_shared_lock_taken_between_its_claim_and_its_lock() {
    // A reader that probes a folder the moment it is made holds a shared lock: `fux start` waits for
    // it to go, and is not refused. The racer takes that lock as soon as the folder is there (where it
    // lost the race, the start is tried again under another name), and holds it until the start is
    // seen waiting for its own: on Linux, the kernel lists it as a blocked waiter in /proc/locks.
    // Elsewhere that cannot be seen, and only its `log`, made once it has the lock, is not there: so
    // the barrier is Linux's alone, and off Linux (macOS has no way to see a blocked flock) a start
    // that does not wait may pass here; CI's Linux runs are the ones that pin it.
    let session = Session::new("race");
    fs::create_dir_all(session.0.join("main")).unwrap();
    // (A line of /proc/locks for a waiter: `N: -> FLOCK ADVISORY WRITE PID MAJOR:MINOR:INODE 0 EOF`.)
    let waits = |inode: u64| {
        let waiter = |line: &str| {
            line.contains("->") && line.split_whitespace().any(|field| field.ends_with(&format!(":{inode}")))
        };
        read(Path::new("/proc/locks")).lines().any(waiter)
    };
    for n in 0..500 {
        let dir = session.0.join(format!("main/r{n}"));
        let mut start = session.fux();
        start.args(["start", &format!("r{n}"), "--", "cat"]);
        let start = std::thread::spawn(move || start.run());
        let folder = loop {
            if let Ok(folder) = fs::File::open(&dir) {
                break folder;
            }
            assert!(!start.is_finished() && Instant::now() < deadline(), "the folder was never made");
        };
        if folder.try_lock_shared().is_ok() {
            use std::os::unix::fs::MetadataExt;
            if cfg!(target_os = "linux") {
                let inode = folder.metadata().unwrap().ino();
                until("the start waits for its lock, or has ended", || waits(inode) || start.is_finished());
                assert!(!start.is_finished(), "the start did not wait for the lock: {:?}", start.join().unwrap());
            }
            assert!(!dir.join("log").exists(), "the start went on while the lock was held");
            drop(folder);
            let out = start.join().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let out = start.join().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    panic!("the racer never took the lock first");
}

/// `lib/text PANE FILE`, fux's reader of a pane's text: how it ended.
fn text_of(session: &Session, pane: &Path) -> std::process::ExitStatus {
    let mut text = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/text"));
    text.arg(pane).arg(session.0.join(".text")).stdout(Stdio::null()).ended()
}

#[test]
fn a_read_of_a_pane_whose_holder_died_in_a_round_is_torn() {
    // A holder killed while `generation` was odd: no read of its files is ever whole.
    let session = Session::new("torn");
    let pane = session.start("p", &["sh", "-c", "echo r''eady; exec cat"]);
    until("the program has printed", || read(&pane.join("shown/screen")).contains("ready"));
    let holder = fact(&pane, "holder");
    assert!(Command::new("kill").args(["-KILL", &holder]).ended().success());
    until("the holder is gone", || !alive(&holder));
    // (As it had made `generation` odd for a round it never ended.)
    fs::write(pane.join("generation"), "3\n").unwrap();
    assert_eq!(text_of(&session, &pane).code(), Some(2));
    assert!(read(&session.0.join(".text")).contains("ready"), "a torn read is still written");
}

#[test]
fn a_read_across_two_runs_under_one_name_is_torn() {
    // Between the first and the last look of a read, another pane takes the name, at the same even
    // `generation`: its `run` is another, and the read is torn. The reader is held in the middle of
    // its read by a FIFO where it reads the older history.
    let session = Session::new("runs");
    let (first, second) = (session.start("p", &["cat"]), session.start("w/q", &["cat"]));
    until("both have written a round", || fact(&first, "generation") == "2" && fact(&second, "generation") == "2");
    assert!(Command::new("mkfifo").arg(first.join("history.1")).ended().success());
    let reader = {
        let mut text = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/text"));
        text.arg(&first).arg(session.0.join(".text"));
        std::thread::spawn(move || text.run())
    };
    let held = fs::OpenOptions::new().write(true).open(first.join("history.1")).unwrap();
    fs::rename(&first, session.0.join("main/.gone")).unwrap();
    fs::rename(&second, &first).unwrap();
    drop(held);
    let out = reader.join().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[test]
fn two_files_of_a_pane_that_floods_are_read_as_of_one_moment() {
    // Line n of the pane's text (from 0) is the number n + 1: the screen's first row reads one more
    // than the lines `main/lines` says are before it, if the two files are of one round of writing.
    // They are when `generation` is the same even number before and after they are read.
    let session = Session::new("moment");
    let pane = session.start("seq", &["sh", "-c", "seq 1 100000000"]);
    let number = |name: &str| read(&pane.join(name)).lines().next().and_then(|line| line.parse::<u64>().ok());
    until("the flood scrolls", || number("main/lines") > Some(1000));
    let (end, mut kept) = (deadline(), 0);
    while kept <= 100 {
        assert!(Instant::now() < end, "at the test's deadline, {kept} reads were of one round of writing");
        let (before, top, first) = (number("generation"), number("main/lines"), number("main/screen"));
        if before.is_some_and(|n| n % 2 == 0) && number("generation") == before {
            kept += 1;
            assert_eq!(top.map(|top| top + 1), first, "read {kept} kept was of two rounds of writing");
        }
    }
}

#[test]
fn the_marks_and_how_many_were_dropped_are_of_one_round_so_a_reader_numbers_each_mark() {
    // A program that marks as a shell does, four marks a command: command i (from 0) ends with the
    // code i % 100, and its `end` is mark number 4i + 4. Three hundred in one write when it is told
    // to go, and then without end.
    let command =
        r#"printf '\033]133;A\007$ \033]133;B\007run\n\033]133;C\007x\n\033]133;D;%s\007' $((i % 100)); i=$((i + 1))"#;
    let shell = format!(
        "i=0; read go; printf '%s' \"$(while [ $i -lt 300 ]; do {command}; done)\"; i=300; read go; while :; do {command}; done"
    );
    let session = Session::new("dropped");
    let pane = session.start("marks", &["sh", "-c", &shell]);
    // A reading: the two files, kept when `generation` is the same even number before and after.
    // Line n of `marks` (from 1) is mark number `marks.dropped` + n, if the two are of one round.
    let number = |name: &str| fact(&pane, name).parse::<u64>().ok();
    let reading = || {
        let (before, dropped, marks) = (number("generation"), number("marks.dropped"), read(&pane.join("marks")));
        let ends = (dropped? + 1..).zip(marks.lines()).filter_map(|(n, line)| Some((n, line.split_once(" end ")?.1)));
        let apart = ends.filter(|(n, code)| n % 4 != 0 || code.parse().ok() != Some((n / 4 - 1) % 100)).count();
        let kept = before.is_some_and(|n| n % 2 == 0) && number("generation") == before;
        kept.then_some((dropped?, marks.lines().count(), apart))
    };
    // No mark yet: none was dropped, and the file says so.
    assert_eq!((fact(&pane, "marks.dropped").as_str(), read(&pane.join("marks")).as_str()), ("0", ""));
    // Three hundred commands' marks since that reading: the file keeps the last thousand, and the
    // number says that two hundred more came and went.
    send(&pane.join("in"), "\r");
    until_or("the 1,200 marks are counted", || format!("{:?}", reading()), || reading() == Some((200, 1000, 0)));
    // Then marks without end: whenever the files are of one round, each `end` has its own number.
    send(&pane.join("in"), "\r");
    let (end, mut kept, mut apart, mut dropped) = (deadline(), 0, 0, 200);
    while Instant::now() < end && apart == 0 && (kept < 100 || dropped < 10_000) {
        if let Some((now, lines, wrong)) = reading() {
            assert!(now >= dropped && lines == 1000, "{now} dropped after {dropped}, {lines} marks");
            (kept, apart, dropped) = (kept + 1, wrong, now);
        }
    }
    assert!(
        kept >= 100 && apart == 0 && dropped >= 10_000,
        "{kept} reads kept, {apart} marks apart, {dropped} dropped"
    );
}

#[test]
fn a_mark_in_a_line_that_never_ends_is_found_in_the_text_after_history_was_put_aside() {
    // A line long enough for `history` to pass 8 MiB twice, followed by marked output in that
    // same printed line. Its start is in neither file after the second rotation.
    let session = Session::new("endless");
    let prints = "head -c 18000000 /dev/zero | tr '\\0' x; \
        printf '\\033]133;C\\007MARKED-TAIL\\033]133;D;0\\007yy\\r\\nafter\\r\\n'";
    let mut start = session.fux();
    start.env("COLUMNS", "80").env("LINES", "2").args(["start", "line", "--", "sh", "-c", prints]);
    let pane = session.started(&mut start);
    until("the program has ended", || fact(&pane, "state") == "exited 0");
    assert!(session.fux().arg("wait").arg(&pane).ended().success());
    // (The line was ended where history was put aside, and `log` says so each time.)
    let ended = read(&pane.join("log")).matches("was ended in history").count();
    assert!(
        pane.join("history.1").exists() && ended == 2,
        "history.1 {}, ended {ended} times, log {:?}",
        pane.join("history.1").exists(),
        read(&pane.join("log"))
    );
    // The pane's text as the keys make it, and the marks' places in it.
    let text = session.0.join(".text");
    let mut script = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/text"));
    let add = script.arg(&pane).arg(&text).run().stdout;
    let add: i64 = String::from_utf8(add).unwrap().trim().parse().unwrap();
    let marks = read(&pane.join("marks"));
    let place = |kind: &str| {
        let mark = marks.lines().find(|mark| mark.split(' ').nth(2) == Some(kind)).unwrap_or_default();
        let mut numbers = mark.split(' ').map(|n| n.parse::<i64>().unwrap_or(-1));
        (numbers.next().unwrap_or(-1), numbers.next().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX))
    };
    let ((line, from), (last, to)) = (place("output"), place("end"));
    assert_eq!(line, last, "{marks}");
    let text = fs::read(&text).unwrap();
    let marked = text.split(|byte| *byte == b'\n').nth(usize::try_from(line + add - 1).unwrap_or(usize::MAX));
    let marked = marked.unwrap_or_default();
    let marked = String::from_utf8_lossy(marked.get(from..to).unwrap_or_default());
    assert_eq!(marked, "MARKED-TAIL", "the marks ({marks:?}) are not where the text has what was marked");
}

#[test]
fn nothing_of_a_pane_changes_under_an_even_generation_also_when_the_odd_one_cannot_be_written() {
    // A directory where `generation` is written anew: the holder cannot say that it is writing, so
    // it writes nothing, neither the screens nor the history, which waits (over a megabyte of it),
    // nor the log.
    let session = Session::new("even");
    let prints = "read x; seq 1 200000; : > \"$PANE/.printed\"; echo done; sleep 600";
    let pane = session.start("p", &["sh", "-c", prints]);
    let files = |pane: &Path| (fact(pane, "generation"), read(&pane.join("history")), read(&pane.join("main/screen")));
    let before = files(&pane);
    fs::create_dir(pane.join(".generation.new")).unwrap();
    send(&pane.join("in"), "\n");
    until("the program has printed", || pane.join(".printed").exists());
    assert!(files(&pane) == before, "a file changed while `generation` said {}", before.0);
    // When it can be written again, the next round is written whole and ends even, and no line is lost.
    fs::remove_dir(pane.join(".generation.new")).unwrap();
    send(&pane.join("ctl"), "notify again\n");
    let even = |pane: &Path| fact(pane, "generation").parse::<u64>().is_ok_and(|n| n % 2 == 0 && n > 2);
    until("a round is written", || even(&pane) && files(&pane).2.contains("\ndone\n"));
    let text = files(&pane).1 + &files(&pane).2;
    assert_eq!(text.lines().filter(|line| line.parse::<u32>().is_ok()).count(), 200_000);
    assert!(!read(&pane.join("log")).contains("history"), "{}", read(&pane.join("log")));
}

#[test]
fn the_readme_and_the_agents_page_list_the_capabilities_the_emulator_answers() {
    // The README's table is this table, row for row, and the agents' page lists the same names.
    let (readme, page) = (include_str!("../README.md"), include_str!("../src/help.txt"));
    let rows: Vec<String> = fux_vt::CAPS
        .iter()
        .map(|(name, value)| match value.replace('\x1b', "\\E").as_str() {
            "" => format!("| `{name}` | yes |"),
            shown => format!("| `{name}` | `{shown}` |"),
        })
        .collect();
    assert!(
        readme.contains(&format!("| Name | Value |\n|---|---|\n{}\n\n", rows.join("\n"))),
        "the README's table of capabilities"
    );
    let names: Vec<&str> = fux_vt::CAPS.iter().map(|(name, _)| *name).collect();
    assert!(
        page.split_whitespace().collect::<Vec<_>>().join(" ").contains(&format!("{}.", names.join(" "))),
        "the agents' page"
    );
    // And it is what the emulator answers a program that asks for one by its name (XTGETTCAP), as
    // a name it does not know is not one.
    let (mut term, hex) =
        (fux_vt::Term::new(80, 24), |text: &str| text.bytes().map(|b| format!("{b:02X}")).collect::<String>());
    for (name, value) in fux_vt::CAPS.iter().copied().chain([("nonesuch", "")]) {
        term.feed(format!("\x1bP+q{}\x1b\\", hex(name)).as_bytes());
        let (known, is) =
            (name != "nonesuch", if value.is_empty() { String::new() } else { format!("={}", hex(value)) });
        let answer = format!("\x1bP{}+r{}{is}\x1b\\", u8::from(known), hex(name));
        assert_eq!(String::from_utf8_lossy(&term.take(0).reply), answer, "{name}");
    }
}

#[test]
fn hold_refuses_running_without_its_pane_directory_on_stdin() {
    let session = Session::new("holdguard");
    let project = session.0.join(".project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("history"), "precious\n").unwrap();
    fs::write(project.join("state"), "keep\n").unwrap();
    let out = session
        .command(env!("CARGO_BIN_EXE_fux"))
        .args(["hold", ".", "true"])
        .current_dir(&project)
        .stdin(std::process::Stdio::null())
        .run();
    assert!(!out.status.success(), "bare fux hold should refuse to run");
    assert_eq!(read(&project.join("history")), "precious\n");
    assert_eq!(read(&project.join("state")), "keep\n");
}

#[test]
fn single_unified_help_serves_humans_and_agents() {
    let bin = env!("CARGO_BIN_EXE_fux");
    let long = Command::new(bin).arg("--help").run();
    let short = Command::new(bin).arg("-h").run();
    let word = Command::new(bin).arg("help").run();
    assert!(long.status.success() && short.status.success() && word.status.success());
    assert_eq!(long.stdout, short.stdout);
    assert_eq!(long.stdout, word.stdout);
    let text = String::from_utf8(long.stdout).unwrap();
    assert!(text.contains("fux start") && text.contains("WHAT THERE IS") && !text.contains("fux help agents"));
    let old = Command::new(bin).args(["help", "agents"]).run();
    assert!(!old.status.success(), "`fux help agents` should be removed in favor of one unified help");
}

#[test]
fn a_kitty_graphics_command_leaves_a_pane_as_it_was_and_its_program_is_told_only_what_the_terminal_is() {
    // A program asks whether Kitty graphics are drawn, the way programs do: the question, then
    // "what are you", and the first answer is the answer to both. It keeps the nine bytes that
    // come first, sends an image to be shown where the cursor is, and prints a word.
    let session = Session::new("nokitty");
    fs::create_dir_all(&session.0).unwrap();
    let answer = session.0.join(".answer");
    let asks = format!(
        "stty raw -echo; printf '\\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\\033\\\\\\033[c'; \
         dd bs=1 count=11 2>/dev/null > '{}'; \
         printf '\\033_Ga=T,i=7,f=24,s=1,v=1;AAAA\\033\\\\word'; sleep 600",
        answer.display()
    );
    let pane = session.start("asks", &["sh", "-c", &asks]);
    // It is told what the terminal is, and nothing about graphics before that.
    until("the program has its answer", || fs::read(&answer).is_ok_and(|answer| answer.len() == 11));
    assert_eq!(read(&answer), "\x1b[?62;4;22c");
    // The image is nothing to the pane: no cell taken, the cursor where the word ends, and not a
    // line in the log.
    until("the word is on the screen", || fact(&pane, "shown/screen").contains("word"));
    assert_eq!((fact(&pane, "shown/screen").as_str(), fact(&pane, "shown/cursor").as_str()), ("word", "0 4 shown 0"));
    assert_eq!(read(&pane.join("log")), "");
}

/// The program's number in a pane's `pid`.
fn pid_of(pane: &Path) -> i32 {
    fact(pane, "pid").parse().unwrap()
}

#[test]
fn kill_on_ctl_alone_hangs_up_and_with_a_number_signals_the_programs_group() {
    let session = Session::new("kill");
    // A program that ignores the hangup is sent the signal asked for, and so is what it started.
    let stubborn = session.start("stubborn", &["sh", "-c", "trap '' HUP; sleep 600 & echo ready; wait"]);
    until("the program is ready", || read(&stubborn.join("shown/screen")).contains("ready"));
    send(&stubborn.join("ctl"), "kill\nkill 0\n");
    until("what cannot be done is logged", || read(&stubborn.join("log")).lines().count() == 1);
    assert!(read(&stubborn.join("log")).starts_with("ctl: kill 0: "), "{}", read(&stubborn.join("log")));
    until("it is hung up", || fact(&stubborn, "state") == "hungup");
    send(&stubborn.join("ctl"), "kill 15\n");
    let waited = session.fux().arg("wait").arg(&stubborn).run();
    assert!(String::from_utf8_lossy(&waited.stdout).ends_with("state killed 15\n"), "{waited:?}");
    let group = -pid_of(&stubborn);
    until("nothing of its group is left", || fuxix::signal_to(group, 0).is_err());
}

#[test]
fn a_program_that_stops_has_not_ended() {
    // Stopped through `ctl`, it is still held, and told what comes. (A wait that took a stop for an end
    // ended such a pane on macOS: D131.)
    let session = Session::new("stop");
    let (stop, cont) = if cfg!(target_os = "macos") { (17, 19) } else { (19, 18) };
    let stopped = session.start("stopped", &["sleep", "600"]);
    send(&stopped.join("ctl"), format!("kill {stop}\n"));
    let ps = || Command::new("ps").args(["-o", "stat=", "-p", &pid_of(&stopped).to_string()]).run().stdout;
    until_or(
        "it is stopped",
        || String::from_utf8_lossy(&ps()).into_owned(),
        || ps().trim_ascii_start().starts_with(b"T"),
    );
    let (state, alive) = (fact(&stopped, "state"), fuxix::signal_to(pid_of(&stopped), 0));
    let said = format!("state {state}, {alive:?}, log {:?}", read(&stopped.join("log")));
    assert!(state.is_empty() && alive.is_ok(), "{said}");
    send(&stopped.join("ctl"), format!("kill {cont}\nkill 15\n"));
    until("it is told to end, and ends", || fact(&stopped, "state") == "killed 15");
}

#[test]
fn fuxix_signals_a_process_or_its_group_refuses_what_is_neither_and_knows_the_users_number() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    // 0 is the caller's own group, -1 every process it may signal: neither is meant.
    for target in [0, -1] {
        assert_eq!(fuxix::signal_to(target, 0).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }
    let sleeps = Command::new("sleep").arg("600").process_group(0).stdin(Stdio::null()).begin();
    let pid = locked(&sleeps.child).id().cast_signed();
    assert!(fuxix::signal_to(pid, 0).is_ok() && fuxix::signal_to(-pid, 0).is_ok());
    fuxix::signal_to(-pid, 15).unwrap();
    assert_eq!(sleeps.end().signal(), Some(15));
    assert_eq!(fuxix::signal_to(-pid, 0).unwrap_err().raw_os_error(), Some(3), "no such process");
    let id = Command::new("id").arg("-u").run();
    assert_eq!(String::from_utf8_lossy(&id.stdout).trim(), fuxix::uid().to_string());
}

#[test]
fn a_program_that_removes_its_own_pane_at_once_was_started_and_so_is_its_pane() {
    // A first round that fails (the folder was removed at once, or a name in it is taken) still
    // says the pane is up, keeps `generation` odd until a round succeeds, makes the histories
    // then, and writes the end `state` even if the screen stays blocked.
    let session = Session::new("gone");
    let hold_with = |name: &str, keep_blocked: bool| {
        let folder = session.0.join("main").join(name);
        fs::create_dir_all(folder.join("history/full")).unwrap();
        let log = fs::File::create(folder.join("log")).unwrap();
        let mut hold = session.fux();
        let body = "until [ -e .go ]; do sleep 0.02; done; i=1; while [ $i -le 40 ]; do echo L$i; i=$((i+1)); done; printf ok; exit 3";
        hold.args(["hold", ".", "sh", "-c", body]);
        hold.current_dir(&folder).stdin(fuxix::open(&folder, false).unwrap()).stdout(Stdio::piped()).stderr(log);
        let run = hold.begin();
        let mut stdout = locked(&run.child).stdout.take().unwrap();
        let mut up = [0; 1];
        assert_eq!(stdout.read(&mut up).unwrap(), 1, "the holder said the pane is up");
        assert!(fact(&folder, "generation") == "1" && read(&folder.join("log")).contains("cannot write"));
        if !keep_blocked {
            fs::remove_dir_all(folder.join("history")).unwrap();
        }
        fs::write(folder.join(".go"), b"").unwrap();
        assert!(run.end().success());
        folder
    };
    let healed = hold_with("healed", false);
    let generation: u64 = fact(&healed, "generation").parse().unwrap();
    assert!(generation >= 2 && generation.is_multiple_of(2) && fact(&healed, "state") == "exited 3");
    assert!(read(&healed.join("history")).starts_with("L1\n"));
    assert!(read(&healed.join("main/screen")).contains("\nok"));
    let blocked = hold_with("blocked", true);
    assert_eq!((fact(&blocked, "generation").as_str(), fact(&blocked, "state").as_str()), ("1", "exited 3"));
    for round in 0..5 {
        std::thread::scope(|starts| {
            for n in 0..8 {
                let session = &session;
                starts.spawn(move || session.start(&format!("p{round}-{n}"), &["sh", "-c", "exec rm -rf \"$PANE\""]));
            }
        });
    }
}

#[test]
fn tabs_are_the_panes_in_birth_order_and_the_one_with_the_focus_has_the_whole_terminal() {
    let (outer, inner) = (Session::new("tabsouter"), Session::new("tabsinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&keys).unwrap();
    let says = |name: &str| format!("echo i-am-{name}; exec cat");
    let (a, b) = (inner.start("a", &["sh", "-c", &says("a")]), inner.start("b", &["sh", "-c", &says("b")]));
    // A pane's birth is its `run`'s time: b's is made the older, so b is the first tab. A folder
    // with no `run` is no pane, and no tab.
    assert!(Command::new("touch").args(["-t", "200101010000"]).arg(b.join("run")).ended().success());
    fs::create_dir_all(inner.0.join("main/c")).unwrap();
    let mut start = outer.fux();
    start.env("COLUMNS", "70").env("LINES", "20").args(["start", "view", "--"]).args(viewer(&inner, &keys));
    let view = outer.started(&mut start);
    let screen = || read(&view.join("shown/screen"));
    until_or("the first tab is shown, at the whole terminal's size", screen, || {
        screen().starts_with("i-am-b") && fact(&b, "size") == "70 20"
    });
    let ctl = view_fifo(&inner.0);
    send(&ctl, "next\n");
    until("the next tab is shown whole", || screen().starts_with("i-am-a") && fact(&a, "size") == "70 20");
    send(&view.join("in"), "typed\r");
    until("what is typed goes to the tab shown", || read(&a.join("shown/screen")).contains("\ntyped\n"));
    // The cursor is drawn where the shown pane's screen has it.
    let cursors = || (fact(&view, "shown/cursor"), fact(&a, "shown/cursor"));
    until_or(
        "the viewer draws the pane's cursor",
        || format!(": {:?}", cursors()),
        || {
            let (drawn, pane) = cursors();
            drawn == pane && pane.contains(" shown ") && !pane.starts_with("0 ")
        },
    );
    // Only the pane shown is asked to take another size; a hidden one keeps its own.
    send(&view.join("ctl"), "resize 60 15\n");
    until("the tab shown has the new size", || fact(&a, "size") == "60 15");
    assert_eq!(fact(&b, "size"), "70 20");
    send(&ctl, "prev\nnext\nnext\n");
    until("next and prev go round", || screen().starts_with("i-am-b") && fact(&b, "size") == "60 15");
    send(&ctl, "pane c\n");
    until("a name that is no tab is said", || screen().contains("no tab c"));
    // A new pane is not focused until a script names it: what is typed once the viewer has it among
    // its tabs (it says the bell it rang, which it learns of only so) goes to the tab that had the focus.
    let d = inner.start("d", &["sh", "-c", "echo i-am-d; printf '\\a'; exec cat"]);
    until_or("the viewer has the new pane among its tabs", screen, || screen().contains("d: bell"));
    send(&view.join("in"), "marker\r");
    let marked = |pane: &Path| read(&pane.join("shown/screen")).contains("\nmarker\n");
    until_or("what is typed reaches a tab", screen, || marked(&b) || marked(&d));
    assert!(marked(&b) && !marked(&d) && screen().starts_with("i-am-b"), "what is typed went to the new pane");
    send(&ctl, "pane a\n");
    until("the tab named is shown", || screen().starts_with("i-am-a"));
    // The tab shown goes: the next is shown; the last goes: the last there is now.
    fs::rename(&a, inner.0.join(".a")).unwrap();
    until_or("the next tab is shown", screen, || screen().starts_with("i-am-d"));
    fs::rename(&d, inner.0.join(".d")).unwrap();
    until_or("the last tab is shown", screen, || screen().starts_with("i-am-b"));
}

#[test]
fn the_prefix_shows_the_menu_in_a_pane_of_its_own_and_runs_the_entry_as_the_keys_script() {
    let (outer, inner) = (Session::new("menuouter"), Session::new("menuinner"));
    let keys = inner.0.join(".keys");
    // The menu as `fux lib` installs it, on a prefix of the test's own (the default prefix is the picker).
    key_script(&keys, "C-b", "#!/bin/sh\nexec \"$(fux lib)/menu\" \"$(readlink keys)/C-b.d\"\n");
    key_script(&keys, "C-b.d/n", "#!/bin/sh\n# next tab\n# group: Tabs\necho next\n");
    key_script(&keys, "C-b.d/x/y", "#!/bin/sh\n# yes\nprintf 'echo by-y\\r' 1<>pane/in\n");
    fs::write(keys.join("C-b.d/x/.about"), "deeper\n# group: More\n").unwrap();
    // A folder of keys is data, not a key: its key goes to the pane.
    fs::create_dir_all(keys.join("v")).unwrap();
    inner.start("one", &["sh", "-c", "echo i-am-one; exec sh"]);
    let two = inner.start("two", &["sh", "-c", "echo i-am-two; exec sh"]);
    let view = outer.start("view", &viewer(&inner, &keys));
    let screen = || read(&view.join("shown/screen"));
    until("the first tab is shown", || screen().starts_with("i-am-one"));
    let scratch = || {
        let names = fs::read_dir(&inner.0).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap());
        names.filter(|name| name.starts_with(".ui.") || name.starts_with(".pick.")).collect::<Vec<_>>()
    };
    let asked = Instant::now();
    send(&view.join("in"), "\x02");
    until_or("the menu is drawn", screen, || {
        let s = screen();
        s.contains(" C-b …") && s.contains(" Tabs\n") && s.contains("n  next tab") && s.contains("x  deeper…")
    });
    eprintln!("the menu was drawn {} ms after the prefix", asked.elapsed().as_millis());
    // Its pane is in a dot-named workspace of the session: no tab of any.
    assert!(scratch().iter().any(|name| name.starts_with(".ui.")), "{:?}", scratch());
    send(&view.join("in"), "n");
    until("the entry ran and the menu is gone", || screen().starts_with("i-am-two") && scratch().is_empty());
    // Keys typed at once go through a submenu to its entry, which runs in the key's folder.
    send(&view.join("in"), "\x02xy");
    until_or("the entry of the submenu ran", screen, || read(&two.join("shown/screen")).contains("\nby-y\n"));
    // A key with no entry ends the menu and is typed nowhere; a folder of keys is no key.
    send(&view.join("in"), "\x02");
    until("the menu is drawn again", || screen().contains(" C-b …"));
    send(&view.join("in"), "q");
    until("the menu is gone", || scratch().is_empty() && screen().starts_with("i-am-two"));
    send(&view.join("in"), "echo v''v\r");
    until_or("the keys went to the pane", screen, || screen().contains("\nvv\n"));
    assert!(!screen().contains("q"), "{}", screen());
}

#[test]
fn the_default_prefix_shows_the_tabs_and_a_key_acts_on_the_one_chosen() {
    // The default keys: C-b shows the picker in a pane of its own, on the tab shown. Enter goes to the
    // tab chosen, by its name though the name is a number (here `1` is the second tab, not the
    // first); a key of C-b.d/ runs on the row chosen, typed ahead in one write; esc leaves; and the
    // picker leaves nothing behind.
    let (outer, inner) = (Session::new("pickouter"), Session::new("pickinner"));
    let keys = inner.0.join(".keys");
    fs::create_dir_all(&inner.0).unwrap();
    assert!(
        Command::new("cp").arg("-R").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/keys")).arg(&keys).ended().success()
    );
    // (Born in this order: the viewer's order, the picker's numbers.)
    for name in ["3", "1", "two"] {
        inner.start(name, &["sh", "-c", &format!("echo i-am-{name}; exec cat")]);
        std::thread::sleep(Duration::from_millis(20));
    }
    let view = outer.start("view", &viewer(&inner, &keys));
    let screen = || read(&view.join("shown/screen"));
    // (What the picker says went wrong, in the viewer's home, with the screen.)
    let log = outer.root().join("home/.cache/fux-keys/picker.log");
    let seen = || format!("{}\npicker.log: {:?}", screen(), read(&log));
    let scratch = || {
        let names = fs::read_dir(&inner.0).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap());
        names.filter(|name| name.starts_with(".ui.") || name.starts_with(".pick.")).collect::<Vec<_>>()
    };
    until("the first tab is shown", || screen().starts_with("i-am-3"));
    send(&view.join("in"), "\x02");
    until_or("the picker is drawn", screen, || screen().contains("main · 1/3") && screen().contains("│i-am-3"));
    assert!(scratch().iter().any(|name| name.starts_with(".ui.")), "{:?}", scratch());
    send(&view.join("in"), "/1\r");
    until_or("the tab named 1 is shown", seen, || screen().starts_with("i-am-1"));
    // A newly sized viewer can resize the hidden tab without switching to it.
    let two = inner.0.join("main/two");
    send(&two.join("ctl"), "resize 40 12\n");
    until("the hidden tab has a different size", || fact(&two, "size") == "40 12");
    send(&view.join("ctl"), "resize 73 20\n");
    until("the viewer has the new size", || fact(&view, "size") == "73 20");
    send(&view.join("in"), "\x02\x1b[Br");
    until_or("the hidden tab took the viewer's size", seen, || fact(&two, "size") == "73 20");
    until_or("resize leaves the previous tab shown", seen, || scratch().is_empty() && screen().starts_with("i-am-1"));
    // One write: the prefix, down (to `two`), x and y. `two` is closed, the tab shown stays.
    send(&view.join("in"), "\x02\x1b[Bxy");
    until_or("the row chosen is closed", seen, || !inner.0.join("main/two").exists());
    until_or("the tab shown is shown again", screen, || {
        screen().starts_with("i-am-1") && !screen().contains("/ filter")
    });
    assert!(inner.0.join("main/1").exists() && inner.0.join("main/3").exists());
    // Esc leaves; no key of the picker's reached the tab.
    send(&view.join("in"), "\x02");
    until_or("the picker is drawn again", screen, || screen().contains("main · 2/2"));
    send(&view.join("in"), "\x1b");
    until_or(
        "the picker is gone, and its scratch",
        || format!("{:?} {}", scratch(), screen()),
        || scratch().is_empty() && screen().starts_with("i-am-1"),
    );
    assert_eq!(read(&inner.0.join("main/1/shown/screen")).trim_end(), "i-am-1");
}

/// A key's script of a test's own keys: a file `keys/NAME`, run as it is.
fn key_script(keys: &Path, name: &str, text: &str) {
    let path = keys.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    assert!(Command::new("chmod").arg("755").arg(&path).ended().success());
}

#[test]
fn fux_lib_installs_its_scripts_once_in_one_step() {
    let session = Session::new("lib");
    let lib = || PathBuf::from(String::from_utf8(session.fux().arg("lib").run().stdout).unwrap().trim());
    let installed = lib();
    assert_eq!(installed.parent(), Some(session.root().join("config/fux/lib").as_path()));
    let name = installed.file_name().unwrap().to_string_lossy().into_owned();
    let hash = name.strip_prefix(concat!(env!("CARGO_PKG_VERSION"), "-")).unwrap_or_default();
    assert!(hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
    // Every file of the repository's `lib/`, as it is there, executable.
    use std::os::unix::fs::PermissionsExt;
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/lib")).unwrap().flatten() {
        let script = installed.join(entry.file_name());
        assert_eq!(fs::read(&script).unwrap(), fs::read(entry.path()).unwrap(), "{}", script.display());
        assert_eq!(fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755);
    }
    // There, it is printed and not written again; and no staging folder is left.
    let here = stamp_of(&installed, "here");
    assert!(lib() == installed && stamp_of(&installed, "here") == here);
    let left: Vec<_> = fs::read_dir(installed.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, [installed.file_name().unwrap()]);
}

#[test]
fn a_holder_whose_ctl_is_gone_leaves_at_once_and_writes_no_state() {
    // As `close` wakes it: `in` removed, then `ctl` opened, removed, and a line end written.
    let session = Session::new("sentinel");
    let pane = session.start("p", &["sh", "-c", "echo ready; exec sleep 600"]);
    until("the pane is ready", || read(&pane.join("shown/screen")).contains("ready"));
    let program = fact(&pane, "pid");
    fs::remove_file(pane.join("in")).unwrap();
    let mut ctl = fs::OpenOptions::new().read(true).write(true).open(pane.join("ctl")).unwrap();
    fs::remove_file(pane.join("ctl")).unwrap();
    ctl.write_all(b"\n").unwrap();
    let waited = session.fux().arg("wait").arg(&pane).run();
    assert_eq!(String::from_utf8_lossy(&waited.stdout), format!("pid {program}\nstate lost\n"));
    until("the kernel hung up the program", || !alive(&program));
}

#[test]
fn closing_a_pane_ends_it_at_once() {
    let session = Session::new("close");
    let pane = session.start("one", &["sh", "-c", "printf ONE_READY; exec sleep 600"]);
    until("the pane is ready", || read(&pane.join("shown/screen")).contains("ONE_READY"));
    // `C-b x y` as a viewer runs it: in a folder whose `pane` and `session` lead to the pane and its session.
    let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    let closed_gone = || {
        fs::read_dir(&session.0)
            .unwrap()
            .filter_map(Result::ok)
            .all(|e| !e.file_name().to_string_lossy().starts_with(".closed."))
    };
    let here = session.0.join(".close");
    fs::create_dir_all(&here).unwrap();
    std::os::unix::fs::symlink(&pane, here.join("pane")).unwrap();
    std::os::unix::fs::symlink(&session.0, here.join("session")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("keys/C-b.d/x/y");
    let program = pid_of(&pane).to_string();
    let closed = session.command("sh").arg(script).current_dir(&here).env("PATH", &path).run();
    assert!(closed.status.success(), "{closed:?}");
    // The program is hung up, and the folder goes.
    until("the program was hung up", || !alive(&program));
    until("the pane closed and its folder was reaped", || !pane.exists() && closed_gone());
}

#[test]
fn a_menu_left_by_a_key_with_no_name_in_a_session_whose_path_has_a_blank_removes_only_its_own() {
    // The session is `work sessions`, beside a folder `work`: what the menu removes as it leaves
    // is its own scratch, whole paths, and never the sibling a path cut at its blank would name.
    let session = Session::new("menublank");
    let (spaced, sibling) = (session.root().join("work sessions"), session.root().join("work"));
    fs::create_dir_all(sibling.join("kept")).unwrap();
    fs::create_dir_all(spaced.join("main")).unwrap();
    let keys = spaced.join(".keys");
    key_script(&keys, "C-b.d/n", "#!/bin/sh\n# next tab\necho next\n");
    let folder = spaced.join(".view.tests0/1");
    fs::create_dir_all(&folder).unwrap();
    for (name, to) in [("session", spaced.clone()), ("keys", keys.clone()), ("workspace", spaced.join("main"))] {
        std::os::unix::fs::symlink(to, folder.join(name)).unwrap();
    }
    let bin = Path::new(env!("CARGO_BIN_EXE_fux")).parent().unwrap().display().to_string();
    let mut menu = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/menu"));
    menu.arg(keys.join("C-b.d")).current_dir(&folder).env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()));
    let menu = menu.stdin(Stdio::null()).stdout(Stdio::piped()).begin();
    let mut said = String::new();
    let mut out = locked(&menu.child).stdout.take().unwrap();
    while !said.ends_with('\n') {
        let mut byte = [0; 1];
        assert_eq!(out.read(&mut byte).unwrap(), 1, "the menu ended before it said what to show: {said:?}");
        said.push(char::from(byte[0]));
    }
    let pane = PathBuf::from(said.trim_end().strip_prefix("show ").unwrap_or_else(|| panic!("{said:?}")));
    until("the menu is drawn", || read(&pane.join("shown/screen")).contains("next tab"));
    // (An arrow in the old form: a sequence that is no entry's key, and no name.)
    send(&pane.join("in"), "\x1b[A");
    assert!(menu.end().success());
    assert!(sibling.join("kept").is_dir(), "the menu removed a folder that is not its own");
    let left: Vec<_> = fs::read_dir(&spaced).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    assert!(left.iter().all(|name| !name.starts_with(".ui.") && !name.starts_with(".pick.")), "{left:?}");
}

#[test]
fn history_that_cannot_be_put_aside_is_kept_whole_and_its_round_fails_until_it_can_be() {
    // `history.1` is a folder with something in it: `history` cannot be renamed to it. Nothing of
    // `history` is lost meanwhile, and no round ends well (`generation` stays odd) until it can be.
    let session = Session::new("aside");
    let flood = "until [ -e \"$PANE/.go\" ]; do sleep 0.02; done; seq 1 1000000; echo D''ONE; exec cat";
    let pane = session.start("p", &["sh", "-c", flood]);
    fs::create_dir_all(pane.join("history.1/blocked")).unwrap();
    fs::write(pane.join(".go"), "").unwrap();
    until("the holder says history cannot be written", || read(&pane.join("log")).contains("history"));
    assert!(read(&pane.join("history")).starts_with("1\n2\n"), "history was cut");
    let odd = |pane: &Path| fact(pane, "generation").parse::<u64>().is_ok_and(|n| n % 2 == 1);
    assert!(odd(&pane), "a round that could not write history ended well");
    fs::remove_dir_all(pane.join("history.1")).unwrap();
    until_or(
        "a later round puts history aside and ends well",
        || fact(&pane, "generation"),
        || !odd(&pane) && read(&pane.join("main/screen")).contains("DONE"),
    );
    let all = read(&pane.join("history.1")) + &read(&pane.join("history"));
    // (The last of the lines are on the screen.)
    let lines = all.lines().enumerate().take_while(|(n, line)| *line == (n + 1).to_string()).count();
    assert!(lines == all.lines().count() && lines > 990_000, "history lost lines: {lines} in order");
}

#[test]
fn a_text_whose_marks_cannot_be_written_or_whose_history_cannot_be_read_fails() {
    let session = Session::new("textmarks");
    let pane = session.start("p", &["sh", "-c", "seq 1 100; printf '\\033]133;A\\007r''eady\\n'; exec cat"]);
    until("the program has printed and marked", || {
        read(&pane.join("shown/screen")).contains("ready") && !read(&pane.join("marks")).is_empty()
    });
    let text = |marks: &Path| {
        let mut text = session.command(concat!(env!("CARGO_MANIFEST_DIR"), "/lib/text"));
        text.arg(&pane).arg(session.root().join("text")).arg(marks).stdout(Stdio::null()).ended().code()
    };
    assert_eq!(text(&session.root().join("marks")), Some(0));
    assert_eq!(text(&session.root().join("no/marks")), Some(1), "marks into a folder that is not there");
    // (Linux has a device that is always full.)
    if cfg!(target_os = "linux") {
        assert_eq!(text(Path::new("/dev/full")), Some(1), "marks onto a full device");
    }
    // An absent `history.1` is none; a `history` that is there and cannot be read fails the read.
    let history = pane.join("history");
    assert!(!pane.join("history.1").exists() && read(&history).starts_with("1\n"));
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&history, fs::Permissions::from_mode(0o000)).unwrap();
    // (Unless the tests run with every right, as root.)
    if fs::File::open(&history).is_err() {
        assert_eq!(text(&session.root().join("marks")), Some(1), "a text without its unreadable history");
    }
}

#[test]
fn every_key_goes_to_a_pane_a_script_shows_and_the_panes_shown_are_a_stack() {
    let (outer, inner) = (Session::new("shownouter"), Session::new("showninner"));
    let keys = inner.0.join(".keys");
    for (name, text) in [
        ("C-b", include_str!("../keys/C-b")),
        (".picker", include_str!("../keys/.picker")),
        (".go", include_str!("../keys/.go")),
        ("C-b.d/C-b", include_str!("../keys/C-b.d/C-b")),
    ] {
        key_script(&keys, name, text);
    }
    // A script that shows a pane of its own and then another, and waits for the first to end. Each
    // ends at a line typed into it.
    let twice = r#"#!/bin/sh
s=$(readlink session); ui=$(mktemp -d "$s/.ui.XXXXXX") || exit 1
one=$(fux start "$ui/" -- sh -c 'echo f''irst; read x') && two=$(fux start "$ui/" -- sh -c 'echo s''econd; read x')
echo "show $one"; echo "show $two"
fux wait "$one" > "$s/.one"; fux wait "$two" > "$s/.two"; rm -rf "$ui"
"#;
    key_script(&keys, "k", twice);
    let one = inner.start("one", &["sh", "-c", "stty -echo; echo i-am-one; exec cat -v"]);
    let view = outer.start("view", &viewer(&inner, &keys));
    let screen = || read(&view.join("shown/screen"));
    let scratch = || {
        let names = fs::read_dir(&inner.0).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap());
        names.filter(|name| name.starts_with(".ui.") || name.starts_with(".pick.")).collect::<Vec<_>>()
    };
    until("the tab is shown", || screen().starts_with("i-am-one"));
    // The prefix twice: the second is the picker's key, and its script sends one prefix to the tab.
    send(&view.join("in"), "\x02");
    until_or("the picker is drawn", screen, || screen().contains("C-b send C-b"));
    send(&view.join("in"), "\x02");
    until_or(
        "the picker is gone",
        || format!("{:?}", scratch()),
        || scratch().is_empty() && screen().starts_with("i-am-one"),
    );
    send(&view.join("in"), "\r");
    until_or(
        "the tab's program has its line",
        || read(&one.join("shown/screen")),
        || read(&one.join("shown/screen")).contains("\n^B\n"),
    );
    assert_eq!(read(&one.join("shown/screen")).matches("^B").count(), 1);
    // The second is shown over the first; when it ends, the first again; when that ends, the tab.
    // Nothing is hung up: each ends as its program does.
    send(&view.join("in"), "k");
    until_or("the second pane is shown", screen, || screen().starts_with("second"));
    send(&view.join("in"), "\r");
    until_or("the first pane is shown again", screen, || screen().starts_with("first"));
    assert!(read(&inner.0.join(".one")).is_empty(), "the first pane ended under the second");
    send(&view.join("in"), "\r");
    until_or(
        "both are gone and the tab is shown",
        || format!("{:?} {}", scratch(), screen()),
        || scratch().is_empty() && screen().starts_with("i-am-one"),
    );
    for pane in [".one", ".two"] {
        assert!(read(&inner.0.join(pane)).ends_with("\nstate exited 0\n"), "{pane}: {}", read(&inner.0.join(pane)));
    }
}

#[test]
fn wait_on_a_pane_whose_holder_died_in_a_round_says_its_state_is_lost() {
    // A holder killed while `generation` was odd: the `state` there is of no whole round.
    let session = Session::new("waitodd");
    let pane = session.start("p", &["cat"]);
    let holder = fact(&pane, "holder");
    assert!(Command::new("kill").args(["-KILL", &holder]).ended().success());
    until("the holder is gone", || !alive(&holder));
    // (As it had made `generation` odd for a round that was to write this, and never ended.)
    fs::write(pane.join("generation"), "3\n").unwrap();
    fs::write(pane.join("state"), "exited 0\n").unwrap();
    let waited = session.fux().arg("wait").arg(&pane).run();
    assert_eq!(String::from_utf8_lossy(&waited.stdout), format!("pid {}\nstate lost\n", fact(&pane, "pid")));
}

#[test]
fn what_holders_killed_at_any_moment_leave_is_still_the_closed_world() {
    // FORMAT.md §6's `kill -9` loop: panes are started, and each holder is killed with SIGKILL at
    // another moment (as it is born, after its first round, in a flood of rounds and history, at
    // rest). What is left is fux's, every name in its place, and each is lost to `fux wait`.
    let session = Session::new("crash");
    let mut panes = Vec::new();
    for n in 0..16u64 {
        let (name, pane) = (format!("c{n}"), session.0.join(format!("main/c{n}")));
        let mut start = session.fux();
        start.args(["start", &name, "--", "sh", "-c", "seq 1 100000; echo f''looded; exec cat"]);
        let start = start.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).begin();
        until("the holder is there", || fact(&pane, "holder").parse::<u32>().is_ok());
        let generation = || fact(&pane, "generation").parse::<u64>().unwrap_or(0);
        match n % 4 {
            0 => {}
            1 => until("the first round is written", || generation() >= 2),
            // (A round past the first, or the flood's end: a slow machine writes the flood in fewer rounds.)
            2 => until("rounds of the flood are written", || {
                generation() >= 4 || read(&pane.join("main/screen")).contains("flooded")
            }),
            _ => until("the flood is over", || read(&pane.join("main/screen")).contains("flooded")),
        }
        let holder = fact(&pane, "holder");
        assert!(Command::new("kill").args(["-KILL", &holder]).ended().success());
        until("the holder is gone", || !alive(&holder));
        start.end();
        panes.push(pane);
    }
    let wrong = world::closed_world(&session.0, Some(&session.root().join("config/fux")), true);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // A dot-name planted in one of those panes is a stranger to this check; in a script's own pane
    // (`.ui.X/`) or a closed one, to every check.
    let (ui, closed) = (session.0.join(".ui.STRAY1"), session.0.join(".closed.STRAY1"));
    let planted = [panes[0].join(".stray"), ui.join("p/.stray"), closed.join("pane/.stray")];
    for stray in &planted {
        fs::create_dir_all(stray.parent().unwrap()).unwrap();
        fs::write(stray, "").unwrap();
    }
    for (strict, found) in [(true, 3), (false, 2)] {
        let wrong = world::closed_world(&session.0, None, strict).join("\n");
        let named = planted.iter().filter(|stray| wrong.contains(&*stray.to_string_lossy())).count();
        assert_eq!((named, wrong.lines().count()), (found, found), "strict {strict}: {wrong}");
    }
    fs::remove_file(&planted[0]).unwrap();
    fs::remove_dir_all(ui).unwrap();
    fs::remove_dir_all(closed).unwrap();
    for pane in panes {
        let waited = session.fux().arg("wait").arg(&pane).run();
        let said = String::from_utf8_lossy(&waited.stdout).into_owned();
        // (One killed before its `run` was written is no pane, and refused.)
        let refused = !waited.status.success() && !pane.join("run").exists();
        assert!(said.ends_with("\nstate lost\n") || refused, "{}: {said}", pane.display());
    }
}

#[test]
fn a_link_a_pane_prints_is_one_run_in_its_row_and_its_viewer_ends_it_and_a_file_of_someones_own_draws_none() {
    let link = "\x1b]8;;https://fux.example/x\x1b\\";
    let fake = Fake::new(
        "links",
        "printf 'a\\033]8;x=1;https://fux.example/x\\033\\\\linked\\033]8;;\\007b'; exec cat",
        (0, 0),
    );
    until("the viewer draws the link", || fake.written().contains(link));
    let styled = read(&fake.inner.0.join("main/one/shown/screen.styled"));
    assert_eq!(styled.lines().next(), Some(&*format!("a{link}linked\x1b]8;;\x1b\\b")));
    assert_eq!(read(&fake.inner.0.join("main/one/shown/screen")).lines().next(), Some("alinkedb"));
    // Its own row's link, written over by a file of someone's own making: one whose link does not end in its row,
    // and one over the bound, draw text and no link.
    let screen = fake.inner.0.join("main/one/main");
    let rows = format!("\x1b]8;;https://evil.example\x1b\\open\nz{}\n", "\x1b]8;;http://e\x1b\\x".repeat(700));
    fs::write(screen.join("screen.styled"), rows).unwrap();
    fs::write(fake.inner.0.join("main/one/generation"), "1000000\n").unwrap();
    until("the viewer draws the file", || fake.written().contains("open"));
    let written = fake.written();
    assert!(!written.contains("evil") && !written.contains("http://e"), "{written:?}");
    // Every link the viewer opens it ends before its frame ends, and it ends one as it leaves.
    let all = fake.written.clone();
    fake.quit();
    let (written, open) = (String::from_utf8_lossy(&all.lock().unwrap()).into_owned(), std::cell::Cell::new(false));
    for part in written.split("\x1b]8;;").skip(1) {
        assert!(!open.replace(!part.starts_with('\x1b')) || part.starts_with('\x1b'), "{written:?}");
        let between = part.split_once("\x1b\\").map_or("", |(_, rest)| rest);
        assert!(!open.get() || !between.contains("\x1b[?2026l"), "{written:?}");
    }
    assert!(!open.get() && written.rsplit("\x1b]8;;").next().is_some_and(|last| last.starts_with("\x1b\\\x1b[?2031l")));
}

#[test]
fn a_sixel_picture_is_kept_as_a_file_and_drawn_only_on_a_sixel_terminal() {
    let pic = "0;1q\"1;1;20;20#0;2;100;0;0!20~-!20~-!20~-!20B";
    let prog = format!("stty raw -echo; printf '\\033P{pic}\\033\\\\after'; exec cat");

    // On a terminal that advertises sixel (DA1 `4`) and a cell size (`CSI 16 t`), the viewer draws it.
    let fake = Fake::new("sixel", &prog, (0, 0));
    let pane = fake.inner.0.join("main/one");
    until("the picture file is written", || pane.join("pic-1.sixel").is_file());
    assert_eq!(read(&pane.join("shown/pictures")), "pic-1.sixel 0 0 2 1 10 20\n");
    assert_eq!(read(&pane.join("pic-1.sixel")), format!("\x1bP{pic}\x1b\\"));
    fake.send(&["\x1b[6;20;10t\x1b[?62;4;22c"]);
    until("the viewer draws the sixel picture", || fake.written().contains(&format!("\x1bP{pic}\x1b\\")));
    // Erasing the screen removes `pic-1.sixel` and clears `shown/pictures`.
    send(&pane.join("in"), "\x1b[2J");
    until("the picture is removed", || {
        !pane.join("pic-1.sixel").exists() && read(&pane.join("shown/pictures")).is_empty()
    });
    // A symlinked `.sixel` file is never followed by the viewer.
    let secret = fake.inner.root().join("secret.sixel");
    fs::write(&secret, format!("\x1bP{pic}\x1b\\")).unwrap();
    std::os::unix::fs::symlink(&secret, pane.join("pic-9.sixel")).unwrap();
    fs::write(pane.join("main/pictures"), "pic-9.sixel 0 0 2 1 10 20\n").unwrap();
    fs::write(pane.join("main/screen.styled"), "linked-check\n").unwrap();
    fs::write(pane.join("generation"), "1000000\n").unwrap();
    until("the viewer draws the updated screen", || fake.written().contains("linked-check"));
    assert_eq!(fake.written().matches(&format!("\x1bP{pic}\x1b\\")).count(), 1);
    fake.quit();

    // On a terminal whose DA1 does not advertise sixel, the viewer draws the text and no sixel.
    let plain = Fake::new("nosixel", &prog, (0, 0));
    let pane2 = plain.inner.0.join("main/one");
    until("the picture file is written", || pane2.join("pic-1.sixel").is_file());
    plain.send(&["\x1b[6;20;10t\x1b[?62;22c"]);
    until("the text below the picture is drawn", || plain.written().contains("after"));
    assert!(!plain.written().contains("\x1bP0;1q"), "{:?}", plain.written());
    plain.quit();
}
