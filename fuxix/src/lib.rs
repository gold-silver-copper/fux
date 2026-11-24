//! The system calls std does not give. The only crate with `unsafe`.
//! Every `extern` is declared by hand after the C prototypes; the constants
//! are those of Linux (x86-64 and arm64) and of macOS, and differ where the two differ.

use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Error, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

#[cfg(target_os = "linux")]
mod os {
    use std::ffi::{c_int, c_ulong};
    pub const O_NONBLOCK: c_int = 0o4000;
    // (Of the numbers here the one that differs between x86-64 and arm64, the two of Linux's
    // processors these numbers are for. It is given for the others too, as it is what keeps a link
    // from being followed: arm64 and four more have it as arm has, every other as x86 has. On
    // some of those the numbers above are others, and fuxix is not for them.)
    const AS_ARM: bool = cfg!(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ));
    pub const O_DIRECTORY: c_int = if AS_ARM { 0o40000 } else { 0o200000 };
    pub const O_NOFOLLOW: c_int = if AS_ARM { 0o100000 } else { 0o400000 };
    pub const O_CLOEXEC: c_int = 0o2000000;
    pub const SIGCHLD: c_int = 17;
    pub const TIOCSCTTY: c_ulong = 0x540E;
    pub const TIOCGWINSZ: c_ulong = 0x5413;
    pub const TIOCSWINSZ: c_ulong = 0x5414;
    pub type Nfds = c_ulong;
    pub type Mode = u32;
}
#[cfg(target_os = "macos")]
mod os {
    use std::ffi::{c_int, c_uint, c_ulong};
    pub const O_NONBLOCK: c_int = 0x0004;
    pub const O_NOFOLLOW: c_int = 0x0100;
    pub const O_DIRECTORY: c_int = 0x0010_0000;
    pub const O_CLOEXEC: c_int = 0x0100_0000;
    pub const SIGCHLD: c_int = 20;
    pub const TIOCSCTTY: c_ulong = 0x2000_7461;
    pub const TIOCGWINSZ: c_ulong = 0x4008_7468;
    pub const TIOCSWINSZ: c_ulong = 0x8008_7467;
    pub type Nfds = c_uint;
    pub type Mode = u16;
}
const O_RDONLY: c_int = 0;
const O_WRONLY: c_int = 1;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
pub const POLLIN: i16 = 0x1;
pub const POLLOUT: i16 = 0x4;

/// `struct winsize`, the same four shorts on both systems.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Winsize {
    pub rows: u16,
    pub cols: u16,
    pub xpixel: u16,
    pub ypixel: u16,
}

/// `struct pollfd`, the same on both systems.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

/// `struct termios` is 60 bytes on Linux and 72 on macOS. Nothing here looks
/// inside it (`cfmakeraw` does), so it is a block big enough for both.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Termios([u8; 128]);

#[cfg_attr(target_os = "linux", link(name = "util"))]
unsafe extern "C" {
    fn openpty(
        master: *mut c_int,
        slave: *mut c_int,
        name: *mut c_char,
        termios: *mut Termios,
        winsize: *mut Winsize,
    ) -> c_int;
    fn setsid() -> c_int;
    fn signal(signal: c_int, handler: usize) -> usize;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn readlinkat(dirfd: c_int, path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    fn poll(fds: *mut PollFd, nfds: os::Nfds, timeout: c_int) -> c_int;
    fn mkfifo(path: *const c_char, mode: os::Mode) -> c_int;
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, actions: c_int, termios: *const Termios) -> c_int;
    fn cfmakeraw(termios: *mut Termios);
    fn gethostname(name: *mut c_char, len: usize) -> c_int;
}

fn check(result: c_int) -> io::Result<c_int> {
    if result < 0 { Err(Error::last_os_error()) } else { Ok(result) }
}

