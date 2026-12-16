// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A socket descriptor of any family (vsock, local, TCP) with the calls the daemons make.
//!
//! Only the calls each daemon's SELinux domain allows are made, and only when the daemon asks:
//! nothing here sets socket options behind its back (`wsa_usb` may not even `getopt`).
#![allow(unsafe_code)]

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

/// A socket. Closed when dropped.
#[derive(Debug)]
pub struct Socket(OwnedFd);

/// A new descriptor from a call that returns -1 and sets `errno` on failure.
pub(crate) fn owned(fd: libc::c_int) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by the kernel as a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Repeats a call interrupted by a signal (`TEMP_FAILURE_RETRY`).
fn retry(mut call: impl FnMut() -> isize) -> io::Result<usize> {
    loop {
        let n = call();
        if n >= 0 {
            return Ok(n.unsigned_abs());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// A TCP listener on 127.0.0.1:`port` (`SOCK_CLOEXEC`, `SO_REUSEADDR`, `bind`, `listen`, as
/// `proxy.cpp` does; std's `TcpListener` has no say in the backlog).
pub fn listen_loopback(port: u16, backlog: i32) -> io::Result<Socket> {
    // SAFETY: plain system call with constant arguments.
    let fd = owned(unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) })?;
    let on: libc::c_int = 1;
    // SAFETY: `on` is valid for reads of the size given; the descriptor is valid.
    let set = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            std::ptr::from_ref(&on).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sockaddr_in is plain old data; all zeroes is a valid value.
    let mut addr: libc::sockaddr_in = unsafe { zeroed() };
    addr.sin_family = libc::AF_INET as libc::sa_family_t;
    addr.sin_port = port.to_be();
    addr.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
    // SAFETY: `addr` is a valid sockaddr_in and the length is its size.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            std::ptr::from_ref(&addr).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if bound != 0 {
        return Err(io::Error::last_os_error());
    }
    let socket = Socket(fd);
    socket.listen(backlog)?;
    Ok(socket)
}

impl Socket {
    /// `listen(2)`.
    pub fn listen(&self, backlog: i32) -> io::Result<()> {
        // SAFETY: the descriptor is valid for the life of `self`.
        if unsafe { libc::listen(self.0.as_raw_fd(), backlog) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// `accept4(2)` with `SOCK_CLOEXEC`, without the peer's address.
    pub fn accept(&self) -> io::Result<Socket> {
        let n = retry(|| {
            // SAFETY: a null address and length are allowed: the peer's address is not wanted.
            let fd = unsafe {
                libc::accept4(
                    self.0.as_raw_fd(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    libc::SOCK_CLOEXEC,
                )
            };
            fd as isize
        })?;
        // `n` fits: accept4 returned a descriptor.
        Ok(Socket(owned(n as libc::c_int)?))
    }

    /// `recv(2)`; with `dont_wait`, `MSG_DONTWAIT` (no data yet is [`io::ErrorKind::WouldBlock`]).
    /// 0 is the end of the stream.
    pub fn recv(&self, buf: &mut [u8], dont_wait: bool) -> io::Result<usize> {
        let flags = if dont_wait { libc::MSG_DONTWAIT } else { 0 };
        retry(|| {
            // SAFETY: `buf` is valid for writes of `buf.len()` bytes.
            unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), flags) }
        })
    }

    /// `send(2)` with `MSG_NOSIGNAL`; with `dont_wait`, also `MSG_DONTWAIT`.
    pub fn send(&self, buf: &[u8], dont_wait: bool) -> io::Result<usize> {
        let flags = libc::MSG_NOSIGNAL | if dont_wait { libc::MSG_DONTWAIT } else { 0 };
        retry(|| {
            // SAFETY: `buf` is valid for reads of `buf.len()` bytes.
            unsafe { libc::send(self.0.as_raw_fd(), buf.as_ptr().cast(), buf.len(), flags) }
        })
    }

    /// Sends everything, blocking (`SendAll` of the C++ daemons): a send of 0 bytes is an error.
    pub fn send_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            match self.send(buf, false)? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => buf = &buf[n..],
            }
        }
        Ok(())
    }

    /// Fills `buf`, blocking (`RecvAll` of the C++ daemons): the end of the stream first is
    /// [`io::ErrorKind::UnexpectedEof`].
    pub fn recv_exact(&self, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            match self.recv(buf, false)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => buf = &mut buf[n..],
            }
        }
        Ok(())
    }

    /// `shutdown(SHUT_WR)`: the end of what this side sends (a half close). Errors are ignored,
    /// as in the C++ daemons.
    pub fn shutdown_write(&self) {
        // SAFETY: the descriptor is valid for the life of `self`.
        unsafe { libc::shutdown(self.0.as_raw_fd(), libc::SHUT_WR) };
    }

    /// `shutdown(SHUT_RDWR)`: a thread blocked on this socket wakes up. Errors are ignored.
    pub fn shutdown_both(&self) {
        // SAFETY: the descriptor is valid for the life of `self`.
        unsafe { libc::shutdown(self.0.as_raw_fd(), libc::SHUT_RDWR) };
    }

    /// `O_NONBLOCK` with `fcntl(2)`.
    pub fn set_nonblocking(&self) -> io::Result<()> {
        let fd = self.0.as_raw_fd();
        // SAFETY: F_GETFL takes no argument; the descriptor is valid.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: F_SETFL takes an int argument; the descriptor is valid.
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl From<OwnedFd> for Socket {
    fn from(fd: OwnedFd) -> Self {
        Self(fd)
    }
}

impl From<Socket> for OwnedFd {
    fn from(s: Socket) -> Self {
        s.0
    }
}

impl From<std::net::TcpListener> for Socket {
    fn from(l: std::net::TcpListener) -> Self {
        Self(l.into())
    }
}

impl From<std::os::unix::net::UnixStream> for Socket {
    fn from(s: std::os::unix::net::UnixStream) -> Self {
        Self(s.into())
    }
}

impl From<std::os::unix::net::UnixListener> for Socket {
    fn from(l: std::os::unix::net::UnixListener) -> Self {
        Self(l.into())
    }
}

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn pair() -> (Socket, Socket) {
        let (a, b) = UnixStream::pair().unwrap();
        (a.into(), b.into())
    }

    #[test]
    fn whole_messages_and_ends() {
        let (a, b) = pair();
        let mut buffer = [0; 4];
        assert_eq!(b.recv(&mut buffer, true).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        a.send_all(b"abcdef").unwrap();
        b.recv_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"abcd");
        a.shutdown_write();
        assert_eq!(
            b.recv_exact(&mut buffer).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        b.send_all(b"back").unwrap(); // the other direction stays open
        a.recv_exact(&mut buffer).unwrap();
        a.shutdown_both();
        assert!(b.send_all(b"x").is_err()); // EPIPE, and no SIGPIPE
        b.set_nonblocking().unwrap();
    }

    #[test]
    fn loopback_listener() {
        const PORT: u16 = 41081;
        let listener = listen_loopback(PORT, 1).unwrap();
        let client = std::net::TcpStream::connect(("127.0.0.1", PORT)).unwrap();
        let server = listener.accept().unwrap();
        server.send_all(b"hi").unwrap();
        let client = Socket::from(OwnedFd::from(client));
        let mut buffer = [0; 2];
        client.recv_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"hi");
        assert!(listen_loopback(PORT, 1).is_err()); // taken
    }
}
