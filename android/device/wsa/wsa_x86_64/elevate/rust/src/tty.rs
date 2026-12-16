// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The terminal `0` gives the root command, and the signals it relays (`zero.cpp`).
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};

use crate::sys::{checked, owned};

/// The signals `0` passes to the command while it runs.
const RELAYED: [libc::c_int; 9] = [
    libc::SIGWINCH,
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGTSTP,
    libc::SIGCONT,
    libc::SIGUSR1,
    libc::SIGUSR2,
];

/// A pseudo-terminal: the end `0` relays and the end the command gets.
pub struct Pty {
    /// The end `0` reads and writes.
    pub master: OwnedFd,
    /// The terminal of the command.
    pub slave: OwnedFd,
}

/// A new pseudo-terminal; neither end becomes this process's controlling terminal.
pub fn open_pty() -> io::Result<Pty> {
    // SAFETY: plain system call with constant flags.
    let master = owned(unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) })?;
    let mut name = [0 as libc::c_char; 64];
    // SAFETY: `master` is open; `name` is valid for writes of its length.
    unsafe {
        checked(libc::grantpt(master.as_raw_fd()))?;
        checked(libc::unlockpt(master.as_raw_fd()))?;
        if libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len() as _) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: `name` holds the NUL-terminated name ptsname_r wrote.
    let name: CString = unsafe { CStr::from_ptr(name.as_ptr()) }.to_owned();
    // SAFETY: `name` is NUL-terminated and lives across the call.
    let slave = owned(unsafe { libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) })?;
    Ok(Pty { master, slave })
}

fn mode(fd: RawFd) -> Option<libc::termios> {
    let mut mode = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `mode` is valid for writes of a termios, which the call fills when it succeeds.
    unsafe { (libc::tcgetattr(fd, mode.as_mut_ptr()) == 0).then(|| mode.assume_init()) }
}

fn set_mode(fd: RawFd, when: libc::c_int, mode: &libc::termios) -> bool {
    // SAFETY: `mode` is a whole termios.
    unsafe { libc::tcsetattr(fd, when, mode) == 0 }
}

/// Gives the terminal `to` the mode of the terminal `from`.
pub fn copy_mode(from: impl AsFd, to: impl AsFd) {
    if let Some(mode) = mode(from.as_fd().as_raw_fd()) {
        set_mode(to.as_fd().as_raw_fd(), libc::TCSANOW, &mode);
    }
}

/// Gives the terminal `to` the size of the terminal `from`.
pub fn copy_size(from: impl AsFd, to: impl AsFd) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `size` is valid for the writes of TIOCGWINSZ and the reads of TIOCSWINSZ.
    unsafe {
        if libc::ioctl(
            from.as_fd().as_raw_fd(),
            libc::TIOCGWINSZ as _,
            std::ptr::from_mut(&mut size),
        ) == 0
        {
            libc::ioctl(to.as_fd().as_raw_fd(), libc::TIOCSWINSZ as _, std::ptr::from_ref(&size));
        }
    }
}

/// The terminal of descriptor 0 in raw mode, until dropped.
pub struct Raw(libc::termios);

impl Raw {
    /// Puts it in raw mode; `None` when it is not a terminal or refuses.
    #[must_use]
    pub fn enter() -> Option<Self> {
        let saved = mode(0)?;
        let mut raw = saved;
        // SAFETY: `raw` is a whole termios.
        unsafe { libc::cfmakeraw(&mut raw) };
        set_mode(0, libc::TCSAFLUSH, &raw).then_some(Self(saved))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        set_mode(0, libc::TCSAFLUSH, &self.0);
    }
}

/// The [`RELAYED`] signals as a descriptor (`signalfd`).
pub struct Signals(OwnedFd);

impl Signals {
    /// Blocks their usual effect on this thread and collects them instead.
    pub fn collect() -> io::Result<Self> {
        let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: sigemptyset fills `set` before sigaddset and the others read it; the signal
        // numbers are valid.
        unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            for signal in RELAYED {
                libc::sigaddset(set.as_mut_ptr(), signal);
            }
            libc::sigprocmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut());
            owned(libc::signalfd(-1, set.as_ptr(), libc::SFD_CLOEXEC)).map(Self)
        }
    }

    /// The next signal's number.
    #[must_use]
    pub fn next(&self) -> Option<i32> {
        let mut info = [0u8; std::mem::size_of::<libc::signalfd_siginfo>()];
        // SAFETY: `info` is valid for writes of its length. A signalfd gives whole records only.
        let n = unsafe { libc::read(self.0.as_raw_fd(), info.as_mut_ptr().cast(), info.len()) };
        if n < 4 {
            return None;
        }
        let number = u32::from_ne_bytes([info[0], info[1], info[2], info[3]]); // ssi_signo
        i32::try_from(number).ok()
    }
}

impl AsRawFd for Signals {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Reads of `fd` return at once from now on, with or without data.
pub fn set_nonblocking(fd: impl AsFd) {
    let fd = fd.as_fd().as_raw_fd();
    // SAFETY: F_GETFL takes no argument and F_SETFL an integer.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

/// This process's environment as it is, entries without a '=' included.
#[must_use]
pub fn environment() -> Vec<CString> {
    extern "C" {
        static environ: *const *const libc::c_char;
    }
    let mut found = Vec::new();
    // SAFETY: `environ` is null or an array of NUL-terminated strings ending with a null pointer.
    // Nothing changes it meanwhile: `0` has one thread and never sets a variable.
    unsafe {
        let mut at = environ;
        while !at.is_null() && !(*at).is_null() {
            found.push(CStr::from_ptr(*at).to_owned());
            at = at.add(1);
        }
    }
    found
}
