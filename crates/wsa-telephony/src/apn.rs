// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The APN an MMS exchange goes through (`OpenApn`, `WaitForAddress`, `Resolve` and
//! `ConnectThrough` of `legacy/src/telephony/MmsRelay.cpp`): a packet context of its own on the
//! modem (`ConnectivityManager.AcquireConnectionAsync`), with its own interface, name servers and
//! address; the PC's internet stays as it is.
//!
//! Fixes against the C++: an APN with both an IPv4 and an IPv6 address is tried with both (the C++
//! used IPv4 only, so a server known only by an IPv6 address was unreachable), and the host's stop
//! ends each of the steps.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream};
use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use windows::Networking::Connectivity::{
    CellularApnAuthenticationType, CellularApnContext, ConnectionSession, ConnectivityManager,
};
use windows_core::HSTRING;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST, DNS_QUERY_REQUEST_VERSION1, DNS_QUERY_RESULT, DNS_QUERY_RESULTS_VERSION1, DNS_QUERY_STANDARD,
    DNS_TYPE_A, DNS_TYPE_AAAA, DnsFree, DnsFreeRecordList, DnsQueryEx,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToIndex, FreeMibTable,
    GetUnicastIpAddressTable, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, INVALID_SOCKET, IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPPROTO_TCP,
    IPV6_UNICAST_IF, IpDadStatePreferred, POLLOUT, SOCK_STREAM, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET, SOCKET_ERROR,
    WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSAEWOULDBLOCK, WSAGetLastError, WSAPOLLFD, WSAPoll, WSASocketW,
    bind, connect, setsockopt,
};

use wsa_hyperv::StopToken;
use wsa_proto::telephony::MmsRequest;

use crate::mms::Network;

/// A guard: Windows gives the APN's new interface its address within seconds (`kAddressWaitMs`).
const ADDRESS_WAIT: Duration = Duration::from_millis(15_000);
/// A guard over Windows' own limit (about 21 s) for one connection attempt.
const CONNECT_WAIT: Duration = Duration::from_secs(60);
/// How often a connection attempt looks whether the host stops.
const CONNECT_SLICE_MS: i32 = 200;

/// The PC's modem as an exchange's network. Used in the multithreaded apartment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CellularNetwork;

/// The APN opened on the modem: a connection of its own, with its own interface (`ApnLink`).
pub(crate) struct ApnLink {
    session: ConnectionSession,
    index: u32,
    /// The interface's addresses, IPv4 first.
    addresses: Vec<SocketAddr>,
}

impl Drop for ApnLink {
    fn drop(&mut self) {
        let _ = self.session.Close(); // Windows ends the packet context
    }
}

/// `ApnSetting.AUTH_TYPE_*` as Windows' types (`AuthType`).
fn auth_type(request: &MmsRequest<'_>) -> CellularApnAuthenticationType {
    match request.auth_type {
        0 => CellularApnAuthenticationType::None,
        1 => CellularApnAuthenticationType::Pap,
        2 | 3 => CellularApnAuthenticationType::Chap,
        // Unset: Android tries PAP or CHAP when the APN has a user name.
        _ if request.user.is_empty() => CellularApnAuthenticationType::None,
        _ => CellularApnAuthenticationType::Pap,
    }
}

/// A `SOCKADDR_INET` as an address, and back.
///
/// # Safety
/// `address` holds the structure its family names.
unsafe fn from_sockaddr(address: &SOCKADDR_INET) -> Option<SocketAddr> {
    // SAFETY: the family is at the same place in every member of the union, and the member read is
    // the one it names; the address unions are plain bytes.
    unsafe {
        match address.si_family {
            AF_INET => {
                let ip = Ipv4Addr::from(address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
                Some((ip, u16::from_be(address.Ipv4.sin_port)).into())
            }
            AF_INET6 => {
                let a = &address.Ipv6;
                Some(SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::from(a.sin6_addr.u.Byte),
                    u16::from_be(a.sin6_port),
                    a.sin6_flowinfo,
                    a.Anonymous.sin6_scope_id,
                )))
            }
            _ => None,
        }
    }
}

