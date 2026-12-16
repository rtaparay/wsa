// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The system calls of the elevation programs that neither `std` nor `wsa_guest` has: who a client
//! is, pidfds, starting a program from a fresh fork, inotify. Every block of unsafe code of the
//! daemon and of the launcher is here; the terminal's is in [`crate::tty`].
#![allow(unsafe_code)]

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

// The same numbers on every architecture (Linux 5.3 to 5.9); the libc crate of this Android does not
// have them.
const SYS_PIDFD_OPEN: libc::c_long = 434;
const SYS_CLOSE_RANGE: libc::c_long = 436;
const SYS_PIDFD_GETFD: libc::c_long = 438;

/// A call's result: -1 is `errno`.
pub(crate) fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

/// Repeats a call interrupted by a signal (`TEMP_FAILURE_RETRY`).
fn retried(mut call: impl FnMut() -> libc::c_int) -> io::Result<libc::c_int> {
    loop {
        match checked(call()) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// A descriptor a call just returned.
pub(crate) fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
    let fd = checked(fd)?;
    // SAFETY: the kernel just returned `fd` as a new descriptor, which nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

// ---- Files ----

fn access(path: &[u8], mode: libc::c_int) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: `path` is a NUL-terminated string that lives across the call.
    unsafe { libc::access(path.as_ptr(), mode) == 0 }
}

/// `access(F_OK)`: needs no permission on the file itself.
#[must_use]
pub fn exists(path: &Path) -> bool {
    access(path.as_os_str().as_bytes(), libc::F_OK)
}

/// `access(X_OK)`.
#[must_use]
pub fn executable(path: &[u8]) -> bool {
    access(path, libc::X_OK)
}

/// `open(O_DIRECTORY | O_NOFOLLOW)`: a folder, never a link to one.
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    open_dir_at(None, path.as_os_str().as_bytes())
}

/// The same for a name in the folder `dir` (`openat`).
pub fn open_dir_at(dir: Option<BorrowedFd<'_>>, name: &[u8]) -> io::Result<OwnedFd> {
    let name = CString::new(name)?;
    let dir = dir.map_or(libc::AT_FDCWD, |dir| dir.as_raw_fd());
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `name` is a NUL-terminated string that lives across the call; `dir` is open.
    owned(unsafe { libc::openat(dir, name.as_ptr(), flags) })
}

/// `unlinkat`: removes a name in the folder `dir`; a link is removed, never followed.
pub fn unlink_at(dir: BorrowedFd<'_>, name: &str) -> io::Result<()> {
    let name = CString::new(name)?;
    // SAFETY: `name` is a NUL-terminated string that lives across the call; `dir` is open.
    checked(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) }).map(drop)
}

/// Changes to a file in a folder, as they are written or moved in (inotify).
pub struct Watch(OwnedFd);

impl Watch {
    /// An instance without watches.
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system call with constant flags.
        owned(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) }).map(Self)
    }

    /// Watches files written or moved into `folder`.
    pub fn add(&self, folder: &Path) -> io::Result<()> {
        let folder = CString::new(folder.as_os_str().as_bytes())?;
        let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO;
        // SAFETY: `folder` is a NUL-terminated string that lives across the call.
        checked(unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), folder.as_ptr(), mask) }).map(drop)
    }

    /// Waits for a change until `deadline`; false once it has passed.
    #[must_use]
    pub fn wait(&self, deadline: Instant) -> bool {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis();
        let left = libc::c_int::try_from(left).unwrap_or(libc::c_int::MAX);
        let mut entry = [wsa_guest::poll::entry(self.0.as_raw_fd(), wsa_guest::poll::POLLIN)];
        if left == 0 || !matches!(wsa_guest::poll::poll(&mut entry, left), Ok(1..)) {
            return false;
        }
        let mut events = [0u8; 4096];
        loop {
            // SAFETY: `events` is valid for writes of its length.
            let n = unsafe { libc::read(self.0.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) };
            if n <= 0 {
                return true; // any change in the folder: the caller reads the file again
            }
        }
    }
}

// ---- Who a client is ----

/// What the kernel says of the process that connected (`SO_PEERCRED`).
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    /// Its process ID when it connected.
    pub pid: i32,
    /// Its user ID when it connected.
    pub uid: u32,
}

/// The process that connected to a local socket.
pub fn peer(socket: &impl AsRawFd) -> io::Result<Peer> {
    let mut found = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `found` and `size` are valid for writes and `size` holds the buffer's size.
    checked(unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut found).cast(),
            &mut size,
        )
    })?;
    if size as usize != std::mem::size_of::<libc::ucred>() || found.pid <= 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Peer {
        pid: found.pid,
        uid: found.uid,
    })
}

