//! fux: a terminal multiplexer that is a view over directories. A pane is a
//! directory kept by one small process; a workspace is a folder of panes;
//! the viewer and every other client only read and write files.
#![forbid(unsafe_code)]

/// The folder of a session (in the runtime or cache directory) and of the keys (in the config directory).
const FOLDER: &str = "fux";
/// What `TERM_PROGRAM` says in a pane.
pub const TERM_PROGRAM: &str = "fux";
/// The number a carrier of pane folders compares: raised when a reader of a folder written by the fux before
/// would misread one this fux writes (a file's meaning or shape changed, a file a reader needs gone), and not
/// when a file is added.
pub const FORMAT: u32 = 3;

mod holder;
mod keys;
#[cfg(test)]
mod tests;
mod view;

// The emulator and the system calls are crates of their own, under the names this one calls them by.
use fux_vt::{self as term, width};
use fuxix as sys;

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "\
fux dir                         print the default session's directory
fux start [PANE] [-- PROGRAM…]  start a pane; PANE is NAME (in main), WORKSPACE/NAME or WORKSPACE/, and not one that is there
fux wait PANE-DIRECTORY         wait until the pane's holder is gone; print its program's pid (0: none) and its state (lost: none)
fux lib                         install fux's scripts (here, text, close, held, …) if they are not there; print their directory
fux view [WORKSPACE [KEYS]]     show a workspace's panes as tabs (default: main), with the key scripts of KEYS
fux --help                      this summary and the complete guide (for people, scripts and agents)
WORKSPACE (and what PANE has before its last /) is a name in the default session, or a directory's path if it begins with / or .";
/// The single help page for people, scripts and agents; every command on it is run by `tools/help-agents.sh`.
const HELP: &str = include_str!("help.txt");

/// Why a command failed, and the status it ends with: for a program `start` could not start, 127 when the
/// system says there is no such file and 126 for any other reason; 1 for anything else.
struct Failed(u8, String);
impl From<String> for Failed {
    fn from(why: String) -> Self {
        Failed(1, why)
    }
}
impl From<&str> for Failed {
    fn from(why: &str) -> Self {
        Failed(1, why.into())
    }
}

/// A variable of the environment that is set and not empty, as a path.
fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The folder of the keys and of fux's scripts: `$XDG_CONFIG_HOME/fux`, else `~/.config/fux`.
fn config() -> Option<PathBuf> {
    var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config"))).map(|config| config.join(FOLDER))
}

/// fux's own scripts, every file of `lib/` by its name: what `fux lib` installs.
const LIB: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/lib.rs"));

/// Which scripts these are: the crate's version, `-`, and 8 hex digits of a hash (FNV-1a) of their names and bytes.
fn lib_version() -> String {
    let bytes = LIB.iter().flat_map(|(name, script)| name.bytes().chain([0]).chain(script.iter().copied()).chain([0]));
    let hash = bytes.fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    format!("{}-{hash:08x}", env!("CARGO_PKG_VERSION"))
}

/// Installs this build's scripts as `CONFIG/lib/V`, unless that is there (it is never compared or rewritten),
/// and prints that folder. They are written into a folder of their own beside it, `.V.XXXXXX`, given the name in
/// one rename: whoever finds the name finds them all. Where another got there first, that one stays.
fn lib() -> Result<(), String> {
    let config = config().ok_or("no config directory: neither XDG_CONFIG_HOME nor HOME is set")?;
    let lib = std::path::absolute(config.join("lib")).map_err(|e| format!("{}: {e}", config.display()))?;
    let (version, fail) = (lib_version(), |path: &Path, e: std::io::Error| format!("{}: {e}", path.display()));
    let installed = lib.join(&version);
    if fs::symlink_metadata(&installed).is_err() {
        DirBuilder::new().mode(0o700).recursive(true).create(&lib).map_err(|e| fail(&lib, e))?;
        let staged = unique(&lib, &format!(".{version}.")).map_err(|e| fail(&lib, e))?;
        let write = |(name, script): &(&str, &[u8])| write_new_mode(&staged.join(name), script, 0o755);
        let written = LIB.iter().try_for_each(write).and_then(|()| fs::rename(&staged, &installed));
        if written.is_err() {
            let _ = fs::remove_dir_all(&staged);
        }
        match written {
            Err(e)
                if !matches!(e.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty) =>
            {
                return Err(fail(&installed, e));
            }
            _ => {}
        }
    }
    say(installed.as_os_str().as_bytes())
}

