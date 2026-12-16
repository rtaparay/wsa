// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Hyper-V sockets to WSA's Android: [`HvSocket`] and one connection attempt (`Connect` of
//! `legacy/src/host/Guest.cpp`).
//!
//! A Hyper-V socket (`AF_HYPERV`, `SOCK_STREAM`, `HV_PROTOCOL_RAW`) addresses a service of a VM:
//! `SOCKADDR_HV { Family, Reserved, VmId, ServiceId }` (Windows SDK `hvsocket.h`). The service of
//! vsock port P of a Linux guest is [`wsa_proto::vsock::service_guid`]. Connecting needs no
//! registration in the registry (only listening on the host does).
#![allow(unsafe_code)]

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::io::{
    AsRawSocket, AsSocket, BorrowedSocket, FromRawSocket, IntoRawSocket, OwnedSocket, RawSocket,
};
use std::sync::{Arc, Weak};
use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::{
    AF_HYPERV, INVALID_SOCKET, SD_BOTH, SD_RECEIVE, SD_SEND, SOCK_STREAM, SOCKADDR, SOCKET, SOCKET_ERROR,
    WSAGetLastError, closesocket, connect, recv, send, setsockopt, shutdown, socket,
};
use windows_sys::Win32::System::Hypervisor::{HV_PROTOCOL_RAW, HVSOCKET_CONNECT_TIMEOUT, SOCKADDR_HV};
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::core::GUID;
use wsa_proto::vsock::{Guid, service_guid};

use crate::StopToken;
use crate::stop::StopCallback;

/// While Android boots and its HAL does not listen yet: a connect attempt waits this long
/// (`kConnectTimeoutMs`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(2000);

pub(crate) fn win_guid(g: &Guid) -> GUID {
    GUID {
        data1: g.data1,
        data2: g.data2,
        data3: g.data3,
        data4: g.data4,
    }
}

/// The address of vsock `port` of VM `vm` (`SOCKADDR_HV` of `Connect`).
pub(crate) fn address(vm: &Guid, port: u32) -> SOCKADDR_HV {
    SOCKADDR_HV {
        Family: AF_HYPERV,
        Reserved: 0,
        VmId: win_guid(vm),
        ServiceId: win_guid(&service_guid(port)),
    }
}

fn last_error() -> io::Error {
    // SAFETY: reads the calling thread's Winsock error; no arguments.
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}

/// The socket itself; closed when the last [`HvSocket`] reference goes (a [`ShutdownHandle`] only
/// borrows it for the moment of its call).
#[derive(Debug)]
struct Owned(SOCKET);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the socket is owned here and closed exactly once.
        unsafe { closesocket(self.0) };
    }
}

impl Owned {
    fn shutdown_and_cancel(&self) {
        // SAFETY: a live socket owned by `self`. A Hyper-V socket's shutdown only tells Android; a
        // read blocked here returns once Android closes its end, so the socket's I/O is cancelled
        // too (the read ends with WSA_OPERATION_ABORTED). A SOCKET is a kernel handle for CancelIoEx.
        unsafe {
            shutdown(self.0, SD_BOTH);
            CancelIoEx(self.0 as HANDLE, std::ptr::null());
        }
    }
}

/// A connected Hyper-V socket with blocking I/O; closed on drop.
///
/// `Read` and `Write` are implemented for `HvSocket` and for `&HvSocket`, so one thread may read
/// while another writes (as `TcpStream`). [`HvSocket::shutdown_on_stop`] ends blocking I/O when a
/// stop is requested; [`OwnedSocket`] conversions hand the socket to other code.
#[derive(Debug)]
pub struct HvSocket {
    inner: Arc<Owned>,
}

/// Shuts an [`HvSocket`] down and cancels its pending I/O from any thread, as long as the socket is
/// open; a no-op afterwards. Made by [`HvSocket::shutdown_handle`].
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    inner: Weak<Owned>,
}

impl ShutdownHandle {
    /// `shutdown(SD_BOTH)` and `CancelIoEx` on the socket, if it is still open.
    pub fn shutdown(&self) {
        if let Some(owned) = self.inner.upgrade() {
            owned.shutdown_and_cancel();
        }
    }
}

impl HvSocket {
    fn from_socket(s: SOCKET) -> Self {
        Self {
            inner: Arc::new(Owned(s)),
        }
    }

    fn raw(&self) -> SOCKET {
        self.inner.0
    }

