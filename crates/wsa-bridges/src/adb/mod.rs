// WSA-Next © 2026 Marek Wesołowski - wesmar
//! adb for WSA's developer mode, switched on and off while Android runs (#7). Port of
//! `legacy/src/host/AdbRelay.{h,cpp}` (namespace `WN::Adb`); ports in [`wsa_proto::adb`].
//!
//! The background host listens on 127.0.0.1:58526 - this PC only - and relays each connection to
//! adbd in Android, which WSA's vendor init makes listen on vsock port 5555. WSA's own WsaClient
//! listens on every address of the same port when WSA's developer mode was on as it started.
//! Windows hands connections to 127.0.0.1 to the more specific binding, so both may listen at once
//! and lead to the same adbd: WSA Settings' switch and this app's switch work side by side on one
//! setting (DeveloperModeEnabled), each applying it at once.
//!
//! | C++ | Rust |
//! |---|---|
//! | `kPort`, `kAdbdPort` | [`wsa_proto::adb::HOST_TCP_PORT`], [`wsa_proto::adb::ADBD_VSOCK_PORT`] |
//! | `RunRelay` | [`run`] / [`run_on`] over an [`AdbEnv`] |
//! | `Session`, `Pump` | `session`, [`crate::io::relay`] |
//! | `ForgetInAdbServer` | [`forget_in_adb_server`] / [`forget_in_adb_server_at`]; [`disconnect_request`] (pure) |
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use wsa_hyperv::{StopSource, StopToken};

use crate::hooks::log;
use crate::io::{Duplex, relay, wake_accept};

mod win;

pub use win::forget_in_adb_server_at;

/// How long a connection waits for adbd when Android is started for it (a cold boot).
pub const BOOT_LIMIT_MS: u32 = 180_000;
/// How long a connection waits for adbd when Android already runs.
pub const RUNNING_LIMIT_MS: u32 = 10_000;
/// adb needs one connection per device: more at once are turned away.
pub const MAX_SESSIONS: usize = 32;
/// The serials the adb server knows WSA by.
pub const SERIALS: [&str; 2] = ["127.0.0.1:58526", "localhost:58526"];
/// Copy buffer of each direction (`Pump`).
const BUFFER_SIZE: usize = 64 * 1024;
const WSAECONNRESET: i32 = 10054;
const WSAEACCES: i32 = 10013;
const WSAEADDRINUSE: i32 = 10048;

/// What the relay needs from the rest of the app (`Install::DeveloperMode`, `Install::StartAndroid`,
/// `Guest::FindWsaVm`, `Guest::ConnectWhenReady`; the install side belongs to `wsa-core`).
pub trait AdbEnv: Sync {
    /// A connection to adbd.
    type Stream: Duplex + 'static;
    /// WSA's developer mode is on (turned off in WSA Settings: the relay ends).
    fn developer_mode(&self) -> bool;
    /// WSA's VM runs.
    fn vm_running(&self) -> bool;
    /// Starts Android as an app would (WSA's "partially running" VM continues its boot).
    fn start_android(&self);
    /// adbd's vsock port, waiting up to `limit_ms`; `start` runs once when Android must be started.
    fn connect_adbd(&self, stop: &StopToken, limit_ms: u32, start: &dyn Fn()) -> Option<Self::Stream>;
}

/// The real environment: Hyper-V sockets into WSA's VM, `wsa-core` for WSA's developer mode and
/// Android's start.
#[derive(Debug, Clone, Copy, Default)]
pub struct WsaAdb;

impl AdbEnv for WsaAdb {
    type Stream = wsa_hyperv::HvSocket;
    fn developer_mode(&self) -> bool {
        wsa_core::wsa_settings::developer_mode()
    }
    fn vm_running(&self) -> bool {
        wsa_hyperv::find_wsa_vm().is_some()
    }
    fn start_android(&self) {
        let _ = wsa_core::launch::start_android();
    }
    fn connect_adbd(&self, stop: &StopToken, limit_ms: u32, start: &dyn Fn()) -> Option<Self::Stream> {
        wsa_hyperv::connect_when_ready(wsa_proto::adb::ADBD_VSOCK_PORT, stop, limit_ms, start)
    }
}