fn to_sockaddr(address: &SocketAddr) -> (SOCKADDR_INET, i32) {
    let mut raw = SOCKADDR_INET::default();
    match address {
        SocketAddr::V4(a) => {
            let mut v4 = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: a.port().to_be(),
                ..Default::default()
            };
            v4.sin_addr.S_un.S_addr = u32::from_ne_bytes(a.ip().octets());
            raw.Ipv4 = v4;
            (raw, size_of::<SOCKADDR_IN>() as i32)
        }
        SocketAddr::V6(a) => {
            let mut v6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: a.port().to_be(),
                sin6_flowinfo: a.flowinfo(),
                ..Default::default()
            };
            v6.sin6_addr.u.Byte = a.ip().octets();
            v6.Anonymous.sin6_scope_id = a.scope_id();
            raw.Ipv6 = v6;
            (raw, size_of::<SOCKADDR_IN6>() as i32)
        }
    }
}

fn luid_value(luid: &NET_LUID_LH) -> u64 {
    // SAFETY: both members of the union are the same 64 bits.
    unsafe { luid.Value }
}

/// The interface's usable addresses, IPv4 first (IPv6: not link-local) (`InterfaceAddress`).
fn interface_addresses(luid: &NET_LUID_LH) -> Vec<SocketAddr> {
    let mut table = ptr::null_mut();
    // SAFETY: an out-pointer to a table the system allocates.
    if unsafe { GetUnicastIpAddressTable(AF_UNSPEC, &raw mut table) } != ERROR_SUCCESS || table.is_null() {
        return Vec::new();
    }
    // SAFETY: the table has NumEntries rows from `Table` on; the pointer is made from the whole
    // allocation, not from the one-row array. Freed below, after the last use.
    let rows: &[MIB_UNICASTIPADDRESS_ROW] =
        unsafe { std::slice::from_raw_parts((&raw const (*table).Table).cast(), (*table).NumEntries as usize) };
    let mut found: Vec<SocketAddr> = rows
        .iter()
        .filter(|row| luid_value(&row.InterfaceLuid) == luid_value(luid) && row.DadState == IpDadStatePreferred)
        // SAFETY: the system's rows hold the structure their family names.
        .filter_map(|row| unsafe { from_sockaddr(&row.Address) })
        .filter(|address| !matches!(address.ip(), IpAddr::V6(ip) if ip.is_unicast_link_local()))
        .collect();
    // SAFETY: the table of the call above, freed once.
    unsafe { FreeMibTable(table.cast()) };
    found.sort_by_key(SocketAddr::is_ipv6);
    found
}

/// Something changed (the notification) or the host stops: look again.
#[derive(Default)]
struct Bell {
    rung: Mutex<bool>,
    changed: Condvar,
}

impl Bell {
    fn ring(&self) {
        *self.rung.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }
    fn wait(&self, timeout: Duration) {
        let rung = self.rung.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut rung, _) = self
            .changed
            .wait_timeout_while(rung, timeout, |rung| !*rung)
            .unwrap_or_else(PoisonError::into_inner);
        *rung = false;
    }
}

unsafe extern "system" fn on_address_change(
    context: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: the context is the Bell that AddressWatch holds until the notification is cancelled.
    unsafe { &*context.cast::<Bell>() }.ring();
}

/// The system's notification of address changes, to `bell`.
struct AddressWatch {
    handle: HANDLE,
    _bell: Arc<Bell>,
}

impl AddressWatch {
    fn new(bell: &Arc<Bell>) -> Option<Self> {
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: the context stays valid until Drop has cancelled the notification (`_bell`).
        let error = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(on_address_change),
                Arc::as_ptr(bell).cast(),
                0,
                &raw mut handle,
            )
        };
        (error == ERROR_SUCCESS).then(|| Self {
            handle,
            _bell: Arc::clone(bell),
        })
    }
}

impl Drop for AddressWatch {
    fn drop(&mut self) {
        // SAFETY: this object's own handle, cancelled once, on a thread that is not the callback's;
        // it returns when no callback runs any more.
        unsafe { CancelMibChangeNotify2(self.handle) };
    }
}

/// The new interface's addresses; Windows may assign them just after the connection
/// (`WaitForAddress`). Empty after `timeout`, or when the host stops.
fn wait_for_addresses(luid: &NET_LUID_LH, timeout: Duration, stop: &StopToken) -> Vec<SocketAddr> {
    let bell = Arc::new(Bell::default());
    let on_stop = Arc::clone(&bell);
    let _stopping = stop.on_stop(move || on_stop.ring());
    let watch = AddressWatch::new(&bell);
    let deadline = Instant::now() + timeout;
    loop {
        let addresses = interface_addresses(luid);
        let left = deadline.saturating_duration_since(Instant::now());
        if !addresses.is_empty() || watch.is_none() || left.is_zero() || stop.is_stopped() {
            return addresses;
        }
        bell.wait(left);
    }
}

