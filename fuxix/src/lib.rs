//! The system calls std does not give. The only crate with `unsafe`.
//! Every `extern` is declared by hand after the C prototypes; the constants
//! are those of Linux (x86-64 and arm64; Android, as Termux runs it, is Linux with bionic's C
//! types) and of macOS, and differ where they differ.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{File, OpenOptions};
use std::io::{self, Error, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod os {
    use std::ffi::c_int;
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
    pub const O_NOFOLLOW: c_int = if AS_ARM { 0o100000 } else { 0o400000 };
    pub const SIGCHLD: c_int = 17;
    pub const TIOCSCTTY: Request = 0x540E;
    pub const TIOCGWINSZ: Request = 0x5413;
    pub const TIOCSWINSZ: Request = 0x5414;
    // bionic (Android's C library) types these as the kernel does, glibc as its own.
    #[cfg(target_os = "linux")]
    pub type Request = std::ffi::c_ulong;
    #[cfg(target_os = "android")]
    pub type Request = c_int;
    #[cfg(target_os = "linux")]
    pub type Nfds = std::ffi::c_ulong;
    #[cfg(target_os = "android")]
    pub type Nfds = std::ffi::c_uint;
    #[cfg(any(target_os = "linux", target_pointer_width = "64"))]
    pub type Mode = u32;
    #[cfg(all(target_os = "android", target_pointer_width = "32"))]
    pub type Mode = u16;
    pub const IN_NONBLOCK: c_int = 0o4000;
    pub const IN_CLOEXEC: c_int = 0o2000000;
    // IN_MOVED_TO | IN_CREATE | IN_DELETE: wakes on atomic rename of `generation` or FIFO removal.
    pub const IN_DIR: u32 = 0x80 | 0x100 | 0x200;
    unsafe extern "C" {
        pub fn inotify_init1(flags: c_int) -> c_int;
        pub fn inotify_add_watch(fd: c_int, pathname: *const std::ffi::c_char, mask: u32) -> c_int;
        pub fn read(fd: c_int, buf: *mut std::ffi::c_void, count: usize) -> isize;
    }
}
#[cfg(target_os = "macos")]
mod os {
    use std::ffi::{c_int, c_uint, c_ulong, c_void};
    pub const O_NONBLOCK: c_int = 0x0004;
    pub const O_NOFOLLOW: c_int = 0x0100;
    pub const O_EVTONLY: c_int = 0x8000;
    pub const F_SETFD: c_int = 2;
    pub const FD_CLOEXEC: c_int = 1;
    pub const EVFILT_VNODE: i16 = -4;
    pub const EV_ADD_CLEAR: u16 = 0x0001 | 0x0020;
    pub const NOTE_DIR: u32 = 0x1 | 0x2 | 0x20;
    pub const SIGCHLD: c_int = 20;
    pub const TIOCSCTTY: Request = 0x2000_7461;
    pub const TIOCGWINSZ: Request = 0x4008_7468;
    pub const TIOCSWINSZ: Request = 0x8008_7467;
    pub type Request = c_ulong;
    pub type Nfds = c_uint;
    pub type Mode = u16;
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Kevent {
        pub ident: usize,
        pub filter: i16,
        pub flags: u16,
        pub fflags: u32,
        pub data: isize,
        pub udata: *mut c_void,
    }
    #[repr(C)]
    pub struct Timespec {
        pub tv_sec: i64,
        pub tv_nsec: i64,
    }
    unsafe extern "C" {
        pub fn kqueue() -> c_int;
        pub fn kevent(
            kq: c_int,
            changelist: *const Kevent,
            nchanges: c_int,
            eventlist: *mut Kevent,
            nevents: c_int,
            timeout: *const Timespec,
        ) -> c_int;
    }
}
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
    fn ioctl(fd: c_int, request: os::Request, ...) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: os::Nfds, timeout: c_int) -> c_int;
    fn mkfifo(path: *const c_char, mode: os::Mode) -> c_int;
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, actions: c_int, termios: *const Termios) -> c_int;
    fn cfmakeraw(termios: *mut Termios);
    fn gethostname(name: *mut c_char, len: usize) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn geteuid() -> u32;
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

