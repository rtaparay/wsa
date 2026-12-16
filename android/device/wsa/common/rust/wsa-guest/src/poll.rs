// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `poll(2)`: the daemons wait on descriptors only, never on a timer.
#![allow(unsafe_code)]

use std::io;

pub use libc::pollfd as PollFd;
pub use libc::{POLLERR, POLLHUP, POLLIN, POLLOUT, POLLRDHUP};

/// An entry; a negative `fd` is skipped by the kernel (its `revents` stays 0).
#[must_use]
pub const fn entry(fd: i32, events: i16) -> PollFd {
    PollFd { fd, events, revents: 0 }
}

/// Waits until an entry is ready or `timeout_ms` passes (-1: no limit). Interrupted waits are
/// repeated with the same timeout, as `TEMP_FAILURE_RETRY` does in the C++ daemons.
pub fn poll(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<usize> {
    loop {
        // SAFETY: `fds` is valid for reads and writes of `fds.len()` entries.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if n >= 0 {
            return Ok(n.unsigned_abs() as usize);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}