    /// Shuts down reading, writing or both (`shutdown`).
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let how = match how {
            Shutdown::Read => SD_RECEIVE,
            Shutdown::Write => SD_SEND,
            Shutdown::Both => SD_BOTH,
        };
        // SAFETY: a live socket owned by `self`.
        if unsafe { shutdown(self.raw(), how) } == SOCKET_ERROR {
            Err(last_error())
        } else {
            Ok(())
        }
    }

    /// Cancels the socket's pending I/O on every thread (`CancelIoEx`): a blocked read or write
    /// ends with `WSA_OPERATION_ABORTED`.
    pub fn cancel_io(&self) {
        // SAFETY: a live socket owned by `self`; a SOCKET is a kernel handle for CancelIoEx.
        unsafe { CancelIoEx(self.raw() as HANDLE, std::ptr::null()) };
    }

    /// A handle that shuts this socket down from another thread (see [`ShutdownHandle`]).
    #[must_use]
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle {
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Shuts the socket down and cancels its I/O when `stop` is requested (at once if it was): what
    /// `Guest::Serve` registers around each session. Keep the guard while the socket is used.
    #[must_use = "dropping the guard deregisters the callback"]
    pub fn shutdown_on_stop(&self, stop: &StopToken) -> StopCallback {
        let handle = self.shutdown_handle();
        stop.on_stop(move || handle.shutdown())
    }
}

fn read_raw(s: SOCKET, buf: &mut [u8]) -> io::Result<usize> {
    let len = i32::try_from(buf.len()).unwrap_or(i32::MAX);
    // SAFETY: `buf` is writable for `len` bytes; `s` is a live socket.
    let n = unsafe { recv(s, buf.as_mut_ptr(), len, 0) };
    if n == SOCKET_ERROR {
        Err(last_error())
    } else {
        Ok(usize::try_from(n).unwrap_or(0))
    }
}

fn write_raw(s: SOCKET, buf: &[u8]) -> io::Result<usize> {
    let len = i32::try_from(buf.len()).unwrap_or(i32::MAX);
    // SAFETY: `buf` is readable for `len` bytes; `s` is a live socket.
    let n = unsafe { send(s, buf.as_ptr(), len, 0) };
    if n == SOCKET_ERROR {
        Err(last_error())
    } else {
        Ok(usize::try_from(n).unwrap_or(0))
    }
}

impl Read for HvSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read_raw(self.raw(), buf)
    }
}

impl Read for &HvSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read_raw(self.raw(), buf)
    }
}

