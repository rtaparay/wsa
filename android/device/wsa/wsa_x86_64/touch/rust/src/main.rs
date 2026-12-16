// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! wsa-touch: the keymapper's touchscreen (port of `../touch.cpp`).
//!
//! The keymapper in the app on Windows turns keys and the mouse into fingers on the game's window
//! and sends them over vsock (port "WSKM", `wsa_proto::touch`); this daemon plays them through a
//! uinput multi-touch device (protocol B, ten slots). Android sees an ordinary touchscreen with its
//! own input device: InputReader tracks the fingers, computes velocity and resamples like for real
//! hardware, and games that ignore events without a device (injected ones carry none) take these.
//!
//! The device lives as long as the daemon, so Android's configuration does not change while a game
//! runs. Only the Windows host may connect (peer CID 2); when it goes away every finger is lifted.
//! All waits are on file descriptors, without timeouts.
//!
//! WSA gives every Windows monitor an Android display of its own. The host names the app in front
//! (`Target`) and the daemon publishes it in sys.wsa.touch.package; WSA-Rust's service in
//! system_server ties the touchscreen's input port to the display of that app's task.
#![forbid(unsafe_code)]
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

mod fingers;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod screen;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod server;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    use wsa_guest::{errno, logger, property, vsock};
    use wsa_proto::touch::PORT;

    logger::init("wsa-touch");
    let Some(device) = screen::create() else {
        return std::process::ExitCode::FAILURE;
    };
    let listener = match vsock::listen(PORT, 1) {
        Ok(listener) => listener,
        Err(e) => {
            log::error!("Cannot listen on vsock port 0x{PORT:x}: {}", errno::text(&e));
            return std::process::ExitCode::FAILURE;
        }
    };
    log::info!("ready");
    let mut server = server::Server::new(
        listener,
        vsock::accept_host,
        Box::new(move |events| device.write_events(events)),
        Box::new(property::set),
    );
    loop {
        server.step();
    }
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("wsa-touch runs in Android only");
    std::process::exit(1);
}
