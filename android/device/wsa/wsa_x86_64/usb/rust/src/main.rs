// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! wsa-usb: USB devices of the PC in Android (port of `../usb.cpp`; see `../README.md`).
//!
//! One connection at a time from the Windows host on vsock port "WSUB": the host's preface names
//! the device's speed, the kernel's VHCI gets the stream, and this daemon closes its own copy.
#![forbid(unsafe_code)]
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod session;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    use wsa_guest::{errno, logger, vsock};
    use wsa_proto::usb::PORT;

    logger::init("wsa-usb");
    let listener = match vsock::listen(PORT, 1) {
        Ok(listener) => listener,
        Err(e) => {
            log::error!("Cannot listen on WSUB: {}", errno::text(&e));
            return std::process::ExitCode::FAILURE;
        }
    };
    loop {
        let (stream, peer) = match vsock::accept(&listener) {
            Ok(connection) => connection,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => continue,
            Err(e) => {
                log::error!("Cannot accept on WSUB: {}", errno::text(&e));
                return std::process::ExitCode::FAILURE;
            }
        };
        if peer == Some(vsock::HOST_CID) && !session::import(&stream, session::STATUS, session::ATTACH) {
            log::warn!("USB import refused or interrupted");
        }
        // No shutdown(): the kernel owns the connected socket until the host disconnects.
        drop(stream);
    }
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("wsa-usb runs in Android only");
    std::process::exit(1);
}
