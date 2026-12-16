// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! wsa-proxy: the proxy Windows uses, for Android (D#112; port of `../proxy.cpp`).
//!
//! While Windows uses a proxy, the app on Windows keeps a control connection here over vsock
//! (`wsa_proto::proxy`). wsa-proxy listens on 127.0.0.1:`LOCAL_PORT` and publishes that port in
//! sys.wsa.proxy, which WSA-Rust's service in system_server (org.wsanext.server.WindowsProxy) makes
//! Android's global proxy. Each connection an app makes to the port goes to the host: wsa-proxy asks
//! for it on the control connection (`Open`), the host connects to the proxy Windows uses and back
//! to wsa-proxy's data port with the same id, and the two connections are joined. The proxy is
//! reached the way Windows reaches it, whatever WSA's network mode, also when it listens on Windows'
//! own 127.0.0.1 only (Clash, v2rayN...).
//!
//! Listeners, the control connection and new data connections share one poll ([`relay`]); every
//! joined pair has a thread of its own ([`join`]). Nothing polls on a timer.
#![forbid(unsafe_code)]
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod join;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod relay;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    use std::io;
    use wsa_guest::socket::{self, Socket};
    use wsa_guest::{errno, logger, property, vsock};
    use wsa_proto::proxy::{CONTROL_PORT, DATA_PORT, LOCAL_PORT};

    const PROPERTY: &str = "sys.wsa.proxy";

    fn publish(enabled: bool) {
        let value = if enabled {
            LOCAL_PORT.to_string()
        } else {
            "0".to_owned()
        };
        if property::set(PROPERTY, &value).is_err() {
            log::error!("Cannot set {PROPERTY}");
        }
    }
    fn listen_vsock(port: u32) -> Option<Socket> {
        let report = |e: &io::Error| log::error!("Cannot listen on vsock port 0x{port:x}: {}", errno::text(e));
        vsock::listen(port, 64).inspect_err(report).ok()
    }
    fn listen_local() -> Option<Socket> {
        let report = |e: &io::Error| log::error!("Cannot listen on 127.0.0.1:{LOCAL_PORT}: {}", errno::text(e));
        socket::listen_loopback(LOCAL_PORT, 128).inspect_err(report).ok()
    }

    logger::init("wsa-proxy");
    publish(false); // until a host says otherwise (a restarted wsa-proxy has none yet)
    let (control, data, local) = (listen_vsock(CONTROL_PORT), listen_vsock(DATA_PORT), listen_local());
    let (Some(control), Some(data), Some(local)) = (control, data, local) else {
        return std::process::ExitCode::FAILURE;
    };
    log::info!("ready");
    let mut relay = relay::Relay::new(control, data, local, vsock::accept_host, Box::new(publish));
    loop {
        relay.step();
    }
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("wsa-proxy runs in Android only");
    std::process::exit(1);
}
