// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Sockets init creates for a service (`socket <name> ...` in its `.rc`): the Rust version of
//! libcutils' `android_get_control_socket`.
#![allow(unsafe_code)]

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{FromRawFd, OwnedFd};

use crate::socket::Socket;

/// The descriptor init passed in `ANDROID_SOCKET_<name>` for `/dev/socket/<name>`, as libcutils
/// checks it: a number, an open descriptor, and a local socket bound to that path.
pub fn control_socket(name: &str) -> io::Result<Socket> {
    let key: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let value = std::env::var(format!("ANDROID_SOCKET_{key}")).map_err(|_| io::Error::from(io::ErrorKind::NotFound))?;
    let fd: libc::c_int = value.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if fd < 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: F_GETFD only reads the descriptor's flags; an invalid number fails with EBADF.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sockaddr_un is plain old data; all zeroes is a valid value.
    let mut addr: libc::sockaddr_un = unsafe { zeroed() };
    let mut size = size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: `addr` and `size` are valid for writes and `size` holds the buffer's size.
    if unsafe { libc::getsockname(fd, std::ptr::from_mut(&mut addr).cast(), &mut size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let path: Vec<u8> = addr
        .sun_path
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| u8::from_ne_bytes(c.to_ne_bytes())) // c_char: i8 on x86_64, u8 on ARM64
        .collect();
    if path != format!("/dev/socket/{name}").into_bytes() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: init handed this descriptor to the service for it to own; it is open (F_GETFD) and
    // nothing else in the process takes it.
    Ok(Socket::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}