/// The addresses of `host` in one family, from the name servers of interface `index`; blocks.
fn query(host: &str, index: u32, ipv6: bool) -> Vec<IpAddr> {
    let name: Vec<u16> = host.encode_utf16().chain([0]).collect();
    let request = DNS_QUERY_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1 as _,
        QueryName: name.as_ptr(),
        QueryType: if ipv6 { DNS_TYPE_AAAA } else { DNS_TYPE_A } as _,
        QueryOptions: DNS_QUERY_STANDARD as _,
        InterfaceIndex: index,
        ..Default::default()
    };
    let mut result = DNS_QUERY_RESULT {
        Version: DNS_QUERY_RESULTS_VERSION1 as _,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: without a completion callback the call is synchronous: the request, its name and the
    // result outlive it. The records are the caller's, a list of structures whose `Data` is the
    // member their type names, freed once after the last use.
    unsafe {
        let status = DnsQueryEx(&raw const request, &raw mut result, ptr::null_mut());
        if status == 0 {
            let mut record = result.pQueryRecords;
            while let Some(r) = record.as_ref() {
                if u32::from(r.wType) == u32::from(request.QueryType) {
                    found.push(if ipv6 {
                        IpAddr::from(r.Data.AAAA.Ip6Address.IP6Byte)
                    } else {
                        IpAddr::from(r.Data.A.IpAddress.to_ne_bytes())
                    });
                }
                record = r.pNext;
            }
        }
        if !result.pQueryRecords.is_null() {
            DnsFree(result.pQueryRecords.cast(), DnsFreeRecordList);
        }
    }
    found
}

/// [`query`], given up when the host stops (its thread then ends by itself).
fn look_up(host: &str, index: u32, ipv6: bool, stop: &StopToken) -> Vec<IpAddr> {
    let (send, answer) = mpsc::channel();
    let stopped = send.clone();
    let _stopping = stop.on_stop(move || {
        let _ = stopped.send(Vec::new());
    });
    let host = host.to_owned();
    std::thread::spawn(move || {
        let _ = send.send(query(&host, index, ipv6));
    });
    answer.recv().unwrap_or_default()
}

/// A connection out of one interface only: from its address, with the interface pinned
/// (`ConnectThrough`).
fn connect_through(index: u32, local: &SocketAddr, target: &SocketAddr, stop: &StopToken) -> Option<TcpStream> {
    let (local, local_size) = to_sockaddr(local);
    let (target_raw, target_size) = to_sockaddr(target);
    let (family, level, option, pin) = if target.is_ipv4() {
        (AF_INET, IPPROTO_IP, IP_UNICAST_IF, index.to_be()) // IPv4 wants it in network order
    } else {
        (AF_INET6, IPPROTO_IPV6, IPV6_UNICAST_IF, index)
    };
    // SAFETY: no pointers; the new socket is owned by the stream at once, which closes it.
    let stream = unsafe {
        let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
        let s = WSASocketW(i32::from(family), SOCK_STREAM, IPPROTO_TCP, ptr::null(), 0, flags);
        if s == INVALID_SOCKET {
            return None;
        }
        TcpStream::from_raw_socket(s as RawSocket)
    };
    stream.set_nonblocking(true).ok()?;
    let s = stream.as_raw_socket() as usize;
    // SAFETY: the stream's live socket; each pointer is to a local of the size given with it.
    let connecting = unsafe {
        setsockopt(s, level, option, (&raw const pin).cast(), size_of::<u32>() as i32);
        bind(s, (&raw const local).cast(), local_size) == 0
            && (connect(s, (&raw const target_raw).cast(), target_size) == 0 || WSAGetLastError() == WSAEWOULDBLOCK)
    };
    if !connecting {
        return None;
    }
    let deadline = Instant::now() + CONNECT_WAIT;
    loop {
        if stop.is_stopped() || Instant::now() >= deadline {
            return None;
        }
        let mut poll = WSAPOLLFD {
            fd: s,
            events: POLLOUT,
            revents: 0,
        };
        // SAFETY: one structure, on a live socket.
        match unsafe { WSAPoll(&raw mut poll, 1, CONNECT_SLICE_MS) } {
            0 => continue,
            SOCKET_ERROR => return None,
            _ => break,
        }
    }
    // Refused or unreachable: an error is pending, or there is no peer.
    if stream.take_error().ok()?.is_some() || stream.peer_addr().is_err() {
        return None;
    }
    stream.set_nonblocking(false).ok()?;
    Some(stream)
}

