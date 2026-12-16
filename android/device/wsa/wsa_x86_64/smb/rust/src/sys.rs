// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The system calls `std` and `wsa_guest` do not have: netlink, inotify, eventfd. All of this
//! daemon's unsafe code.
#![allow(unsafe_code)]

use std::ffi::CString;
use std::io;
use std::mem::size_of;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use wsa_guest::socket::Socket;

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

/// A descriptor a call just returned.
fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
    let fd = checked(fd)?;
    // SAFETY: the kernel just returned `fd` as a new descriptor, which nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The size a call returned; repeats one interrupted by a signal (`TEMP_FAILURE_RETRY`).
fn size(mut call: impl FnMut() -> libc::ssize_t) -> io::Result<usize> {
    loop {
        if let Ok(size) = usize::try_from(call()) {
            return Ok(size);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// A generic netlink socket.
pub struct Netlink(OwnedFd);

/// The kernel's netlink address, which is also the one of a socket that has none yet.
fn kernel() -> libc::sockaddr_nl {
    // SAFETY: sockaddr_nl is plain old data; all zeroes is a valid value.
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address
}

const ADDRESS_SIZE: libc::socklen_t = size_of::<libc::sockaddr_nl>() as libc::socklen_t;

impl Netlink {
    /// A bound socket.
    pub fn open() -> io::Result<Self> {
        // SAFETY: plain system call with constant arguments.
        let fd = owned(unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_GENERIC,
            )
        })?;
        let address = kernel();
        // SAFETY: `address` is a valid sockaddr_nl and the length is its size.
        checked(unsafe { libc::bind(fd.as_raw_fd(), std::ptr::from_ref(&address).cast(), ADDRESS_SIZE) })?;
        Ok(Self(fd))
    }

    /// Sends one message to the kernel.
    pub fn send(&self, message: &[u8]) -> io::Result<()> {
        let address = kernel();
        let to = std::ptr::from_ref(&address).cast();
        // SAFETY: `message` is valid for reads of its length; `to` points to a valid sockaddr_nl,
        // whose size is the length given, for the life of `address`.
        let sent = size(|| unsafe {
            libc::sendto(
                self.0.as_raw_fd(),
                message.as_ptr().cast(),
                message.len(),
                0,
                to,
                ADDRESS_SIZE,
            )
        })?;
        if sent != message.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    /// Waits for messages of the kernel; what one read gives. Another process's are skipped.
    pub fn recv<'a>(&self, buffer: &'a mut [u8]) -> io::Result<&'a [u8]> {
        loop {
            let mut sender = kernel();
            let n = size(|| {
                let mut length = ADDRESS_SIZE;
                let from = std::ptr::from_mut(&mut sender).cast();
                // SAFETY: `buffer` is valid for writes of its length; `from` and `length` are valid
                // for writes, and `length` holds the size of the address.
                unsafe {
                    libc::recvfrom(
                        self.0.as_raw_fd(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        0,
                        from,
                        &mut length,
                    )
                }
            })?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if sender.nl_pid == 0 {
                return Ok(&buffer[..n]);
            }
        }
    }
}

/// An inotify instance, read without waiting.
pub struct Inotify(OwnedFd);

impl Inotify {
    /// An instance without watches.
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system call with constant flags.
        owned(unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) }).map(Self)
    }

    /// Watches a path; its watch descriptor, the one it has when it is watched already.
    pub fn add(&self, path: &[u8], mask: u32) -> io::Result<i32> {
        let path = CString::new(path)?;
        // SAFETY: `path` is a NUL-terminated string that lives across the call.
        checked(unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), path.as_ptr(), mask) })
    }

    /// Stops watching.
    pub fn remove(&self, watch: i32) {
        // The watch descriptor's type differs between C libraries.
        // SAFETY: integers only.
        unsafe { libc::inotify_rm_watch(self.0.as_raw_fd(), watch as _) };
    }

    /// The events that are there; empty without any.
    pub fn read<'a>(&self, buffer: &'a mut [u8]) -> &'a [u8] {
        // SAFETY: `buffer` is valid for writes of its length.
        let n = unsafe { libc::read(self.0.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        &buffer[..usize::try_from(n).unwrap_or(0)]
    }
}

impl AsRawFd for Inotify {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// An event other threads raise for one that waits in `poll` (`eventfd`).
pub struct Event(OwnedFd);

impl Event {
    /// An event that is not raised.
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system call with constant arguments.
        owned(unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) }).map(Self)
    }

    /// Raises it.
    pub fn raise(&self) {
        let one = 1u64;
        // SAFETY: `one` is valid for reads of its 8 bytes. Failing with EAGAIN, it is raised already.
        let _ = size(|| unsafe { libc::write(self.0.as_raw_fd(), std::ptr::from_ref(&one).cast(), 8) });
    }

    /// Takes it back.
    pub fn clear(&self) {
        let mut count = 0u64;
        // SAFETY: `count` is valid for writes of its 8 bytes. Failing with EAGAIN, it was not raised.
        let _ = size(|| unsafe { libc::read(self.0.as_raw_fd(), std::ptr::from_mut(&mut count).cast(), 8) });
    }
}

impl AsRawFd for Event {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// `shutdown(SHUT_RD)`: nothing more is taken from the other side.
pub fn shutdown_read(socket: &Socket) {
    // SAFETY: the descriptor is valid for the life of `socket`.
    unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_RD) };
}