/// Sends a signal to the process `pid`, or to the process group `-pid` (kill(2)); the signal 0 asks
/// only whether it is there. 0 (the caller's own group) and -1 (every process it may signal) are
/// refused: neither is one process or one group.
pub fn signal_to(pid: i32, signal: i32) -> io::Result<()> {
    if matches!(pid, -1 | 0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: kill takes two numbers and touches no memory.
    check(unsafe { kill(pid, signal) }).map(drop)
}

/// The number of the user this process acts as (its effective one, which `id -u` prints).
pub fn uid() -> u32 {
    // SAFETY: geteuid takes nothing, touches no memory and cannot fail.
    unsafe { geteuid() }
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
    let count = os::Nfds::try_from(count).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: the pointer and count describe the start of `fds`, whose descriptors are borrowed for the call.
    match check(unsafe { poll(fds.as_mut_ptr(), count, timeout) }) {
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

/// Watches one directory for entries created, removed, or atomically renamed into it
/// (e.g. a pane's `generation` file), exposing a pollable descriptor for `wait`.
pub struct Watch {
    fd: OwnedFd,
    #[cfg(target_os = "macos")]
    _dir: File,
}

impl Watch {
    /// Starts watching directory `path`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn dir(path: impl AsRef<Path>) -> io::Result<Watch> {
        // SAFETY: inotify_init1 takes only flag bits and returns a fresh fd or -1.
        let raw = check(unsafe { os::inotify_init1(os::IN_NONBLOCK | os::IN_CLOEXEC) })?;
        // SAFETY: raw is a fresh open descriptor owned exclusively by this Watch.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let name = CString::new(path.as_ref().as_os_str().as_bytes())?;
        // SAFETY: fd is an open inotify descriptor and name is a valid NUL-terminated path.
        check(unsafe { os::inotify_add_watch(fd.as_raw_fd(), name.as_ptr(), os::IN_DIR) })?;
        Ok(Watch { fd })
    }

    /// Starts watching directory `path`.
    #[cfg(target_os = "macos")]
    pub fn dir(path: impl AsRef<Path>) -> io::Result<Watch> {
        let dir = OpenOptions::new().read(true).custom_flags(os::O_EVTONLY | os::O_NONBLOCK).open(path)?;
        // SAFETY: kqueue takes no arguments and returns a fresh fd or -1.
        let raw = check(unsafe { os::kqueue() })?;
        // SAFETY: raw is a fresh open descriptor owned exclusively by this Watch.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: fcntl on an owned fd with an integer flag.
        check(unsafe { fcntl(fd.as_raw_fd(), os::F_SETFD, os::FD_CLOEXEC) })?;
        let ident = usize::try_from(dir.as_raw_fd()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let change = os::Kevent {
            ident,
            filter: os::EVFILT_VNODE,
            flags: os::EV_ADD_CLEAR,
            fflags: os::NOTE_DIR,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: fd is an open kqueue descriptor and change points to one valid Kevent.
        check(unsafe { os::kevent(fd.as_raw_fd(), &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) })?;
        Ok(Watch { fd, _dir: dir })
    }

    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Drains all queued directory-change notifications without blocking.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn drain(&self) {
        let mut buf = [0u8; 512];
        // SAFETY: fd is an open non-blocking inotify descriptor and buf is valid for buf.len() bytes.
        while unsafe { os::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    /// Drains all queued directory-change notifications without blocking.
    #[cfg(target_os = "macos")]
    pub fn drain(&self) {
        let zero_ev = os::Kevent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };
        let mut out = [zero_ev; 8];
        let zero = os::Timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: fd is an open kqueue descriptor, out holds 8 Kevents, and zero is a valid Timespec.
        while unsafe { os::kevent(self.fd.as_raw_fd(), std::ptr::null(), 0, out.as_mut_ptr(), 8, &zero) } > 0 {}
    }
}