/// The interface of `session`'s connection: its LUID and index.
fn interface_of(apn: &str, session: &ConnectionSession) -> Option<(NET_LUID_LH, u32)> {
    let adapter = session.ConnectionProfile().and_then(|p| p.NetworkAdapter());
    let Ok(id) = adapter.and_then(|a| a.NetworkAdapterId()) else {
        log!("mms: Windows opened APN {apn} but gave no interface");
        return None;
    };
    let id = windows_sys::core::GUID {
        data1: id.data1,
        data2: id.data2,
        data3: id.data3,
        data4: id.data4,
    };
    let mut luid = NET_LUID_LH::default();
    let mut index = 0;
    // SAFETY: in- and out-pointers to locals.
    let known = unsafe {
        ConvertInterfaceGuidToLuid(&raw const id, &raw mut luid) == ERROR_SUCCESS
            && ConvertInterfaceLuidToIndex(&raw const luid, &raw mut index) == ERROR_SUCCESS
    };
    if !known {
        log!("mms: the interface of APN {apn} is not known to the network stack");
        return None;
    }
    Some((luid, index))
}

/// The packet context, waited for; the host's stop cancels it.
fn acquire(request: &MmsRequest<'_>, stop: &StopToken) -> windows_core::Result<ConnectionSession> {
    let context = CellularApnContext::new()?;
    context.SetAccessPointName(&HSTRING::from(request.apn))?;
    context.SetUserName(&HSTRING::from(request.user))?;
    context.SetPassword(&HSTRING::from(request.password))?;
    context.SetAuthenticationType(auth_type(request))?;
    let operation = ConnectivityManager::AcquireConnectionAsync(&context)?;
    let cancelled = operation.clone();
    let _stopping = stop.on_stop(move || {
        let _ = cancelled.Cancel();
    });
    operation.join()
}

impl Network for CellularNetwork {
    type Link = ApnLink;
    type Server = TcpStream;

    fn open(&self, request: &MmsRequest<'_>, stop: &StopToken) -> Option<ApnLink> {
        let apn = request.apn;
        let session = match acquire(request, stop) {
            Ok(session) => session,
            Err(e) => {
                log!("mms: Windows did not open APN {apn} (0x{:08X})", e.code().0);
                return None;
            }
        };
        // Closed on every way out from here.
        let mut link = ApnLink {
            session,
            index: 0,
            addresses: Vec::new(),
        };
        let (luid, index) = interface_of(apn, &link.session)?;
        link.index = index;
        link.addresses = wait_for_addresses(&luid, ADDRESS_WAIT, stop);
        if link.addresses.is_empty() {
            log!("mms: APN {apn} got no address within {} s", ADDRESS_WAIT.as_secs());
            return None;
        }
        Some(link)
    }

