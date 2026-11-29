//! A program that is not fux and carries it, as koh does: fux's command line is under its word
//! `fux`, and the word `hold`, by which fux starts a pane's holder as the program it runs in, is
//! fux's too. Run by `cargo test` it is the test of that (`main` is its own: no test harness), and
//! it runs whatever words it is given there: they are a filter's, of the tests that have names.
#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Output, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

mod world;

/// A variable of the test's own: set, this program was run by the test (or by the fux in it), and its
/// words are a program's. (Not set, `cargo test hold` has given it a filter and no word of fux's.)
const CARRIED: &str = "CARRIED";

fn main() -> ExitCode {
    if std::env::var_os(CARRIED).is_none() {
        return test();
    }
    let words: Vec<OsString> = std::env::args_os().skip(1).collect();
    match words.first().and_then(|word| word.to_str()) {
        Some("fux") => fux::command(words.into_iter().skip(1)),
        Some("hold") => fux::command(words),
        _ => ExitCode::from(2),
    }
}

fn test() -> ExitCode {
    let me = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir();
    let root = tmp.canonicalize().unwrap_or(tmp).join(format!("fux-carrier-{}", std::process::id()));
    type Test = fn(&Path, &Path) -> Result<(), String>;
    let tests: [(&str, Test); 1] = [("carries", carries)];
    static CURRENT: AtomicUsize = AtomicUsize::new(0);
    static RUNNING: Mutex<bool> = Mutex::new(true);
    let mut args = std::env::args().skip(1);
    let (mut list, mut exact, mut filters, mut skips) = (false, false, Vec::new(), Vec::new());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => list = true,
            "--exact" => exact = true,
            "--skip" => {
                if let Some(skip) = args.next() {
                    skips.push(skip);
                }
            }
            flag if flag.starts_with("--skip=") => skips.push(flag.trim_start_matches("--skip=").to_string()),
            "--test-threads" | "--format" | "--color" | "--logfile" => {
                args.next();
            }
            flag if flag.starts_with('-') => (),
            _ => filters.push(arg),
        }
    }
    let matches = |name: &str, f: &str| if exact { name == f } else { name.contains(f) };
    if list {
        for (name, _) in tests {
            if (filters.is_empty() || filters.iter().any(|f| matches(name, f)))
                && !skips.iter().any(|s| matches(name, s))
            {
                println!("{name}: test");
            }
        }
        return ExitCode::SUCCESS;
    }
    let scratch = root.clone();
    std::thread::spawn(move || {
        let limit = std::env::var("TEST_LIMIT").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
        std::thread::sleep(Duration::from_secs(limit));
        *RUNNING.lock().unwrap() = false;
        let name = tests.get(CURRENT.load(Ordering::Relaxed)).unwrap().0;
        eprintln!("carrier: {name}: not over in {limit} s");
        let _ = clean(&scratch);
        std::process::exit(124);
    });
    let mut failed = !clean(&root);
    for (i, (name, test)) in tests.into_iter().enumerate() {
        if (!filters.is_empty() && !filters.iter().any(|f| matches(name, f))) || skips.iter().any(|s| matches(name, s))
        {
            continue;
        }
        CURRENT.store(i, Ordering::Relaxed);
        let dir = root.join(name);
        let made = {
            let guard = RUNNING.lock().unwrap();
            if !*guard {
                drop(guard);
                std::thread::park();
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())
        };
        let wrong = made.and_then(|()| test(&me, &dir)).err();
        match &wrong {
            None => println!("test {name} ... ok"),
            Some(why) => eprintln!("test {name} ... FAILED\n{why}"),
        }
        failed |= wrong.is_some();
    }
    failed |= !clean(&root);
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn clean(root: &Path) -> bool {
    until("remove test folders", || match std::fs::remove_dir_all(root) {
        Ok(()) => true,
        Err(e) => e.kind() == ErrorKind::NotFound,
    })
    .inspect_err(|why| eprintln!("{}: {why}", root.display()))
    .is_ok()
}

/// A file's text, read without waiting.
fn read(path: &Path) -> String {
    let mut text = String::new();
    let _ = fuxix::open(path, false).and_then(|mut file| file.read_to_string(&mut text));
    text
}

