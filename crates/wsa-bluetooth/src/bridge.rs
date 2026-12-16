// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Bluetooth bridge: Android's HCI HAL in WSA <-> Hyper-V socket <-> emulated controller <->
//! the PC's adapter through WinRT. Ported from `legacy/src/bluetooth/Bridge.{h,cpp}` (`RunBridge`,
//! `ConnectedSignal`, `AndroidConnected`); one connection is `session`, the packets for Android
//! are `outbox`. Runs in the background host while Bluetooth for Android is on; `WSA-Rust.exe
//! bluetooth` runs it in the console for diagnostics ([`crate::cli`]).

use std::sync::Arc;

use wsa_core::hooks::{host_changed, log};
use wsa_hyperv::{HvSocket, StopToken};
use wsa_win::com::ComApartment;

use crate::session;
use crate::sys::{SignaledEvent, event_is_set};
use crate::winrt::{self, WinRt};

/// The version the bridge writes to the log (`kBridgeVersion`).
pub const BRIDGE_VERSION: &str = "0.1.1";

/// How [`run`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeResult {
    /// As asked.
    Stopped,
    /// Administrator rights are missing.
    NotElevated,
    /// Windows has no Bluetooth adapter.
    NoAdapter,
}

/// The name of the event that is set while Android's Bluetooth HAL is connected
/// (`kConnectedEvent`; WSA-Next has its own).
#[must_use]
pub fn connected_event() -> String {
    format!("Local\\{}.Bluetooth.Connected", wsa_core::config::PRODUCT)
}

/// Whether Android's Bluetooth HAL is connected to a bridge of this session right now.
#[must_use]
pub fn android_connected() -> bool {
    event_is_set(&connected_event())
}

/// Signaled while Android's HAL is connected (shown by the window, which hears of the change).
struct ConnectedSignal(Option<SignaledEvent>);

impl ConnectedSignal {
    fn new() -> Self {
        let signal = Self(SignaledEvent::set(&connected_event()));
        host_changed();
        signal
    }
}

impl Drop for ConnectedSignal {
    fn drop(&mut self) {
        self.0 = None; // reset before the window is told
        host_changed();
    }
}

/// Serves the WSA HAL until `stop`: connects to it whenever WSA runs and emulates the controller
/// on the PC's adapter. Administrator rights are required (Host Compute Service).
#[must_use]
pub fn run(stop: &StopToken) -> BridgeResult {
    log(&format!("Bluetooth bridge {BRIDGE_VERSION}"));
    if !wsa_win::system::is_elevated() {
        log("administrator rights are required (Host Compute Service, Hyper-V socket registration)");
        return BridgeResult::NotElevated;
    }
    let _com = ComApartment::mta();
    let Some(address) = winrt::adapter_address(stop) else {
        if stop.is_stopped() {
            return BridgeResult::Stopped;
        }
        log("no Bluetooth adapter is available in Windows");
        return BridgeResult::NoAdapter;
    };
    log(&format!("adapter {address:012X}"));
    wsa_hyperv::serve(
        wsa_proto::bluetooth::PORT,
        "Android Bluetooth stack",
        |socket: &HvSocket, _stop| {
            let _connected = ConnectedSignal::new();
            // A Hyper-V socket's shutdown only tells Android; this also cancels its I/O, which ends
            // a send that waits.
            let shutdown = socket.shutdown_handle();
            session::run(socket, Box::new(move || shutdown.shutdown()), address, Arc::new(WinRt));
        },
        stop,
    );
    log("bridge stopped");
    BridgeResult::Stopped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_is_this_products_own() {
        assert_eq!(connected_event(), "Local\\WSA-Rust.Bluetooth.Connected");
        assert_eq!(wsa_proto::bluetooth::PORT, 0x5753_4254);
    }

    #[test]
    #[ignore = "serves Android in a running WSA with the PC's Bluetooth adapter (administrator)"]
    fn serves_a_running_wsa_for_a_while() {
        crate::log::install_hooks();
        let stop = wsa_hyperv::StopSource::new();
        let token = stop.token();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(30));
            stop.request_stop();
        });
        assert_eq!(run(&token), BridgeResult::Stopped);
        timer.join().unwrap();
    }
}
