// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The connection to the adb server of `ForgetInAdbServer` (`legacy/src/host/AdbRelay.cpp`): a
//! refused connection to this PC must fail at once (`SIO_TCP_INITIAL_RTO` without SYN
//! retransmissions), which `std::net` cannot ask for before connecting.
#![allow(unsafe_code)]

use std::net::TcpStream;
use std::os::windows::io::FromRawSocket;
use std::time::Duration;

use windows_sys::Win32::Networking::WinSock::{
    AF_INET, INVALID_SOCKET, IPPROTO_TCP, SIO_TCP_INITIAL_RTO, SOCK_STREAM, SOCKADDR, SOCKADDR_IN,
    TCP_INITIAL_RTO_PARAMETERS, WSAIoctl, closesocket, connect, socket,
};

use super::{SERIALS, disconnect_request};
use crate::hooks::log;
use crate::io::{read_exact, write_all};

/// `TCP_INITIAL_RTO_UNSPECIFIED_RTT`: `((USHORT)-1)`.
const UNSPECIFIED_RTT: u16 = 0xFFFF;
/// `TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS`: `((UCHAR)-2)`.
const NO_SYN_RETRANSMISSIONS: u8 = 0xFE;
/// A server that does not answer is left alone: stopping WSA never hangs on it.
const LIMIT: Duration = Duration::from_secs(2);

/// A connection to 127.0.0.1:`port` that fails at once when nothing listens.
fn connect_now(port: u16) -> Option<TcpStream> {
    // Starts Winsock for this process (std::net), once.
    let _ = std::net::UdpSocket::bind("127.0.0.1:0");
    // SAFETY: plain arguments; the result is checked.
    let s = unsafe { socket(i32::from(AF_INET), SOCK_STREAM, IPPROTO_TCP) };
    if s == INVALID_SOCKET {
        return None;
    }
    // Windows repeats a refused connection to its own address for about two seconds; without an
    // adb server the answer must come at once.
    let rto = TCP_INITIAL_RTO_PARAMETERS {
        Rtt: UNSPECIFIED_RTT,
        MaxSynRetransmissions: NO_SYN_RETRANSMISSIONS,
    };
    let mut bytes = 0u32;
    // SAFETY: a live socket; the input buffer is the parameters' struct, no output, no overlapped.
    unsafe {
        WSAIoctl(
            s,
            SIO_TCP_INITIAL_RTO,
            std::ptr::from_ref(&rto).cast(),
            size_of::<TCP_INITIAL_RTO_PARAMETERS>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes,
            std::ptr::null_mut(),
            None,
        )
    };
    let mut address = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        ..Default::default()
    };
    address.sin_addr.S_un.S_addr = u32::from_ne_bytes([127, 0, 0, 1]);
    // SAFETY: a live socket and a SOCKADDR_IN of its exact size.
    let r = unsafe {
        connect(
            s,
            std::ptr::from_ref(&address).cast::<SOCKADDR>(),
            size_of::<SOCKADDR_IN>() as i32,
        )
    };
    if r != 0 {
        // SAFETY: the socket made above, closed once.
        unsafe { closesocket(s) };
        return None;
    }
    // SAFETY: a connected socket owned here, handed over to the stream.
    let stream = unsafe { TcpStream::from_raw_socket(s as u64) };
    stream.set_read_timeout(Some(LIMIT)).ok()?;
    stream.set_write_timeout(Some(LIMIT)).ok()?;
    Some(stream)
}

/// [`super::forget_in_adb_server`] with the adb server on `port` (tests use a fake server).
pub fn forget_in_adb_server_at(port: u16) {
    for serial in SERIALS {
        let Some(stream) = connect_now(port) else {
            break; // no adb server: nothing to forget
        };
        // The adb server answers "OKAY" or "FAIL" (a device it does not know), each followed by a
        // message.
        let mut answer = [0u8; 4];
        if write_all(&stream, disconnect_request(serial).as_bytes())
            && read_exact(&stream, &mut answer)
            && &answer == b"OKAY"
        {
            log!("adb: the adb server forgot {serial}");
        }
    }
}