/// This program with some words, where nothing of whoever runs the tests is found.
fn carried(me: &Path, root: &Path, words: &[&str]) -> Command {
    let mut command = Command::new(me);
    command.args(words).stdin(Stdio::null()).env_remove("COLUMNS").env_remove("LINES");
    command.env("XDG_RUNTIME_DIR", root).env("XDG_CONFIG_HOME", root).env("HOME", root).env(CARRIED, "1");
    command
}

/// Waits, twenty seconds at most, until `done` says so.
fn until(what: &str, mut done: impl FnMut() -> bool) -> Result<(), String> {
    let by = Instant::now() + Duration::from_secs(20);
    while !done() {
        check(Instant::now() < by, format!("not in 20 s: {what}"))?;
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn check(right: bool, wrong: String) -> Result<(), String> {
    if right { Ok(()) } else { Err(wrong) }
}

fn carries(me: &Path, root: &Path) -> Result<(), String> {
    let carried = |words: &[&str]| -> Result<Output, String> {
        let mut command = carried(me, root, &["fux"]);
        command.args(words).output().map_err(|e| format!("{command:?}: {e}"))
    };
    let said = |out: &Output| format!("{:?}", (out.status, String::from_utf8_lossy(&out.stderr)));

    // `start` under that word starts a pane: the folder it prints is the one named, by a path.
    let pane = root.join("work").join("pane");
    let name = pane.to_str().ok_or("the temporary directory is not text")?;
    let out = carried(&["start", name, "--", "sleep", "30"])?;
    check(out.status.success(), format!("start failed: {}", said(&out)))?;
    check(String::from_utf8_lossy(&out.stdout).trim_end() == name, format!("start printed {:?}", out.stdout))?;

    // The pane's holder is this program, with the word `hold`: there is no `fux` to be it.
    let holder = read(&pane.join("holder"));
    let holder = holder.trim_end().parse::<u32>().map_err(|_| format!("no holder in `holder`: {holder:?}"))?;
    let mut ps = Command::new("ps");
    ps.args(["-ww", "-o", "args=", "-p", &holder.to_string()]).env_remove("COLUMNS").stdin(Stdio::null());
    let line = String::from_utf8_lossy(&ps.output().map_err(|e| format!("ps: {e}"))?.stdout).into_owned();
    check(line.starts_with(&format!("{} hold ", me.display())), format!("the holder {holder} is: {line:?}"))?;
    check(me.file_name().is_some_and(|name| name != "fux"), format!("{}: the test is to be no fux", me.display()))?;

    // It holds the pane's lock (the `start` that took it has ended), for as long as it lives.
    // (`kill` hangs the program up, which ends a `sleep`, and `wait` returns when the lock is free.)
    let folder = fuxix::open(&pane, false).map_err(|e| format!("{name}: {e}"))?;
    check(folder.try_lock_shared().is_err(), "nobody holds the lock of a pane that runs".into())?;
    let mut ctl = fuxix::open(pane.join("ctl"), true).map_err(|e| format!("{name}/ctl: {e}"))?;
    ctl.write_all(b"kill\n").map_err(|e| format!("{name}/ctl: {e}"))?;
    let out = carried(&["wait", name])?;
    let ended = String::from_utf8_lossy(&out.stdout).into_owned();
    check(out.status.success() && ended.ends_with("state killed 1\n"), format!("wait: {ended:?} {}", said(&out)))?;
    check(folder.try_lock_shared().is_ok(), "the lock is still held after the holder has gone".into())?;

    // What the pane left, in its workspace of the test's folder, is fux's: every name in its place.
    let wrong = world::closed_world(root, None, true);
    check(wrong.is_empty(), wrong.join("\n"))?;

    // The usage names fux, whatever the program is: after the program's own word it reads as it is typed.
    let out = carried(&["nothing"])?;
    let usage = String::from_utf8_lossy(&out.stderr).into_owned();
    check(!out.status.success() && usage.starts_with("fux: usage:\nfux dir "), format!("usage: {}", said(&out)))
}
