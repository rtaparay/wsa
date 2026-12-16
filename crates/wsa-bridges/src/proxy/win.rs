// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows side of the proxy bridge (`legacy/src/proxy/ProxyBridge.cpp`): WinHTTP's view of
//! the user's proxy (`WindowsProxy`, `FromScript`), the watch over the Internet Settings key and
//! the network (`Watch`), and the cancellable connection to the proxy (`ConnectTcp`).
#![allow(unsafe_code)]

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::io::FromRawSocket;

use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_SUCCESS, GlobalFree, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{CancelIPChangeNotify, NotifyAddrChange};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTO_DETECT_TYPE_DHCP,
    WINHTTP_AUTO_DETECT_TYPE_DNS_A, WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL,
    WINHTTP_AUTOPROXY_OPTIONS, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO, WinHttpCloseHandle,
    WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, FD_CONNECT, FD_CONNECT_BIT, FIONBIO, INVALID_SOCKET, IPPROTO_TCP, SOCK_STREAM, SOCKADDR,
    SOCKADDR_IN, SOCKADDR_IN6, SOCKET, TCP_NODELAY, WSAEADDRNOTAVAIL, WSAEINTR, WSAEWOULDBLOCK, WSAEnumNetworkEvents,
    WSAEventSelect, WSAGetLastError, WSANETWORKEVENTS, closesocket, connect, ioctlsocket, setsockopt, socket,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Registry::{
    KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RegNotifyChangeKeyValue,
};
use wsa_hyperv::{Guid, StopCallback, StopToken};
use wsa_win::handle::{RegKey, RegRoot};
use wsa_win::wide::{from_wide_z, to_wide_z};

use super::{ChangeWatch, ProxyEnv, Target, pick_from_list};
use crate::sys::{Event, wait_any};

const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
const PROBE_URL: &str = "https://www.google.com/";

/// A `GlobalAlloc`ed text WinHTTP hands out; freed on drop.
struct GlobalText(*mut u16);

impl GlobalText {
    fn text(&self) -> Option<String> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: WinHTTP returns NUL-terminated strings; the length is found before the slice is
        // made and the memory lives until drop.
        let slice = unsafe {
            let mut len = 0;
            while *self.0.add(len) != 0 {
                len += 1;
            }
            std::slice::from_raw_parts(self.0, len)
        };
        Some(from_wide_z(slice))
    }
}

impl Drop for GlobalText {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: memory WinHTTP allocated with GlobalAlloc and handed to the caller to free.
            unsafe { GlobalFree(self.0.cast()) };
        }
    }
}

/// A WinHTTP handle, closed on drop.
struct Internet(*mut core::ffi::c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle from WinHttpOpen, closed once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// What the proxy script or automatic detection picks for the probe URL: `Some(Some(proxy))`,
/// `Some(None)` for DIRECT, `None` when it could not be worked out (`FromScript`).
fn from_script(auto_detect: bool, script: Option<&str>) -> Option<Option<Target>> {
    let agent = to_wide_z(crate::PRODUCT);
    // SAFETY: a NUL-terminated agent name; no proxy name or bypass list.
    let session = Internet(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return None;
    }
    let script_wide = script.map(to_wide_z);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if let Some(url) = &script_wide {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = url.as_ptr();
    }
    if auto_detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    options.fAutoLogonIfChallenged = 1;
    let url = to_wide_z(PROBE_URL);
    let mut info = WINHTTP_PROXY_INFO::default();
    // SAFETY: `session` is open; `url`, `options` (and the script URL it points to) and `info` live
    // through the call.
    let ok = unsafe { WinHttpGetProxyForUrl(session.0, url.as_ptr(), &mut options, &mut info) };
    if ok == 0 {
        return None;
    }
    let proxy = GlobalText(info.lpszProxy);
    let _bypass = GlobalText(info.lpszProxyBypass);
    if info.dwAccessType != WINHTTP_ACCESS_TYPE_NAMED_PROXY {
        return Some(None);
    }
    // A script's answer is a list to try in turn ("a:80;b:80"): its first HTTP proxy.
    Some(proxy.text().and_then(|list| pick_from_list(&list)))
}

/// The HTTP proxy Windows uses for this user now: the proxy script or automatic detection first
/// (what it picks for `https://www.google.com/`; resolving it can take a few seconds), the proxy
/// set by hand when they find nothing. `None` when Windows connects directly or only through a
/// SOCKS proxy (`WindowsProxy`).
#[must_use]
pub fn windows_proxy() -> Option<Target> {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: `config` is writable; its strings are freed below.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } == 0 {
        return None;
    }
    let script = GlobalText(config.lpszAutoConfigUrl);
    let proxy = GlobalText(config.lpszProxy);
    let _bypass = GlobalText(config.lpszProxyBypass);
    let script = script.text();
    if (config.fAutoDetect != 0 || script.is_some())
        && let Some(found) = from_script(config.fAutoDetect != 0, script.as_deref())
    {
        return found;
    }
    proxy.text().and_then(|list| pick_from_list(&list))
}

