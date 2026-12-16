// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The proxy Windows uses, for Android (D#112; setting "AndroidProxy", off by default). Port of
//! `legacy/src/proxy/ProxyBridge.{h,cpp}` (namespace `WN::Proxy`); the wire format is
//! [`wsa_proto::proxy`].
//!
//! Android's own connections went around a proxy set in Windows, so apps could not reach what only
//! the proxy reaches (behind a firewall that blocks Google, or a company's proxy). While the setting
//! is on and WSA runs, this bridge tells wsa-proxy in Android whether Windows uses a proxy, again
//! whenever Windows' proxy settings or the network change; Android then has 127.0.0.1:41080 as its
//! global proxy, and every connection an app makes there arrives here over vsock ("WSPD") and is
//! taken to the proxy Windows uses. The proxy is reached as Windows reaches it, whatever WSA's
//! network mode, also when it listens only on Windows' own 127.0.0.1 (Clash, v2rayN...). HTTP
//! proxies only, as Android's global proxy is one.
//!
//! | C++ | Rust |
//! |---|---|
//! | `Target`, `Describe` | [`Target`], [`describe`] |
//! | `ParseServer`, `PickFromList` | [`parse_server`], [`pick_from_list`] (pure) |
//! | `WindowsProxy`, `FromScript` | [`windows_proxy`] (WinHTTP) |
//! | `Session` (`Run`, `Watch`, `ReadFrames`, `Open`, `Join`, `Copy`) | [`session`] over a [`ProxyEnv`] |
//! | `ConnectTcp` | [`connect_tcp`] (ends when the session ends) |
//! | `RunBridge` | [`run`] |
use std::collections::HashMap;
use std::io;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};

use wsa_hyperv::{StopSource, StopToken};
use wsa_proto::proxy::{DataHello, Header, MAX_PAYLOAD, Type, decode_open, encode_config};

use crate::hooks::log;
use crate::io::{Duplex, read_exact, write_all};

mod win;

pub use win::{WindowsEnv, connect_tcp, windows_proxy};

/// Copy buffer of one direction of an app connection (`kBufferSize`).
const BUFFER_SIZE: usize = 64 * 1024;

/// An HTTP proxy: host name or address and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Name, IPv4 address, or IPv6 address without brackets.
    pub host: String,
    /// TCP port.
    pub port: u16,
}

/// `"host:port"`, `"[v6]:port"` or `"http://host:port/"` (WinINet's lists); the port is 80 when
/// missing. Other schemes (`socks://`) and bad ports give `None` (`ParseServer`).
#[must_use]
pub fn parse_server(text: &str) -> Option<Target> {
    let mut text = text;
    if let Some(scheme) = text.find("://") {
        if &text[..scheme] != "http" {
            return None; // socks:// and the like
        }
        text = &text[scheme + 3..];
    }
    if let Some(slash) = text.find('/') {
        text = &text[..slash];
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let close = rest.find(']')?;
        let after = &rest[close + 1..];
        (&rest[..close], after.strip_prefix(':').unwrap_or(""))
    } else if let Some(colon) = text.rfind(':') {
        (&text[..colon], &text[colon + 1..])
    } else {
        (text, "")
    };
    let mut value: u32 = if port.is_empty() { 80 } else { 0 };
    for c in port.bytes() {
        if !c.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(c - b'0');
        if value > 65535 {
            return None;
        }
    }
    if host.is_empty() || value == 0 {
        return None;
    }
    Some(Target {
        host: host.to_owned(),
        port: value as u16,
    })
}

/// WinINet's proxy list: `"server"` for every scheme, or `"http=a;https=b;socks=c"` (entries split
/// at `;`, space or tab). Android's global proxy takes one HTTP proxy for everything, so the one
/// for every scheme comes first, then the one for https, then the one for http (`PickFromList`).
#[must_use]
pub fn pick_from_list(list: &str) -> Option<Target> {
    let (mut all, mut https, mut http) = (None, None, None);
    for entry in list.split([';', ' ', '\t']) {
        if entry.is_empty() {
            continue;
        }
        match entry.split_once('=') {
            None => {
                if all.is_none() {
                    all = parse_server(entry);
                }
            }
            Some(("https", server)) if https.is_none() => https = parse_server(server),
            Some(("http", server)) if http.is_none() => http = parse_server(server),
            Some(_) => {}
        }
    }
    all.or(https).or(http)
}