/// A folder made under a name no other has, as mkdtemp makes one: `PREFIX` and six letters or digits, in `dir` (the
/// owner's alone). Ten names are tried.
fn unique(dir: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    const SIGNS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut bits = [0; 60];
    sys::open("/dev/urandom", false)?.read_exact(&mut bits)?;
    let mut last = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    for six in bits.as_chunks::<6>().0 {
        let name: String = six
            .iter()
            .map(|bit| char::from(SIGNS.get(usize::from(*bit) % SIGNS.len()).copied().unwrap_or(b'x')))
            .collect();
        let folder = dir.join(format!("{prefix}{name}"));
        match DirBuilder::new().mode(0o700).create(&folder) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = e,
            made => return made.map(|()| folder),
        }
    }
    Err(last)
}

/// The default session's directory, the one a name is a name in: `$XDG_RUNTIME_DIR/fux`; else
/// `~/.cache/fux`. By its whole path. (Any other session is named by the paths of what is in it.)
fn session() -> Result<PathBuf, String> {
    let home = || var("HOME").map(|d| d.join(".cache").join(FOLDER));
    let dir = var("XDG_RUNTIME_DIR").map(|d| d.join(FOLDER)).or_else(home);
    let dir = dir.ok_or("no session directory: neither XDG_RUNTIME_DIR nor HOME is set")?;
    std::path::absolute(&dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The folder of the workspace an argument names. One that begins with `/` or `.` is a directory's
/// path, taken as it is; any other is a name, of a workspace of the default session, and refused as
/// `wrong` says if it is none.
fn workspace(named: &str, wrong: &str) -> Result<PathBuf, String> {
    match named {
        path if path.starts_with(['/', '.']) => Ok(path.into()),
        name if is_name(name) => Ok(session()?.join(name)),
        _ => Err(wrong.into()),
    }
}

/// Makes a workspace's folder if it is not there (the owner's alone), and gives its own whole path:
/// links followed, `..` as the system reads it. That holds when the way that led there (a link) is gone.
fn made(workspace: &Path) -> Result<PathBuf, String> {
    let made = DirBuilder::new().mode(0o700).recursive(true).create(workspace);
    made.and_then(|()| fs::canonicalize(workspace)).map_err(|e| format!("{}: {e}", workspace.display()))
}

/// A name fux will make: letters, digits, `.`, `_` and `-`, at most 64, not starting with `.` or `-`.
pub fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Text for a file a person reads with `cat`: control characters become `?`.
pub fn plain(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// Drops control characters and caps length at `max` characters (for status messages and titles).
pub(crate) fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// What tells one writing of a file from the next: its number, its time and its length.
pub type Meta = (u64, i64, i64, u64);

/// A file's `Meta` when present, or `None` when absent.
pub type Stamp = Option<Meta>;
pub fn stamp(file: fs::Metadata) -> Meta {
    (file.ino(), file.mtime(), file.mtime_nsec(), file.len())
}

/// Replaces a file in one step with mode `0o600` (`replace_mode`), so a reader sees the old one or the new one.
pub fn replace(name: impl AsRef<Path>, content: &[u8]) -> std::io::Result<()> {
    replace_mode(name.as_ref(), content, 0o600)
}

/// Replaces `name` atomically with `content` and Unix permission `mode`, cleaning up the staging file on error.
pub(crate) fn replace_mode(name: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    let new = staging(name);
    let replaced = write_new_mode(&new, content, mode).and_then(|()| fs::rename(&new, name));
    replaced.inspect_err(|_| _ = fs::remove_file(&new))
}

/// The name a file is put together under before it is given its own: `.NAME.new` in the same
/// folder (`main/.screen.new` for `main/screen`). A name that starts with a dot is no pane's, no
/// workspace's and no fact's: whoever lists a folder for what is in it passes it over.
pub fn staging(name: &Path) -> PathBuf {
    let mut new = std::ffi::OsString::from(".");
    new.push(name.file_name().unwrap_or_default());
    new.push(".new");
    name.with_file_name(new)
}

/// Writes a file anew (mode `0o600`): any existing entry goes first so links are never followed and FIFOs never block.
pub fn write_new(name: &Path, content: &[u8]) -> std::io::Result<()> {
    write_new_mode(name, content, 0o600)
}

fn write_new_mode(name: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    let _ = fs::remove_file(name);
    fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(name)?.write_all(content)
}

/// A line on standard output. A reader that has left is no reason for a word; any other failure is.
fn say(line: &[u8]) -> Result<(), String> {
    let mut out = std::io::stdout();
    match out.write_all(line).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(format!("cannot write the answer: {e}")),
        _ => Ok(()),
    }
}

/// Up to `most` bytes of an opened file as it is now: what could be read of it, and whether
/// that went well.
fn read(file: std::io::Result<File>, most: u64) -> (Vec<u8>, std::io::Result<usize>) {
    let mut bytes = Vec::new();
    let read = file.and_then(|file| file.take(most).read_to_end(&mut bytes));
    (bytes, read)
}

/// The lines that end in what was `read` of a FIFO, after what was `kept` of one that had not ended. A line
/// of over `most` bytes, as they were read, is None: a byte past the bound says so, and the rest is not kept.
pub fn lines(kept: &mut Vec<u8>, read: &[u8], most: usize) -> Vec<Option<String>> {
    let mut lines = Vec::new();
    for &byte in read {
        if byte == b'\n' {
            let line = std::mem::take(kept);
            lines.push((line.len() <= most).then(|| String::from_utf8_lossy(&line).into_owned()));
        } else if kept.len() <= most {
            kept.push(byte);
        }
    }
    lines
}

/// The key at the start of what a terminal sent, as the viewer reads one: how many bytes it is, its
/// name (a key's file's: `C-]`, `dot`, `paste-start`; none for a sequence that is no key), and whether
/// a key goes down with it. (In the kitty protocol's forms a terminal tells of a key let go too, and of
/// Shift or Ctrl by itself: those are no key going down.) None while more bytes are needed to tell; with
/// `whole`, no more are coming. For a program that has a key of its own on a terminal whose other keys
/// are a pane's: koh, which leaves a session by one. (The terminal's words are no key: its mouse and its window's
/// focus no key going down, any other a sequence that is no key.)
pub fn key(bytes: &[u8], whole: bool) -> Option<(usize, String, bool)> {
    Some(match keys::next(bytes, whole, false)? {
        (length, keys::Input::Key(name, event)) => {
            (length, name, event.is_none_or(|event| event.phase != keys::Phase::Release && !event.alone))
        }
        (length, keys::Input::Report(report)) => {
            use keys::Report::*;
            let down = match report {
                Mouse { .. } | Focus(_) => false,
                Attributes(_) | Keys(_) | Theme | Mode(..) | Other => true,
            };
            (length, String::new(), down)
        }
    })
}

/// Which run a pane's folder is of: the number in its `run`, 128 random bits its holder wrote there once, as
/// 32 hex digits. None if the name has anything but that file, to the byte (no file, a link, other digits,
/// one more or fewer): a folder no holder of this fux made.
pub fn run_of(dir: &Path) -> Option<u128> {
    let (text, read) = read(sys::open_regular(dir.join("run")), 34);
    let digits = text.strip_suffix(b"\n").filter(|digits| read.is_ok() && digits.len() == 32)?;
    let digits = digits.iter().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')).then_some(digits)?;
    u128::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// The same as text, of a file opened without waiting (should the name be a FIFO's).
fn text(path: &Path, most: u64) -> String {
    String::from_utf8_lossy(&read(sys::open(path, false), most).0).into_owned()
}

fn start(args: &[OsString]) -> Result<(), Failed> {
    let mut sections = args.splitn(2, |arg| arg == "--");
    let name = match sections.next().unwrap_or_default() {
        [] => String::new(),
        [name] => name.to_str().ok_or("start takes a PANE that is text")?.to_string(),
        _ => return Err("start takes one PANE, then -- and the program".into()),
    };
    // The pane's name is what follows the last `/` (nothing: the first free number), and what is
    // before it names the workspace: a path with the `/` it ends in (`/p` is the pane `p` of `/`),
    // a name without, and with no `/` at all, `main`.
    let pane = name.rsplit('/').next().unwrap_or_default();
    let given = name.strip_suffix(pane).unwrap_or_default();
    let given = if name.starts_with(['/', '.']) { given } else { given.strip_suffix('/').unwrap_or("main") };
    let wrong =
        format!("{name}: a name is letters, digits, '.', '_' and '-', at most 64, not starting with '.' or '-'");
    let workspace = workspace(given, &wrong)?;
    if !(pane.is_empty() || is_name(pane)) {
        return Err(wrong.into());
    }
    let cwd = std::env::current_dir().map_err(|e| format!("no working directory: {e}"))?;
    let workspace = made(&workspace)?;
    let fail = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    // Making the directory is what claims a name, and a pane is one run: a name that is there is
    // refused, whatever has it (a pane that runs, one that has ended, a folder nobody started), and a
    // number that is there is not free. A folder that was made stays, also when the start fails:
    // its `log` says why.
    let taken = "the name is taken, and a pane is one run: `rm -r` what has it to start the name anew";
    let dir = (1..10000)
        .map(|n| if pane.is_empty() { workspace.join(n.to_string()) } else { workspace.join(pane) })
        .find_map(|dir| match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => Some(Ok(dir)),
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Some(Err(fail(&dir, e))),
            Err(_) => (!pane.is_empty()).then(|| Err(format!("{}: {taken}", dir.display()))),
        })
        .ok_or("no free number for a pane")??;
    // The lock on the pane's directory is the proof that a holder lives: the kernel drops it when the holder is
    // gone, however it went. We take it here and the holder inherits it, and the directory with it: entered
    // first, it is the one that is locked and the one the holder works in, even if it is renamed meanwhile.
    // (Blocking: whoever looked at the folder in the moment since it was made holds a shared lock for a moment.)
    let entered = std::env::set_current_dir(&dir).and_then(|()| sys::open(".", false));
    let lock = entered.and_then(|lock| lock.lock().map(|()| lock)).map_err(|e| fail(&dir, e))?;
    let started = launch(&cwd, lock, sections.next().unwrap_or_default());
    started.map_err(|Failed(code, why)| Failed(code, format!("{}: {why}", dir.display())))?;
    Ok(say(dir.as_os_str().as_bytes())?)
}

/// Starts the holder of a pane we hold the lock of and are in, and waits until it is up. `cwd` is where we were.
fn launch(cwd: &Path, lock: File, program: &[OsString]) -> Result<(), Failed> {
    let log = File::create("log").map_err(|e| format!("cannot make the log: {e}"))?;
    let me = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let mut holder = Command::new(me);
    holder.arg("hold").arg(cwd).args(program);
    holder.args(program.is_empty().then(|| var("SHELL").unwrap_or_else(|| "/bin/sh".into())));
    holder.stdin(Stdio::from(lock)).stdout(Stdio::piped()).stderr(log);
    sys::new_session(&mut holder, false);
    let mut holder = holder.spawn().map_err(|e| format!("cannot start the holder: {e}"))?;
    // The holder says a line once its program is started and its first round of writing has run:
    // it is up. With no line it has ended before that, whatever became of its folder
    // since: its log's last line says why, and its exit status whether that was its program not found or not run.
    if matches!(holder.stdout.take().map(|mut line| line.read(&mut [0])), Some(Ok(1))) {
        return Ok(());
    }
    let code =
        holder.wait().ok().and_then(|status| u8::try_from(status.code()?).ok()).filter(|c| matches!(c, 126 | 127));
    let log = text(Path::new("log"), 64 << 10);
    let why = log.lines().last().unwrap_or("the holder ended without a word");
    Err(Failed(code.unwrap_or(1), why.trim_start_matches("fux: ").to_string()))
}

fn wait(args: &[OsString]) -> Result<(), String> {
    let [dir] = args else {
        return Err("wait takes one pane directory".into());
    };
    let fail = |e: std::io::Error| format!("{}: {e}", Path::new(dir).display());
    // The holder locks its directory for as long as it lives. The directory is entered first:
    // the lock and what is read are of that same directory, even if it is renamed meanwhile.
    std::env::set_current_dir(dir).map_err(fail)?;
    run_of(Path::new(".")).ok_or(format!("{}: not a pane: it has no `run`", Path::new(dir).display()))?;
    let lock = sys::open(".", false).and_then(|lock| lock.lock_shared().map(|()| lock)).map_err(fail)?;
    // What became of the program is in `state`, and its number in `pid`: the holder wrote both, `state`
    // after the last screen write was attempted, before its lock went. With neither (also when the holder
    // could not open its last round), the pane is lost; and so it is at an odd `generation`, a round that
    // never ended, whatever its `state` says.
    let fact = |name: &str| text(Path::new(name), 64).trim_end().to_string();
    let (pid, state, generation) = (fact("pid"), fact("state"), fact("generation"));
    drop(lock);
    let pid = if pid.parse::<u32>().is_ok() { pid } else { "0".into() };
    let whole = generation.parse::<u64>().is_ok_and(|n| n.is_multiple_of(2));
    let state = if state.is_empty() || !whole { "lost".into() } else { state };
    say(format!("pid {pid}\nstate {state}").as_bytes())
}

fn run(args: &[OsString]) -> Result<(), Failed> {
    let rest = args.get(1..).unwrap_or(&[]);
    let done = match args.first().and_then(|a| a.to_str()) {
        Some("dir") if rest.is_empty() => say(session()?.as_os_str().as_bytes()),
        Some("start") => return start(rest),
        Some("wait") => wait(rest),
        Some("lib") if rest.is_empty() => lib(),
        Some("view") => {
            let wrong = "view takes a workspace, by its name or its directory, and then perhaps the keys' directory";
            let ([] | [_] | [_, _]) = rest else { return Err(wrong.into()) };
            let named = rest.first().map_or(Some("main"), |name| name.to_str()).ok_or(wrong)?;
            // (The viewer is its session's: for a name the default one, whatever the name's folder is a link to;
            // for a path the folder its workspace is in, made and resolved for that, but not without a terminal.)
            let workspace = workspace(named, wrong)?;
            std::io::stdin().is_terminal().then_some(()).ok_or(view::NO_TERMINAL)?;
            fn valid(p: &Path) -> Option<&str> {
                p.file_name().and_then(|n| n.to_str()).filter(|n| is_name(n))
            }
            if named.starts_with(['/', '.']) && fs::symlink_metadata(&workspace).is_err() && valid(&workspace).is_none()
            {
                return Err(format!("{}: {wrong}", workspace.display()).into());
            }
            let workspace = if named.starts_with(['/', '.']) { made(&workspace)? } else { workspace };
            let name = valid(&workspace);
            let keys = rest.get(1).map(PathBuf::from).or_else(|| config().map(|config| config.join("keys")));
            let keys = keys.map(|keys| std::path::absolute(&keys).unwrap_or(keys));
            let (Some(session), Some(name), Some(keys)) = (workspace.parent(), name, keys) else {
                return Err(format!("{}: {wrong}", workspace.display()).into());
            };
            view::view(session.into(), name.into(), keys)
        }
        Some("hold") => return holder::hold(rest),
        Some("help" | "--help" | "-h") if rest.is_empty() => say(format!("{USAGE}\n\n{}", HELP.trim_end()).as_bytes()),
        _ => Err(format!("usage:\n{USAGE}")),
    };
    Ok(done?)
}

/// The whole of `fux` as a program.
pub fn main() -> ExitCode {
    command(std::env::args_os().skip(1))
}

/// One command line of fux's, for a program that has fux under a word of its own (`koh fux start PATH -- sh`):
/// `args` are the words after that word, the command's own first (`start`), and no program's name before it.
/// `start` runs this program (its own file, not a `fux` that is looked for) with the first word `hold` to hold
/// the pane: a program that carries fux gives its word `hold` to fux too, the word and all that follows it.
/// Called as a `main` is: before the process has a thread, and with nothing else for it to do (a command
/// changes its working directory). The usage and what goes wrong say `fux`, whatever the program is called.
pub fn command(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    sys::own_children();
    let args: Vec<OsString> = args.into_iter().collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed(code, why)) => {
            // What is quoted may be anything: no control codes, and not without end.
            // (Line by line: the usage is several. No words: they were said already, in a holder's log.)
            let why: String = why.lines().map(plain).collect::<Vec<_>>().join("\n").chars().take(1000).collect();
            if !why.is_empty() {
                let _ = writeln!(std::io::stderr(), "fux: {why}");
            }
            ExitCode::from(code)
        }
    }
}