fn last_wsa_error() -> i32 {
    // SAFETY: reads the calling thread's Winsock error.
    unsafe { WSAGetLastError() }
}

/// The socket address of `address` for `connect`.
fn sockaddr(address: &SocketAddr) -> (Vec<u8>, i32) {
    match address {
        SocketAddr::V4(v4) => {
            let mut a = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: v4.port().to_be(),
                ..Default::default()
            };
            a.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.ip().octets());
            // SAFETY: SOCKADDR_IN is plain data; its bytes are copied out.
            let bytes = unsafe {
                std::slice::from_raw_parts(std::ptr::from_ref(&a).cast::<u8>(), size_of::<SOCKADDR_IN>()).to_vec()
            };
            (bytes, size_of::<SOCKADDR_IN>() as i32)
        }
        SocketAddr::V6(v6) => {
            let mut a = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                ..Default::default()
            };
            a.sin6_addr.u.Byte = v6.ip().octets();
            a.Anonymous.sin6_scope_id = v6.scope_id();
            // SAFETY: SOCKADDR_IN6 is plain data; its bytes are copied out.
            let bytes = unsafe {
                std::slice::from_raw_parts(std::ptr::from_ref(&a).cast::<u8>(), size_of::<SOCKADDR_IN6>()).to_vec()
            };
            (bytes, size_of::<SOCKADDR_IN6>() as i32)
        }
    }
}

/// One attempt to `address`: the connected, blocking socket, or the Winsock error (`WSAEINTR` when
/// `ending` came first).
fn connect_one(address: &SocketAddr, connected: &Event, ending: &Event) -> Result<SOCKET, i32> {
    let family = if address.is_ipv4() { AF_INET } else { AF_INET6 };
    // SAFETY: plain arguments; the result is checked.
    let s = unsafe { socket(i32::from(family), SOCK_STREAM, IPPROTO_TCP) };
    if s == INVALID_SOCKET {
        return Err(last_wsa_error());
    }
    let fail = |s: SOCKET, error: i32| {
        // SAFETY: the socket made above, closed once on this path.
        unsafe { closesocket(s) };
        Err(error)
    };
    // SAFETY: a live socket and event; FD_CONNECT makes the connect nonblocking.
    if unsafe { WSAEventSelect(s, connected.raw() as isize, FD_CONNECT as i32) } != 0 {
        return fail(s, last_wsa_error());
    }
    let (addr, len) = sockaddr(address);
    // SAFETY: `addr` holds a SOCKADDR_IN or SOCKADDR_IN6 of `len` bytes.
    if unsafe { connect(s, addr.as_ptr().cast::<SOCKADDR>(), len) } != 0 {
        let error = last_wsa_error();
        if error != WSAEWOULDBLOCK {
            return fail(s, error);
        }
        if wait_any(&[connected.raw(), ending.raw()], None) != Some(0) {
            return fail(s, WSAEINTR); // the session ends
        }
        let mut what = WSANETWORKEVENTS::default();
        // SAFETY: a live socket and event; `what` is writable.
        if unsafe { WSAEnumNetworkEvents(s, connected.raw() as isize, &mut what) } != 0 {
            return fail(s, last_wsa_error());
        }
        let error = what.iErrorCode[FD_CONNECT_BIT as usize];
        if error != 0 {
            return fail(s, error);
        }
    }
    let mut blocking: u32 = 0;
    // SAFETY: a live socket; deselecting the event and FIONBIO 0 make it blocking again.
    if unsafe { WSAEventSelect(s, 0, 0) } != 0 || unsafe { ioctlsocket(s, FIONBIO, &mut blocking) } != 0 {
        return fail(s, last_wsa_error());
    }
    let on: i32 = 1;
    // SAFETY: a live socket; the option value is a BOOL that outlives the call.
    unsafe {
        setsockopt(
            s,
            IPPROTO_TCP,
            TCP_NODELAY,
            std::ptr::from_ref(&on).cast(),
            size_of::<i32>() as i32,
        )
    };
    Ok(s)
}

/// The proxy at `target` (`ConnectTcp`), every address of its name in turn. A proxy that does not
/// answer can keep a connect waiting for some 20 seconds: the attempt waits for "connected" or for
/// `ending`, whichever comes first (then `WSAEINTR`), so a session never waits for it. The stream
/// is blocking, with `TCP_NODELAY`.
pub fn connect_tcp(target: &Target, ending: &StopToken) -> io::Result<TcpStream> {
    // Resolving also starts Winsock for this process (std::net).
    let addresses: Vec<SocketAddr> = (target.host.as_str(), target.port).to_socket_addrs()?.collect();
    let connected = Event::new(false, false)?;
    let ending_event = std::sync::Arc::new(Event::new(true, false)?);
    let _on_end: StopCallback = {
        let e = std::sync::Arc::clone(&ending_event);
        ending.on_stop(move || e.set())
    };
    let mut error = WSAEADDRNOTAVAIL;
    for address in &addresses {
        match connect_one(address, &connected, &ending_event) {
            // SAFETY: a connected socket owned here, handed over to the stream.
            Ok(s) => return Ok(unsafe { TcpStream::from_raw_socket(s as u64) }),
            Err(e) => {
                error = e;
                if e == WSAEINTR {
                    break;
                }
            }
        }
    }
    Err(io::Error::from_raw_os_error(error))
}