/// Its SELinux context (`SO_PEERSEC`).
#[must_use]
pub fn peer_context(socket: &impl AsRawFd) -> Option<Vec<u8>> {
    let mut context = [0u8; 255];
    let mut size = context.len() as libc::socklen_t;
    // SAFETY: `context` and `size` are valid for writes and `size` holds the buffer's size.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERSEC,
            context.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (result == 0)
        .then(|| context.get(..size as usize).map(<[u8]>::to_vec))
        .flatten()
}

/// A reference to a process (`pidfd_open`, close-on-exec): its ID cannot be reused while held.
pub fn pidfd_open(pid: i32) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes two integers.
    owned(unsafe { libc::syscall(SYS_PIDFD_OPEN, pid, 0) } as libc::c_int)
}

/// The process's descriptor `fd`, as a close-on-exec descriptor of this one (`pidfd_getfd`).
pub fn pidfd_getfd(process: &OwnedFd, fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_getfd takes three integers.
    owned(unsafe { libc::syscall(SYS_PIDFD_GETFD, process.as_raw_fd(), fd, 0) } as libc::c_int)
}

// ---- Programs ----

/// A program to run, with everything the kernel needs prepared before the fork.
pub struct Program {
    path: CString,
    args: Vec<CString>,
    env: Vec<CString>,
}

fn pointers(strings: &[CString]) -> Vec<*const libc::c_char> {
    strings.iter().map(|s| s.as_ptr()).chain([std::ptr::null()]).collect()
}

impl Program {
    /// The program at `path`; `args` starts with its name. An error when a string holds a NUL.
    pub fn new(path: impl Into<Vec<u8>>, args: Vec<Vec<u8>>, env: Vec<Vec<u8>>) -> io::Result<Self> {
        let strings = |list: Vec<Vec<u8>>| list.into_iter().map(CString::new).collect::<Result<Vec<_>, _>>();
        Ok(Self {
            path: CString::new(path)?,
            args: strings(args)?,
            env: strings(env)?,
        })
    }

    /// Starts it in a child process whose descriptors are `fds` (each `(descriptor, its number)`),
    /// this process's 0, 1 and 2 where `fds` does not replace them, and nothing else.
    ///
    /// Exits with 126 when a descriptor could not be placed and 127 when the program did not start.
    pub fn spawn(&self, fds: &[(BorrowedFd<'_>, RawFd)]) -> io::Result<Child> {
        let args = pointers(&self.args);
        let env = pointers(&self.env);
        let fds: Vec<(RawFd, RawFd)> = fds.iter().map(|(fd, number)| (fd.as_raw_fd(), *number)).collect();
        let others = fds.iter().map(|(_, number)| number + 1).max().unwrap_or(0).max(3);
        // SAFETY: the process has threads, so the child may only make async-signal-safe calls: it
        // allocates nothing and goes straight to execve or _exit. Everything it reads was prepared
        // above and is its own copy.
        let child = checked(unsafe { libc::fork() })?;
        if child == 0 {
            for &(fd, number) in &fds {
                // dup2 clears close-on-exec, except on a descriptor that has the number already.
                // SAFETY: integers only.
                let placed = unsafe {
                    if fd == number {
                        libc::fcntl(fd, libc::F_SETFD, 0)
                    } else {
                        libc::dup2(fd, number)
                    }
                };
                if placed < 0 {
                    // SAFETY: ends the child at once, without this process's exit handlers.
                    unsafe { libc::_exit(126) };
                }
            }
            // SAFETY: integers only. `args` and `env` are arrays of pointers to NUL-terminated
            // strings that live across the call, each ending with a null pointer.
            unsafe {
                libc::syscall(SYS_CLOSE_RANGE, others, libc::c_uint::MAX, 0);
                libc::execve(self.path.as_ptr(), args.as_ptr(), env.as_ptr());
                libc::_exit(127);
            }
        }
        Ok(Child(child))
    }

    /// Replaces this process by the program, with this process's environment as the C library has
    /// it now: at the entry of the elevated domain (`AT_SECURE`) it took out `LD_PRELOAD` and the
    /// like. Returns only when that failed.
    #[must_use]
    pub fn replace_process(&self) -> io::Error {
        let args = pointers(&self.args);
        // SAFETY: `args` is an array of pointers to NUL-terminated strings that live across the
        // call, ending with a null pointer.
        unsafe { libc::execv(self.path.as_ptr(), args.as_ptr()) };
        io::Error::last_os_error()
    }

    /// Clears the memory of argument `at`, for one that held a secret.
    pub fn wipe_arg(&mut self, at: usize) {
        if let Some(arg) = self.args.get_mut(at) {
            wipe(&mut std::mem::take(arg).into_bytes());
        }
    }
}

/// A child process that has not been waited for: its ID is its own until then.
#[derive(Debug)]
pub struct Child(libc::pid_t);

impl Child {
    /// A descriptor that becomes readable when it ends.
    pub fn pidfd(&self) -> io::Result<OwnedFd> {
        pidfd_open(self.0)
    }

    /// Sends a signal to its process group, or to itself while it leads none.
    pub fn signal(&self, number: i32) {
        // SAFETY: integers only; the ID is above 0 (fork's result in the parent) and not reused,
        // as the child has not been waited for.
        unsafe {
            if libc::kill(-self.0, number) != 0 {
                libc::kill(self.0, number);
            }
        }
    }

    /// Waits until it ends: its wait status.
    pub fn wait(self) -> io::Result<i32> {
        let mut status = 0;
        // SAFETY: `status` is valid for writes.
        retried(|| unsafe { libc::waitpid(self.0, &mut status, 0) })?;
        Ok(status)
    }
}

/// The exit code in a wait status, or -1 for a process that a signal ended.
#[must_use]
pub const fn exit_code(status: i32) -> i32 {
    if status & 0x7F == 0 {
        (status >> 8) & 0xFF
    } else {
        -1
    }
}

/// A pipe, close-on-exec: its reading and its writing end.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` is valid for writes of two descriptors.
    checked(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) })?;
    Ok((owned(ends[0])?, owned(ends[1])?))
}

