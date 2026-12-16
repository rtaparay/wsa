// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! vsock listeners for the Windows host's connections (Hyper-V sockets on the Windows side), and
//! connections to it.
#![allow(unsafe_code)]

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::AsRawFd;

use crate::socket::{owned, Socket};

/// The Windows host's CID (`VMADDR_CID_HOST`); the only peer the daemons accept.
pub const HOST_CID: u32 = 2;

fn address(cid: u32, port: u32) -> libc::sockaddr_vm {
    // SAFETY: sockaddr_vm is plain old data; all zeroes is a valid value.
    let mut addr: libc::sockaddr_vm = unsafe { zeroed() };
    addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    addr.svm_cid = cid;
    addr.svm_port = port;
    addr
}

fn stream_socket() -> io::Result<Socket> {
    // SAFETY: plain system call with constant arguments.
    let fd = owned(unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) })?;
    Ok(Socket::from(fd))
}

/// A stream socket bound to `port` on any CID, listening with `backlog`
/// (`socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC)`, `bind`, `listen`, as the C++ daemons do).
pub fn listen(port: u32, backlog: i32) -> io::Result<Socket> {
    let socket = stream_socket()?;
    let addr = address(libc::VMADDR_CID_ANY, port);
    // SAFETY: `addr` is a valid sockaddr_vm and the length is its size.
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            std::ptr::from_ref(&addr).cast(),
            size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    if bound != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.listen(backlog)?;
    Ok(socket)
}

/// A connection to `port` of `cid` ([`HOST_CID`]: a service of Windows), blocking.
pub fn connect(cid: u32, port: u32) -> io::Result<Socket> {
    let socket = stream_socket()?;
    let addr = address(cid, port);
    loop {
        // SAFETY: `addr` is a valid sockaddr_vm and the length is its size.
        let connected = unsafe {
            libc::connect(
                socket.as_raw_fd(),
                std::ptr::from_ref(&addr).cast(),
                size_of::<libc::sockaddr_vm>() as libc::socklen_t,
            )
        };
        if connected == 0 {
            return Ok(socket);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// A connection and the peer's CID; `None` when the address is not a whole vsock address (the
/// check of `usb.cpp`: size and family).
pub fn accept(listener: &Socket) -> io::Result<(Socket, Option<u32>)> {
    loop {
        // SAFETY: sockaddr_vm is plain old data; all zeroes is a valid value.
        let mut peer: libc::sockaddr_vm = unsafe { zeroed() };
        let mut size = size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        // SAFETY: `peer` and `size` are valid for writes and `size` holds the buffer's size.
        let fd = unsafe {
            libc::accept4(
                listener.as_raw_fd(),
                std::ptr::from_mut(&mut peer).cast(),
                &mut size,
                libc::SOCK_CLOEXEC,
            )
        };
        if fd < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        let socket = Socket::from(owned(fd)?);
        let whole =
            size as usize == size_of::<libc::sockaddr_vm>() && libc::c_int::from(peer.svm_family) == libc::AF_VSOCK;
        return Ok((socket, whole.then_some(peer.svm_cid)));
    }
}

/// A connection from the Windows host, or `None` for one from anywhere else, which is closed with
/// the C++ daemons' warning ("Connection from CID %u refused").
pub fn accept_host(listener: &Socket) -> io::Result<Option<Socket>> {
    let (socket, cid) = accept(listener)?;
    if cid == Some(HOST_CID) {
        return Ok(Some(socket));
    }
    match cid {
        Some(cid) => log::warn!("Connection from CID {cid} refused"),
        None => log::warn!("Connection without a vsock address refused"),
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over the test machine's own vsock (`vsock_loopback`), on a port no bridge uses; without
    /// that module there is nothing to test.
    #[test]
    fn only_the_host_is_accepted() {
        const LOCAL_CID: u32 = 1; // VMADDR_CID_LOCAL
        const PORT: u32 = 0x5445_5354; // "TEST"
        let Ok(listener) = listen(PORT, 1) else { return };
        let Ok(client) = connect(LOCAL_CID, PORT) else { return };
        let (server, cid) = accept(&listener).unwrap();
        assert_eq!(cid, Some(LOCAL_CID));
        client.send_all(b"hello").unwrap();
        let mut buffer = [0; 5];
        server.recv_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"hello");
        let stranger = connect(LOCAL_CID, PORT).unwrap();
        assert!(accept_host(&listener).unwrap().is_none());
        assert_ne!(stranger.recv(&mut buffer, false).ok(), Some(5)); // closed
        println!("vsock loopback tested");
    }
}