/// The watch of `Watch`: the Internet Settings key (`RegNotifyChangeKeyValue`, the whole tree) and
/// the network's addresses (`NotifyAddrChange`).
struct WindowsWatch {
    stop_event: std::sync::Arc<Event>,
    _on_stop: StopCallback,
    settings_event: Event,
    network_event: Event,
    settings: Option<RegKey>,
    network: Box<OVERLAPPED>,
    settings_armed: bool,
    network_armed: bool,
}

impl WindowsWatch {
    fn new(stop: &StopToken) -> io::Result<Self> {
        let stop_event = std::sync::Arc::new(Event::new(true, false)?);
        let on_stop = {
            let e = std::sync::Arc::clone(&stop_event);
            stop.on_stop(move || e.set())
        };
        let network_event = Event::new(false, false)?;
        let mut network = Box::new(OVERLAPPED::default());
        network.hEvent = network_event.raw();
        Ok(Self {
            stop_event,
            _on_stop: on_stop,
            settings_event: Event::new(false, false)?,
            network_event,
            settings: RegKey::open(RegRoot::CurrentUser, INTERNET_SETTINGS, KEY_NOTIFY).ok(),
            network,
            settings_armed: false,
            network_armed: false,
        })
    }
}

impl ChangeWatch for WindowsWatch {
    fn arm(&mut self) {
        if let Some(key) = &self.settings
            && !self.settings_armed
        {
            // SAFETY: an open key and a live event; asynchronous, so the call returns at once.
            let r = unsafe {
                RegNotifyChangeKeyValue(
                    key.get(),
                    1,
                    REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                    self.settings_event.raw(),
                    1,
                )
            };
            self.settings_armed = r == ERROR_SUCCESS;
        }
        if !self.network_armed {
            let mut handle: HANDLE = std::ptr::null_mut();
            // SAFETY: the OVERLAPPED is boxed (it stays put) and outlives the request: it is
            // cancelled in drop before it goes.
            let r = unsafe { NotifyAddrChange(&mut handle, &*self.network) };
            self.network_armed = r == ERROR_IO_PENDING;
        }
    }

    fn wait(&mut self) -> bool {
        let mut events = vec![self.stop_event.raw(), self.settings_event.raw()];
        if self.network_armed {
            events.push(self.network_event.raw());
        }
        match wait_any(&events, None) {
            Some(1) => self.settings_armed = false, // fired: armed again before the next read
            Some(2) => self.network_armed = false,
            _ => return false,
        }
        true
    }
}

impl Drop for WindowsWatch {
    fn drop(&mut self) {
        if self.network_armed {
            // SAFETY: the request armed with this OVERLAPPED, still pending.
            unsafe { CancelIPChangeNotify(&*self.network) };
        }
    }
}

/// A watch that only waits for its stop (no Internet Settings key, no events).
struct StopOnly(StopToken);

impl ChangeWatch for StopOnly {
    fn arm(&mut self) {}
    fn wait(&mut self) -> bool {
        while !self.0.wait_timeout(std::time::Duration::from_secs(3600)) {}
        false
    }
}

/// The real environment of a proxy session: WinHTTP, the watch above, TCP to the proxy and vsock
/// "WSPD" of WSA's VM.
#[derive(Debug, Clone, Copy)]
pub struct WindowsEnv {
    vm: Guid,
}

impl WindowsEnv {
    /// For WSA's VM `vm`.
    #[must_use]
    pub fn new(vm: Guid) -> Self {
        Self { vm }
    }
}

impl ProxyEnv for WindowsEnv {
    type Data = wsa_hyperv::HvSocket;

    fn windows_proxy(&self) -> Option<Target> {
        windows_proxy()
    }

    fn watch(&self, stop: &StopToken) -> Box<dyn ChangeWatch + '_> {
        match WindowsWatch::new(stop) {
            Ok(w) => Box::new(w),
            Err(_) => Box::new(StopOnly(stop.clone())),
        }
    }

    fn connect_proxy(&self, target: &Target, ending: &StopToken) -> io::Result<TcpStream> {
        connect_tcp(target, ending)
    }

    fn connect_data(&self) -> Option<Self::Data> {
        wsa_hyperv::connect_once(&self.vm, wsa_proto::proxy::DATA_PORT).ok()
    }
}
