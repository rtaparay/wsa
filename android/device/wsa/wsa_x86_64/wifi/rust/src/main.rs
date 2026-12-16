// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! wsa-wifi: the Windows host's Wi-Fi for Android (port of `../wifi.cpp`).
//!
//! WSA's VM has no Wi-Fi adapter, so Android's Wi-Fi stays disabled. The app on Windows reads
//! Windows' Wi-Fi (WlanApi) and sends it here over vsock (`wsa_proto::wifi`):
//! - the connection, published in sys.wsa.wifi.* for the Wi-Fi service (packages/modules/Wifi patch
//!   0001, WsaWifiBridge); sys.wsa.wifi.bridge is 1 while the host is connected;
//! - the access points of Windows' scans, kept here for the Wi-Fi service, which asks over
//!   /dev/socket/wsa_wifi, one request per connection: `Scan` gets the last list (`Scan` and the
//!   records), `ScanRequest` has the host scan and is answered when the scan ends (`Scan` or
//!   `ScanFailed`, no payload). Requests that arrive while a scan runs wait for the same one.
//!
//! Everything waits in one poll ([`bridge`]): nothing polls on a timer.
#![forbid(unsafe_code)]
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod bridge;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    use wsa_guest::{control, errno, logger, property, vsock};
    use wsa_proto::wifi::PORT;

    const SOCKET_NAME: &str = "wsa_wifi";

    logger::init("wsa-wifi");
    let local = match control::control_socket(SOCKET_NAME).and_then(|s| s.listen(8).map(|()| s)) {
        Ok(local) => local,
        Err(_) => {
            log::error!("No socket {SOCKET_NAME} from init");
            return std::process::ExitCode::FAILURE;
        }
    };
    let listener = match vsock::listen(PORT, 1) {
        Ok(listener) => listener,
        Err(e) => {
            log::error!("Cannot listen on vsock port 0x{PORT:x}: {}", errno::text(&e));
            return std::process::ExitCode::FAILURE;
        }
    };
    log::info!("ready");
    let set_property = |name: &str, value: &str| {
        if property::set(name, value).is_err() {
            log::error!("Cannot set {name}");
        }
    };
    let mut bridge = bridge::Bridge::new(listener, local, vsock::accept_host, Box::new(set_property));
    loop {
        bridge.step();
    }
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("wsa-wifi runs in Android only");
    std::process::exit(1);
}