    fn connect(&self, link: &ApnLink, request: &MmsRequest<'_>, stop: &StopToken) -> Option<TcpStream> {
        let MmsRequest { apn, host, port, .. } = *request;
        let literal: Option<IpAddr> = host.parse().ok();
        let mut known = false;
        for ipv6 in [false, true] {
            // One address of each family is enough to connect from.
            let Some(local) = link.addresses.iter().find(|a| a.is_ipv6() == ipv6) else {
                continue;
            };
            // A literal, or the name looked up through the APN's own name servers (an operator's MMS
            // server may have a name only its network knows).
            let targets = match literal {
                Some(ip) if ip.is_ipv6() == ipv6 => vec![ip],
                Some(_) => Vec::new(),
                None => look_up(host, link.index, ipv6, stop),
            };
            known |= !targets.is_empty();
            for ip in targets {
                if let Some(server) = connect_through(link.index, local, &SocketAddr::new(ip, port), stop) {
                    return Some(server);
                }
            }
        }
        if !known && literal.is_none() {
            log!("mms: the name {host} is not known through APN {apn}");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;
    use wsa_hyperv::StopSource;

    /// The loopback interface: index 1, its address always there.
    const LOOPBACK: u32 = 1;

    fn loopback_luid() -> NET_LUID_LH {
        let mut luid = NET_LUID_LH::default();
        // SAFETY: an out-pointer to a local.
        let error = unsafe {
            windows_sys::Win32::NetworkManagement::IpHelper::ConvertInterfaceIndexToLuid(LOOPBACK, &raw mut luid)
        };
        assert_eq!(error, ERROR_SUCCESS);
        luid
    }

    #[test]
    fn auth_types() {
        let of = |auth_type, user| {
            super::auth_type(&MmsRequest {
                apn: "a",
                auth_type,
                user,
                password: "",
                host: "h",
                port: 80,
            })
        };
        assert_eq!(of(0, "u"), CellularApnAuthenticationType::None);
        assert_eq!(of(1, ""), CellularApnAuthenticationType::Pap);
        assert_eq!(of(2, ""), CellularApnAuthenticationType::Chap);
        assert_eq!(of(3, ""), CellularApnAuthenticationType::Chap);
        assert_eq!(of(-1, ""), CellularApnAuthenticationType::None);
        assert_eq!(of(-1, "u"), CellularApnAuthenticationType::Pap);
        assert_eq!(of(9, "u"), CellularApnAuthenticationType::Pap);
    }

    #[test]
    fn socket_addresses_round_trip() {
        for text in ["10.1.2.3:8080", "[2001:db8::7]:80", "[fe80::1%5]:1"] {
            let address: SocketAddr = text.parse().unwrap();
            let (raw, _) = to_sockaddr(&address);
            // SAFETY: made by to_sockaddr.
            assert_eq!(unsafe { from_sockaddr(&raw) }, Some(address));
        }
        // SAFETY: an unspecified family names no member.
        assert_eq!(unsafe { from_sockaddr(&SOCKADDR_INET::default()) }, None);
    }

    #[test]
    fn addresses_of_an_interface() {
        let never = StopToken::never();
        let found = wait_for_addresses(&loopback_luid(), Duration::from_secs(1), &never);
        assert_eq!(found[0], "127.0.0.1:0".parse().unwrap());
        // An interface that does not exist: waited for, until the time or the stop.
        let nowhere = NET_LUID_LH { Value: 1 };
        assert!(wait_for_addresses(&nowhere, Duration::from_millis(50), &never).is_empty());
        let source = StopSource::new();
        let token = source.token();
        let started = Instant::now();
        let waiter = std::thread::spawn(move || {
            wait_for_addresses(&NET_LUID_LH { Value: 1 }, Duration::from_secs(60), &token).len()
        });
        std::thread::sleep(Duration::from_millis(50));
        source.request_stop();
        assert_eq!(waiter.join().unwrap(), 0);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn connects_out_of_the_interface() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = listener.local_addr().unwrap();
        let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let never = StopToken::never();
        let mut near = connect_through(LOOPBACK, &local, &target, &never).unwrap();
        let (mut far, from) = listener.accept().unwrap();
        assert_eq!(from, near.local_addr().unwrap());
        near.write_all(b"ping").unwrap();
        let mut buffer = [0u8; 4];
        far.read_exact(&mut buffer).unwrap();
        let reader = std::thread::spawn(move || near.read(&mut [0u8; 4]).unwrap()); // blocking again
        std::thread::sleep(Duration::from_millis(50));
        far.write_all(b"ok").unwrap();
        assert_eq!(reader.join().unwrap(), 2);
        // A closed port, and a host that stops.
        drop((far, listener));
        assert!(connect_through(LOOPBACK, &local, &target, &never).is_none());
        let source = StopSource::new();
        source.request_stop();
        assert!(connect_through(LOOPBACK, &local, &target, &source.token()).is_none());
    }

    #[test]
    fn a_stop_ends_a_look_up() {
        let source = StopSource::new();
        source.request_stop();
        // A name without a dot that Windows answers itself: no query leaves the PC.
        let started = Instant::now();
        let _ = look_up("localhost", LOOPBACK, false, &source.token());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[ignore = "opens a second packet context on this PC's real modem (a data connection)"]
    fn real_apn() {
        let request = MmsRequest {
            apn: "mms",
            auth_type: -1,
            user: "",
            password: "",
            host: "example.com",
            port: 80,
        };
        let _ = CellularNetwork.open(&request, &StopToken::never());
    }
}
