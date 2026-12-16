// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `wsa-elevated`, the daemon that asks Windows before anything runs as root (`wsa_elevate::daemon`).
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    use wsa_elevate::daemon::{Config, Daemon};
    use wsa_guest::errno;
    use wsa_proto::elevation::local::SOCKET_NAME;

    wsa_guest::logger::init("wsa-elevated");
    // SIGPIPE is ignored already: std does what the C++ does with signal(SIGPIPE, SIG_IGN).
    let listener =
        wsa_guest::control::control_socket(SOCKET_NAME).and_then(|listener| listener.listen(8).map(|()| listener));
    let listener = match listener {
        Ok(listener) => listener,
        Err(e) => {
            log::error!("No control socket {SOCKET_NAME}: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    let daemon = match Daemon::new(Config::default()) {
        Ok(daemon) => daemon,
        Err(e) => {
            log::error!("No event descriptor: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    daemon.start();
    log::info!("ready");
    daemon.serve_clients(&listener)
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn main() {}