/// A new pty of the given size: (master, slave). The master does not wait on
/// reads or writes and neither end is inherited by a program started later
/// (the slave reaches the pane's program as its standard streams only).
pub fn pty(mut size: Winsize) -> io::Result<(File, File)> {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: the out-pointers and the size are valid for the call; name and termios may be null.
    check(unsafe { openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) })?;
    // SAFETY: openpty succeeded, so both are open descriptors nobody else owns.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // SAFETY: fcntl on a descriptor we own; F_GETFL takes no third argument.
    let flags = check(unsafe { fcntl(master.as_raw_fd(), F_GETFL) })?;
    // SAFETY: fcntl on a descriptor we own, with an integer argument.
    check(unsafe { fcntl(master.as_raw_fd(), F_SETFL, flags | os::O_NONBLOCK) })?;
    // (A copy std makes is closed in a program started later; the two openpty gave close here.)
    Ok((File::from(master.try_clone()?), File::from(slave.try_clone()?)))
}

/// Makes the command lead a new session when it starts. With `tty`, its
/// standard input (already the pty's slave) becomes the controlling terminal.
pub fn new_session(command: &mut Command, tty: bool) {
    // SAFETY: the closure runs between fork and exec, where only async-signal-safe functions may
    // be called and nothing allocated. setsid and signal are such by POSIX. ioctl is not in
    // general: relied on is that on Linux (glibc) and macOS it is the system call and no more,
    // and that TIOCSCTTY follows its argument nowhere (C reads it as a pointer: a null one, for
    // the number 0). An error is errno, read into a number: nothing is allocated.
    unsafe {
        command.pre_exec(move || {
            check(setsid())?;
            if tty {
                check(ioctl(0, os::TIOCSCTTY, std::ptr::null_mut::<c_void>()))?;
            }
            // The classic signals (1 to 31) back to their defaults (0): what is
            // started runs as on any new terminal, whatever whoever started it
            // ignored. A hangup, Ctrl-C and Ctrl-Z must be able to reach a
            // program, and a holder must be told of its program's end.
            for number in 1..32 {
                signal(number, 0);
            }
            Ok(())
        });
    }
}

/// Makes sure this process is told of its children's ends, even when
/// whoever started it had that signal ignored (waiting for a child then fails).
pub fn own_children() {
    // SAFETY: signal with the default handler (0) for SIGCHLD, before any thread starts.
    unsafe { signal(os::SIGCHLD, 0) };
}

pub fn set_winsize(tty: &File, size: Winsize) -> io::Result<()> {
    // SAFETY: TIOCSWINSZ reads one winsize through a valid pointer.
    check(unsafe { ioctl(tty.as_raw_fd(), os::TIOCSWINSZ, &size as *const Winsize) }).map(drop)
}

pub fn winsize(tty: &File) -> io::Result<Winsize> {
    let mut size = Winsize::default();
    // SAFETY: TIOCGWINSZ writes one winsize through a valid pointer.
    check(unsafe { ioctl(tty.as_raw_fd(), os::TIOCGWINSZ, &mut size as *mut Winsize) })?;
    Ok(size)
}

