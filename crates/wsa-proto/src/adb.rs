// WSA-Next © 2026 Marek Wesołowski - wesmar
//! adb relay (no protocol of WSA-Rust's own: the adb protocol passes through unchanged).
//!
//! From `legacy/src/host/AdbRelay.h`: adb for WSA's developer mode, switched on and off while
//! Android runs (#7): the background host listens on 127.0.0.1:58526 - this PC only - and relays
//! each connection to adbd in Android, which WSA's vendor init makes listen on vsock port 5555.
//!
//! WSA's own WsaClient listens on every address of the same port when WSA's developer mode was on
//! as it started. Windows hands connections to 127.0.0.1 to the more specific binding, so both may
//! listen at once and lead to the same adbd: WSA Settings' switch and WSA-Rust's switch work side
//! by side on one setting (DeveloperModeEnabled), each applying it at once.
//!
//! Developer mode itself is switched over the app transfer bridge ([`crate::apk`],
//! [`crate::apk::DEVELOPER_MAGIC`]).

/// WSA's own adb port on Windows, 127.0.0.1 only (`AdbRelay.h:16`, `kPort`).
pub const HOST_TCP_PORT: u16 = 58526;

/// adbd's vsock port in Android (`AdbRelay.h:17`, `kAdbdPort`); not a tag, WSA's vendor init picks it.
pub const ADBD_VSOCK_PORT: u32 = 5555;

/// The PC's adb server, asked to forget `127.0.0.1:58526` before WSA stops
/// (`AdbRelay.cpp:137`, `kAdbServerPort`).
pub const ADB_SERVER_PORT: u16 = 5037;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(HOST_TCP_PORT, 58526); // legacy/src/host/AdbRelay.h:16
        assert_eq!(ADBD_VSOCK_PORT, 5555); // legacy/src/host/AdbRelay.h:17
        assert_eq!(ADB_SERVER_PORT, 5037); // legacy/src/host/AdbRelay.cpp:137
    }
}