/// `"host:port"` (`"[v6]:port"` for an IPv6 address), or empty (`Describe`).
#[must_use]
pub fn describe(target: Option<&Target>) -> String {
    match target {
        None => String::new(),
        Some(t) if t.host.contains(':') => format!("[{}]:{}", t.host, t.port),
        Some(t) => format!("{}:{}", t.host, t.port),
    }
}

/// Wakes the session's watch when Windows' proxy settings or the network may have changed.
pub trait ChangeWatch {
    /// Arms the notifications again (those that fired), before the settings are read, so that a
    /// change while reading is not missed.
    fn arm(&mut self);
    /// Waits for a change; false when the watch's stop was requested.
    fn wait(&mut self) -> bool;
}

/// What a proxy session needs from Windows and from Android.
pub trait ProxyEnv: Sync {
    /// A data connection to wsa-proxy (vsock "WSPD").
    type Data: Duplex + 'static;
    /// The HTTP proxy Windows uses now ([`windows_proxy`]).
    fn windows_proxy(&self) -> Option<Target>;
    /// A watch over the proxy settings and the network that ends when `stop` is requested.
    fn watch(&self, stop: &StopToken) -> Box<dyn ChangeWatch + '_>;
    /// A connection to the proxy, given up when `ending` is requested ([`connect_tcp`]).
    fn connect_proxy(&self, target: &Target, ending: &StopToken) -> io::Result<TcpStream>;
    /// One attempt to connect to wsa-proxy's data port (`Guest::ConnectOnce`).
    fn connect_data(&self) -> Option<Self::Data>;
}

type Abort = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    target: Option<Target>,
    open: HashMap<u64, Abort>,
    next: u64,
    ending: bool,
}

struct Shared<'a, C, E> {
    control: &'a C,
    env: &'a E,
    state: Mutex<State>,
    ending: StopSource,
}

impl<C, E> Shared<'_, C, E> {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One control session with wsa-proxy (`Session::Run`): tells it whether Windows uses a proxy (at
/// once and whenever that changes) and takes every connection it hands over to that proxy. Ends
/// when the control stream ends; connections still being made are then given up and those still
/// joined are ended, and it returns once every connection's thread has.
pub fn session<C: Duplex, E: ProxyEnv>(control: &C, env: &E) {
    let shared = Shared {
        control,
        env,
        state: Mutex::new(State::default()),
        ending: StopSource::new(),
    };
    let watch_stop = StopSource::new();
    std::thread::scope(|s| {
        let watch = s.spawn(|| watch(&shared, &watch_stop.token()));
        read_frames(&shared, |id| {
            let shared = &shared;
            s.spawn(move || open(shared, id));
        });
        // Android or the bridge went.
        shared.ending.request_stop();
        watch_stop.request_stop();
        let _ = watch.join();
        let open: Vec<Abort> = {
            let mut state = shared.lock();
            state.ending = true;
            state.open.drain().map(|(_, abort)| abort).collect()
        };
        for abort in open {
            abort();
        }
    });
}

/// `Watch`: follows Windows' proxy settings and the network (a proxy script can pick another proxy
/// on another network) and sends a Config whenever "a proxy or none" changes.
fn watch<C: Duplex, E: ProxyEnv>(shared: &Shared<'_, C, E>, stop: &StopToken) {
    let mut watch = shared.env.watch(stop);
    let (mut sent, mut enabled) = (false, false);
    while !stop.is_stopped() {
        watch.arm();
        let target = shared.env.windows_proxy();
        {
            let mut state = shared.lock();
            if target != state.target {
                match &target {
                    Some(t) => log!("proxy: Windows uses {}:{}", t.host, t.port),
                    None => log!("proxy: Windows uses no HTTP proxy"),
                }
            }
            state.target.clone_from(&target);
        }
        if !sent || enabled != target.is_some() {
            enabled = target.is_some();
            if !write_all(shared.control, &encode_config(enabled)) {
                break; // read_frames sees the end too
            }
            sent = true;
        }
        if !watch.wait() {
            break;
        }
    }
}