/// Waits until one of the files is ready or the time (milliseconds, -1 for
/// ever) is over. Each entry is (file, events wanted), a file that is not there
/// being no file to wait on; the answer has the events that happened, in the
/// same order. An interrupted wait is an answer with no events.
pub fn wait<const N: usize>(wanted: [(Option<BorrowedFd<'_>>, i16); N], timeout: i32) -> io::Result<[i16; N]> {
    let mut fds = wanted.map(|(fd, events)| PollFd { fd: fd.map_or(-1, |fd| fd.as_raw_fd()), events, revents: 0 });
    // (Linux refuses a count over the limit of open files, also for entries that are no file:
    // those at the end are not passed.)
    let count = fds.iter().rposition(|fd| fd.fd >= 0).map_or(0, |last| last + 1);
    // SAFETY: the pointer and count describe the start of `fds`, whose descriptors are borrowed for the call.
    match check(unsafe { poll(fds.as_mut_ptr(), count as os::Nfds, timeout) }) {
        Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
        Err(_) => Ok([0; N]),
        Ok(_) => Ok(fds.map(|fd| fd.revents)),
    }
}

/// This machine's name, as programs on it know it.
pub fn host() -> Option<String> {
    // (A name is 255 bytes at most, 256 with its end on macOS: one more stays zero.)
    let mut name = [0u8; 257];
    // SAFETY: gethostname writes at most the length given into a buffer that is longer.
    check(unsafe { gethostname(name.as_mut_ptr().cast(), name.len() - 1) }).ok()?;
    CStr::from_bytes_until_nul(&name).ok()?.to_str().ok().map(String::from)
}

/// Opens a file to read, or to write, without waiting: a FIFO with nobody at its other end
/// holds no caller (to read it is to find it empty; to write it is an error at once).
pub fn open(path: impl AsRef<Path>, write: bool) -> io::Result<File> {
    OpenOptions::new().read(!write).write(write).custom_flags(os::O_NONBLOCK).open(path)
}

/// Opens, to read, the file a name is the name of: not what a link of that name leads to (the open
/// fails, whatever the link leads to), and nothing that is no file. A FIFO, a device or a folder
/// there holds no caller: it is opened without waiting, and then found to be none.
pub fn open_regular(path: impl AsRef<Path>) -> io::Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(os::O_NONBLOCK | os::O_NOFOLLOW).open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
}

/// Opens, to write without waiting, the FIFO a name is the name of: not what a link of that name
/// leads to (the open fails), and nothing that is no FIFO (a file there would be written into).
/// With nobody reading the FIFO it is an error at once, as with `open`.
pub fn open_fifo(path: impl AsRef<Path>) -> io::Result<File> {
    let file = OpenOptions::new().write(true).custom_flags(os::O_NONBLOCK | os::O_NOFOLLOW).open(path)?;
    if file.metadata()?.file_type().is_fifo() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
}

/// One plain entry name inside a directory: no slash, no `.` or `..`, and no NUL.
fn single(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    CString::new(name).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// An open directory. Every lookup through it stays inside this directory (never whatever takes
/// its path later) and refuses `.`, `..`, `/`, and links at each named entry.
pub struct Dir(File);

impl Dir {
    /// Opens an existing directory (following any link in `path`, as a caller's own path does).
    pub fn open(path: impl AsRef<Path>) -> io::Result<Dir> {
        OpenOptions::new().read(true).custom_flags(os::O_DIRECTORY).open(path).map(Dir)
    }

    pub fn try_clone(&self) -> io::Result<Dir> {
        self.0.try_clone().map(Dir)
    }

    /// Its device and inode number, from the held descriptor itself.
    pub fn id(&self) -> io::Result<(u64, u64)> {
        let meta = self.0.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    /// Whether `path` currently names this same directory.
    pub fn is(&self, path: impl AsRef<Path>) -> bool {
        let Ok(id) = self.id() else { return false };
        std::fs::metadata(path).is_ok_and(|meta| (meta.dev(), meta.ino()) == id)
    }

    /// Blocks until a shared lock is held on this directory, kept until this handle is dropped.
    pub fn lock_shared(&self) -> io::Result<()> {
        self.0.lock_shared()
    }

    /// Whether another open file description holds an exclusive lock on this directory.
    pub fn locked(&self) -> bool {
        match self.0.try_lock_shared() {
            Err(TryLockError::WouldBlock) => true,
            Ok(()) => {
                let _ = self.0.unlock();
                false
            }
            Err(_) => false,
        }
    }

    /// Opens a direct child directory without following links.
    pub fn child(&self, name: &str) -> io::Result<Dir> {
        self.open_at(name, O_RDONLY | os::O_DIRECTORY | os::O_NOFOLLOW).map(Dir)
    }

    /// Reads the target of a direct child symlink (UTF-8, at most 255 bytes).
    pub fn read_link(&self, name: &str) -> io::Result<String> {
        let name = single(name)?;
        let mut buf = [0u8; 256];
        // SAFETY: self.0 is an open directory fd, name is NUL-terminated, and buf is writable.
        let n = unsafe { readlinkat(self.0.as_raw_fd(), name.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            return Err(Error::last_os_error());
        }
        let n = usize::try_from(n).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if n == buf.len() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let target = buf.get(..n).ok_or(io::ErrorKind::InvalidData)?;
        std::str::from_utf8(target).map(String::from).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    /// Opens a direct child directory, or the direct child directory a symlink at `name` leads to
    /// (never out of this directory, and never through a second link).
    pub fn child_or_link(&self, name: &str) -> io::Result<Dir> {
        self.child(name).or_else(|_| self.child(&self.read_link(name)?))
    }

    /// Opens a direct child regular file without waiting or following links.
    pub fn open_regular(&self, name: &str, write: bool) -> io::Result<File> {
        let mode = if write { O_WRONLY } else { O_RDONLY };
        let file = self.open_at(name, mode | os::O_NONBLOCK | os::O_NOFOLLOW)?;
        if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
    }

    /// Opens a regular file at a one- or two-part name (`name` or `child/name`), refusing links
    /// at either part.
    pub fn open_file(&self, name: &str, write: bool) -> io::Result<File> {
        match name.split_once('/') {
            None => self.open_regular(name, write),
            Some((folder, file)) => self.child(folder)?.open_regular(file, write),
        }
    }

    /// Opens a direct child FIFO to write without waiting or following links.
    pub fn open_fifo(&self, name: &str) -> io::Result<File> {
        let file = self.open_at(name, O_WRONLY | os::O_NONBLOCK | os::O_NOFOLLOW)?;
        if file.metadata()?.file_type().is_fifo() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
    }

    fn open_at(&self, name: &str, flags: c_int) -> io::Result<File> {
        let name = single(name)?;
        // SAFETY: self.0 is an open directory fd, name is NUL-terminated, and flags never set O_CREAT.
        let fd = check(unsafe { openat(self.0.as_raw_fd(), name.as_ptr(), flags | os::O_CLOEXEC) })?;
        // SAFETY: openat succeeded, returning a fresh owned descriptor.
        Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
    }
}

/// Whether an open to write failed because the FIFO has no reader (ENXIO, 6 on both systems).
pub fn no_reader(error: &Error) -> bool {
    error.raw_os_error() == Some(6)
}

/// A FIFO of the caller's own, made anew (what was there of that name goes) and opened once, to
/// read and to write without waiting: a writer leaving is then never the end of the file.
pub fn fifo(path: impl AsRef<Path>) -> io::Result<File> {
    let _ = std::fs::remove_file(&path);
    let name = CString::new(path.as_ref().as_os_str().as_bytes())?;
    // SAFETY: the name is a valid NUL-terminated string for the call.
    check(unsafe { mkfifo(name.as_ptr(), 0o600) })?;
    let file = OpenOptions::new().read(true).write(true).custom_flags(os::O_NONBLOCK | os::O_NOFOLLOW).open(path)?;
    // (What was opened is the FIFO made, and not something given its name in between.)
    if file.metadata()?.file_type().is_fifo() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) }
}

/// A terminal in raw mode. Dropped, it writes the terminal what it was given to say on leaving
/// and then puts its mode back as it was.
pub struct Raw(File, Termios, &'static [u8]);

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = self.0.write_all(self.2);
        let _ = set_mode(&self.0, &self.1);
    }
}

/// Puts the terminal in raw mode until what is given back is dropped.
pub fn raw_mode(tty: File, leaving: &'static [u8]) -> io::Result<Raw> {
    let mut saved = Termios([0; 128]);
    // SAFETY: tcgetattr writes one termios, which fits in the block.
    check(unsafe { tcgetattr(tty.as_raw_fd(), &mut saved) })?;
    let mut raw = saved;
    // SAFETY: cfmakeraw edits the termios tcgetattr just filled.
    unsafe { cfmakeraw(&mut raw) };
    set_mode(&tty, &raw)?;
    Ok(Raw(tty, saved, leaving))
}

fn set_mode(tty: &File, termios: &Termios) -> io::Result<()> {
    // SAFETY: tcsetattr reads one termios that tcgetattr filled. 0 is TCSANOW.
    check(unsafe { tcsetattr(tty.as_raw_fd(), 0, termios) }).map(drop)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("fuxix-{name}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dir_pins_folder_across_rename_and_replacement() {
        let tmp = Scratch::new("pin");
        let a = tmp.0.join("pane");
        let b = tmp.0.join("other");
        let aside = tmp.0.join("aside");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("state"), "first\n").unwrap();
        fs::write(b.join("state"), "second\n").unwrap();
        let _in_a = fifo(a.join("in")).unwrap();
        let mut in_b = fifo(b.join("in")).unwrap();
        let lock = open(&a, false).unwrap();
        lock.try_lock().unwrap();

        let held = Dir::open(&a).unwrap();
        assert!(held.is(&a) && held.locked());

        // Replace `a` with `b`: `held` still reads `a`, locks `a`, and writes to `a`'s FIFO.
        fs::rename(&a, &aside).unwrap();
        fs::rename(&b, &a).unwrap();
        assert!(!held.is(&a) && held.is(&aside) && held.locked());
        let mut s = String::new();
        held.open_regular("state", false).unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "first\n");
        held.open_fifo("in").unwrap().write_all(b"hi").unwrap();
        let mut got = [0u8; 8];
        assert!(in_b.read(&mut got).is_err()); // nothing reached `b`'s FIFO

        drop(lock);
        assert!(!held.locked());
    }

    #[test]
    fn dir_refuses_escape_and_symlinks() {
        let tmp = Scratch::new("confine");
        let root = tmp.0.join("root");
        let outside = tmp.0.join("outside");
        fs::create_dir_all(root.join("main")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), "keep\n").unwrap();
        fs::write(root.join("main/screen"), "ok\n").unwrap();
        symlink(&outside, root.join("way")).unwrap();
        symlink(outside.join("secret"), root.join("link")).unwrap();
        symlink("main", root.join("shown")).unwrap();
        symlink("../outside", root.join("bad_shown")).unwrap();
        symlink("shown", root.join("chain")).unwrap();
        let _f = fifo(root.join("in")).unwrap();
        symlink(root.join("in"), root.join("fifo_link")).unwrap();

        let dir = Dir::open(&root).unwrap();
        // Path traversal, three parts, links as file or parent, and non-files are all refused.
        for bad in ["", ".", "..", "../outside/secret", "/etc/passwd", "link", "way/secret", "main/a/b", "in", "main"] {
            assert!(dir.open_file(bad, false).is_err(), "read allowed {bad}");
            assert!(dir.open_file(bad, true).is_err(), "write allowed {bad}");
        }
        assert!(dir.open_fifo("fifo_link").is_err());
        assert!(dir.open_fifo("main").is_err());
        assert!(dir.child("way").is_err());
        assert!(dir.child("..").is_err());
        assert!(dir.child_or_link("bad_shown").is_err());
        assert!(dir.child_or_link("chain").is_err());

        // Legitimate direct child, 2-part child, and `shown -> main` succeed.
        assert!(dir.open_file("main/screen", false).is_ok());
        assert!(dir.open_file("main/screen", true).is_ok());
        assert!(dir.child_or_link("shown").unwrap().open_regular("screen", false).is_ok());
        assert!(dir.child_or_link("main").unwrap().open_regular("screen", false).is_ok());
        let mut kept = String::new();
        open_regular(outside.join("secret")).unwrap().read_to_string(&mut kept).unwrap();
        assert_eq!(kept, "keep\n");
    }
}