/// An event other threads raise for one that waits in `poll` (`eventfd`).
pub struct Event(OwnedFd);

impl Event {
    /// An event that is not raised.
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system call with constant arguments.
        owned(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) }).map(Self)
    }

    /// Raises it.
    pub fn raise(&self) {
        let one = 1u64;
        // SAFETY: `one` is valid for reads of its 8 bytes. Failing with EAGAIN, it is raised already.
        let _ =
            retried(|| unsafe { libc::write(self.0.as_raw_fd(), std::ptr::from_ref(&one).cast(), 8) as libc::c_int });
    }

    /// Takes it back.
    pub fn clear(&self) {
        let mut count = 0u64;
        // SAFETY: `count` is valid for writes of its 8 bytes. Failing with EAGAIN, it was not raised.
        let _ = retried(|| unsafe {
            libc::read(self.0.as_raw_fd(), std::ptr::from_mut(&mut count).cast(), 8) as libc::c_int
        });
    }
}

impl AsRawFd for Event {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

// ---- This process ----

/// Whether this process runs as root.
#[must_use]
pub fn is_root() -> bool {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() == 0 }
}

/// Root's group and no other: none of the groups of the process that started this one.
pub fn only_root_group() {
    let root: libc::gid_t = 0;
    // SAFETY: `root` is one valid group ID.
    let _ = unsafe { libc::setgroups(1, &root) };
}

/// The permissions new files never get.
pub fn set_umask(mask: libc::mode_t) {
    // SAFETY: umask has no preconditions and cannot fail.
    unsafe { libc::umask(mask) };
}

/// Claims a descriptor another program left open for this one (a number on its command line).
pub fn inherited(fd: RawFd) -> io::Result<OwnedFd> {
    if fd <= 2 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: F_GETFD only reads the descriptor's flags; a number that is not open fails.
    checked(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
    // SAFETY: the descriptor is open and, by the caller's agreement with the program that started
    // this one, for this process to own; `std` never owns a descriptor above 2 on its own.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Makes `fds` this process's descriptors 0, 1 and 2, kept across `exec`.
pub fn become_stdio(fds: [OwnedFd; 3]) -> io::Result<()> {
    for (number, fd) in (0..).zip(&fds) {
        // SAFETY: integers only. The descriptors 0 to 2 are replaced, not closed: whatever uses
        // them sees an open descriptor.
        checked(unsafe { libc::dup2(fd.as_raw_fd(), number) })?;
    }
    for fd in fds {
        if fd.as_raw_fd() <= 2 {
            let _ = fd.into_raw_fd(); // one of the new ones itself
        }
    }
    Ok(())
}

/// A session of its own, whose controlling terminal is descriptor 0 when `terminal` says so.
pub fn new_session(terminal: bool) {
    // SAFETY: setsid has no preconditions; TIOCSCTTY takes an integer.
    unsafe {
        libc::setsid();
        if terminal {
            libc::ioctl(0, libc::TIOCSCTTY as _, 0);
        }
    }
}

/// `SIGPIPE` as a program expects it. `std` and the daemon ignore the signal, and an ignored
/// signal stays ignored in the programs a process becomes.
pub fn default_sigpipe() {
    // SAFETY: SIG_DFL is a valid disposition of SIGPIPE.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// Ends the process at once, without exit handlers other threads may still need.
pub fn exit_now(code: i32) -> ! {
    // SAFETY: _exit has no preconditions.
    unsafe { libc::_exit(code) }
}

/// Clears a secret where the compiler cannot drop the stores.
pub fn wipe(secret: &mut [u8]) {
    for byte in secret {
        // SAFETY: `byte` is valid for writes.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

/// A descriptor of its own for the one `fd` refers to, as a file.
pub fn file(fd: impl AsFd) -> io::Result<std::fs::File> {
    Ok(fd.as_fd().try_clone_to_owned()?.into())
}