/// One adb client (`Session`): adbd in Android, then both directions. A stop request shuts both
/// streams down, which ends the blocking calls.
fn session<E: AdbEnv>(client: TcpStream, env: &E, stop: &StopToken) {
    let running = env.vm_running();
    // adbd starts before Android's boot pauses in a "partially running" VM (see
    // `connect_when_ready`), so it answers there while the rest of Android waits for an app:
    // started here too.
    if running {
        env.start_android();
    }
    let limit = if running { RUNNING_LIMIT_MS } else { BOOT_LIMIT_MS };
    let Some(vm) = env.connect_adbd(stop, limit, &|| env.start_android()) else {
        return; // the client closes as it drops
    };
    let client = Arc::new(client);
    let vm = Arc::new(vm);
    let _end = {
        let (c, v) = (Arc::clone(&client), Arc::clone(&vm));
        stop.on_stop(move || {
            c.abort();
            v.abort();
        })
    };
    relay(&*client, &*vm, BUFFER_SIZE);
}

/// Serves 127.0.0.1:58526 until `stop` (`RunRelay`): each connection waits for Android (started
/// when it is not running) and then passes the bytes both ways. Ends too when WSA's developer mode
/// was turned off in WSA Settings (the port goes back to WsaClient). Administrator.
pub fn run<E: AdbEnv>(stop: &StopToken, env: &E) {
    let port = wsa_proto::adb::HOST_TCP_PORT;
    // Not exclusive: WsaClient's binding of the same port on every address keeps working.
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            match e.raw_os_error() {
                Some(WSAEACCES | WSAEADDRINUSE) => log!("adb: WSA's WsaClient holds port {port} and serves adb itself"),
                code => log!("adb: cannot listen on 127.0.0.1:{port} (error {})", code.unwrap_or(0)),
            }
            return;
        }
    };
    log!("adb: 127.0.0.1:{port} relays to Android");
    run_on(listener, stop, env);
    log!("adb: relay stopped");
}

/// The accept loop of [`run`] on any listener (tests use an ephemeral port). Leaving stops and
/// joins the sessions.
pub fn run_on<E: AdbEnv>(listener: TcpListener, stop: &StopToken, env: &E) {
    let listener = Arc::new(listener);
    let _close = {
        let l = Arc::clone(&listener);
        stop.on_stop(move || wake_accept(&l)) // ends accept
    };
    let sessions_stop = StopSource::new();
    std::thread::scope(|s| {
        let mut sessions: Vec<std::thread::ScopedJoinHandle<'_, ()>> = Vec::new();
        loop {
            let client = match listener.accept() {
                Ok((c, _)) => c,
                Err(e) => {
                    if stop.is_stopped() || e.raw_os_error() != Some(WSAECONNRESET) {
                        break;
                    }
                    continue;
                }
            };
            if stop.is_stopped() {
                break; // the wake-up connection
            }
            // Turned off in WSA Settings, which tells Android at once but not this host: nothing
            // to relay to, and the port goes back to WsaClient for WSA's own switch.
            if !env.developer_mode() {
                drop(client);
                log!("adb: developer mode was turned off in WSA Settings");
                break;
            }
            sessions.retain(|h| !h.is_finished()); // the finished ones are joined by the scope
            if sessions.len() >= MAX_SESSIONS {
                continue; // a flood is turned away (the client closes as it drops)
            }
            let token = sessions_stop.token();
            sessions.push(s.spawn(move || session(client, env, &token)));
        }
        sessions_stop.request_stop();
    });
}

/// The adb server's request to forget `serial`: 4 hex digits of length, then the request.
#[must_use]
pub fn disconnect_request(serial: &str) -> String {
    let body = format!("host:disconnect:{serial}");
    format!("{:04x}{body}", body.len())
}

/// Asks this PC's adb server (127.0.0.1:5037), when one runs, to forget 127.0.0.1:58526 and
/// localhost:58526 (`ForgetInAdbServer`). Called before WSA is stopped: the server reconnects to a
/// TCP device it knows, and each connection starts Android again, so WSA would come back seconds
/// after every stop. Without a server it returns at once; a server that does not answer is left
/// after 2 s.
pub fn forget_in_adb_server() {
    forget_in_adb_server_at(wsa_proto::adb::ADB_SERVER_PORT);
}

#[cfg(test)]
mod tests;