impl Write for HvSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write_raw(self.raw(), buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for &HvSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write_raw(self.raw(), buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl AsRawSocket for HvSocket {
    fn as_raw_socket(&self) -> RawSocket {
        self.raw() as RawSocket
    }
}

impl AsSocket for HvSocket {
    fn as_socket(&self) -> BorrowedSocket<'_> {
        // SAFETY: the socket stays open for as long as `self` is borrowed.
        unsafe { BorrowedSocket::borrow_raw(self.as_raw_socket()) }
    }
}

impl IntoRawSocket for HvSocket {
    fn into_raw_socket(self) -> RawSocket {
        let mut inner = self.inner;
        // Only a ShutdownHandle in the middle of its call holds another reference, for a moment.
        let owned = loop {
            match Arc::try_unwrap(inner) {
                Ok(owned) => break owned,
                Err(back) => {
                    inner = back;
                    std::thread::yield_now();
                }
            }
        };
        let raw = owned.0 as RawSocket;
        std::mem::forget(owned);
        raw
    }
}

impl FromRawSocket for HvSocket {
    unsafe fn from_raw_socket(sock: RawSocket) -> Self {
        Self::from_socket(sock as SOCKET)
    }
}

impl From<HvSocket> for OwnedSocket {
    fn from(socket: HvSocket) -> Self {
        // SAFETY: `into_raw_socket` gives up ownership of an open socket, taken over here.
        unsafe { OwnedSocket::from_raw_socket(socket.into_raw_socket()) }
    }
}

impl From<OwnedSocket> for HvSocket {
    fn from(socket: OwnedSocket) -> Self {
        Self::from_socket(socket.into_raw_socket() as SOCKET)
    }
}

/// A new, unconnected Hyper-V stream socket (fails cleanly where Hyper-V sockets are unavailable,
/// typically with `WSAEAFNOSUPPORT`).
pub(crate) fn create() -> io::Result<HvSocket> {
    crate::sys::winsock();
    // SAFETY: plain arguments; the result is checked.
    let s = unsafe { socket(i32::from(AF_HYPERV), SOCK_STREAM, HV_PROTOCOL_RAW as i32) };
    if s == INVALID_SOCKET {
        Err(last_error())
    } else {
        Ok(HvSocket::from_socket(s))
    }
}

/// One connection attempt to vsock `port` of VM `vm`, blocking for at most [`CONNECT_TIMEOUT`]
/// (`Connect`).
pub(crate) fn connect_to(vm: &Guid, port: u32) -> io::Result<HvSocket> {
    let s = create()?;
    let timeout = u32::try_from(CONNECT_TIMEOUT.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: `timeout` is a DWORD that outlives the call; the option length matches it. As in the
    // C++, a refused option is not an error (the connect then uses the default time-out).
    unsafe {
        setsockopt(
            s.raw(),
            HV_PROTOCOL_RAW as i32,
            HVSOCKET_CONNECT_TIMEOUT as i32,
            std::ptr::from_ref(&timeout).cast(),
            size_of::<u32>() as i32,
        )
    };
    let addr = address(vm, port);
    // SAFETY: `addr` is a SOCKADDR_HV living through the call; its exact size is passed.
    let r = unsafe {
        connect(
            s.raw(),
            std::ptr::from_ref(&addr).cast::<SOCKADDR>(),
            size_of::<SOCKADDR_HV>() as i32,
        )
    };
    if r != 0 {
        return Err(last_error()); // the socket closes as `s` drops
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn sockaddr_hv_layout_matches_hvsocket_h() {
        // hvsocket.h: ADDRESS_FAMILY Family; USHORT Reserved; GUID VmId; GUID ServiceId (36 bytes).
        assert_eq!(size_of::<SOCKADDR_HV>(), 36);
        assert_eq!(offset_of!(SOCKADDR_HV, Family), 0);
        assert_eq!(offset_of!(SOCKADDR_HV, Reserved), 2);
        assert_eq!(offset_of!(SOCKADDR_HV, VmId), 4);
        assert_eq!(offset_of!(SOCKADDR_HV, ServiceId), 20);
        assert_eq!(AF_HYPERV, 34);
        assert_eq!(HV_PROTOCOL_RAW, 1);
        assert_eq!(HVSOCKET_CONNECT_TIMEOUT, 1);
    }

    #[test]
    fn address_carries_vm_and_service() {
        let vm = Guid {
            data1: 0x1234_5678,
            data2: 0x9ABC,
            data3: 0xDEF0,
            data4: [1, 2, 3, 4, 5, 6, 7, 8],
        };
        let a = address(&vm, wsa_proto::nfc::PORT);
        assert_eq!(a.Family, AF_HYPERV);
        assert_eq!(a.Reserved, 0);
        assert_eq!(
            (a.VmId.data1, a.VmId.data2, a.VmId.data3, a.VmId.data4),
            (vm.data1, vm.data2, vm.data3, vm.data4)
        );
        assert_eq!(a.ServiceId.data1, 0x5753_4E46);
        assert_eq!((a.ServiceId.data2, a.ServiceId.data3), (0xFACB, 0x11E6));
        assert_eq!(a.ServiceId.data4, [0xBD, 0x58, 0x64, 0x00, 0x6A, 0x79, 0x86, 0xD3]);
    }

    #[test]
    fn hyperv_socket_creation_succeeds_or_fails_cleanly() {
        match create() {
            Ok(s) => {
                // Unconnected: shutting down fails with a Winsock error, never a crash.
                let _ = s.shutdown(Shutdown::Both);
                s.cancel_io();
                let h = s.shutdown_handle();
                drop(s);
                h.shutdown(); // closed: a no-op
            }
            Err(e) => {
                // Hyper-V sockets unavailable: WSAEAFNOSUPPORT (10047) or another Winsock code.
                let code = e.raw_os_error().expect("a Winsock error code");
                assert!(code >= 10000, "unexpected error {e}");
            }
        }
    }

    #[test]
    fn connect_to_a_vm_that_does_not_exist_fails() {
        let nowhere = Guid {
            data1: 0xDEAD_BEEF,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        let e = connect_to(&nowhere, 0x5753_4E46).expect_err("no such VM");
        assert!(e.raw_os_error().is_some(), "{e}");
    }

    #[test]
    fn owned_socket_round_trip() {
        let Ok(s) = create() else { return };
        let raw = s.as_raw_socket();
        let owned: OwnedSocket = s.into();
        assert_eq!(owned.as_raw_socket(), raw);
        let back = HvSocket::from(owned);
        assert_eq!(back.as_raw_socket(), raw);
        assert_eq!(back.as_socket().as_raw_socket(), raw);
    }

    #[test]
    fn shutdown_on_stop_fires() {
        let Ok(s) = create() else { return };
        let source = crate::StopSource::new();
        let guard = s.shutdown_on_stop(&source.token());
        assert!(source.request_stop());
        drop(guard);
    }
}