/// `ReadFrames`: wsa-proxy's Open frames, until the stream ends or speaks another protocol.
fn read_frames<C: Duplex, E: ProxyEnv>(shared: &Shared<'_, C, E>, mut open: impl FnMut(u32)) {
    loop {
        let mut header = [0u8; Header::SIZE];
        if !read_exact(shared.control, &mut header) {
            return;
        }
        let header = match Header::decode(&header) {
            Ok(h) => h,
            Err(_) => {
                let version = u16::from_le_bytes([header[6], header[7]]);
                log!("proxy: wsa-proxy speaks another protocol (version {version})");
                return;
            }
        };
        let mut payload = [0u8; MAX_PAYLOAD as usize];
        let payload = &mut payload[..header.length as usize];
        if !payload.is_empty() && !read_exact(shared.control, payload) {
            return;
        }
        if header.kind == Type::Open.raw()
            && let Ok(id) = decode_open(payload)
        {
            open(id);
        }
    }
}

/// `Open`: one app connection, the proxy Windows uses on one side, wsa-proxy's data port on the
/// other. Without a proxy the hello alone tells wsa-proxy to close the app's connection.
fn open<C: Duplex, E: ProxyEnv>(shared: &Shared<'_, C, E>, id: u32) {
    let target = shared.lock().target.clone();
    let ending = shared.ending.token();
    let proxy = target.as_ref().map(|t| shared.env.connect_proxy(t, &ending));
    let is_ending = ending.is_stopped();
    if let (Some(Err(e)), Some(t)) = (&proxy, &target)
        && !is_ending
    {
        log!(
            "proxy: cannot reach {}:{} ({})",
            t.host,
            t.port,
            e.raw_os_error().unwrap_or(0)
        );
    }
    let data = if is_ending { None } else { shared.env.connect_data() };
    let Some(data) = data else { return };
    let hello = DataHello::new(id).encode();
    match proxy {
        Some(Ok(proxy)) if write_all(&data, &hello) => join(shared, proxy, data),
        _ => {
            let _ = write_all(&data, &hello);
        }
    }
}

/// `Join`: copies both ways until both ends are done.
fn join<C: Duplex, E: ProxyEnv>(shared: &Shared<'_, C, E>, proxy: TcpStream, data: E::Data) {
    let proxy = Arc::new(proxy);
    let data = Arc::new(data);
    let key = {
        let mut state = shared.lock();
        if state.ending {
            return; // the session ended while this one was being made
        }
        let key = state.next;
        state.next += 1;
        let (p, d) = (Arc::clone(&proxy), Arc::clone(&data));
        state.open.insert(
            key,
            Box::new(move || {
                p.abort();
                d.abort();
            }),
        );
        key
    };
    std::thread::scope(|s| {
        s.spawn(|| copy(&*proxy, &*data));
        copy(&*data, &*proxy);
    });
    shared.lock().open.remove(&key);
}

/// `Copy`: one direction; its end is passed on as a half close, and a failure ends the other
/// direction at once.
fn copy<A: Duplex + ?Sized, B: Duplex + ?Sized>(from: &A, to: &B) {
    let mut buffer = vec![0u8; BUFFER_SIZE];
    loop {
        match from.recv(&mut buffer) {
            Ok(0) => {
                to.shutdown_send();
                return;
            }
            Ok(n) if write_all(to, &buffer[..n]) => {}
            _ => {
                from.abort();
                to.abort();
                return;
            }
        }
    }
}

/// Serves wsa-proxy until `stop`: connects whenever WSA runs (`RunBridge`). Administrator.
pub fn run(stop: &StopToken) {
    wsa_hyperv::serve(
        wsa_proto::proxy::CONTROL_PORT,
        "Android proxy service",
        |socket, _| {
            let Some(vm) = wsa_hyperv::find_wsa_vm() else { return };
            session(socket, &WindowsEnv::new(vm.id));
        },
        stop,
    );
}

#[cfg(test)]
mod tests;
