// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Root for apps, confirmed on Windows with Windows Hello: the Rust port of `elevated.cpp`,
//! `exec.cpp` and `zero.cpp` (`device/wsa/wsa_x86_64/elevate`).
//!
//! ```text
//!   0 (in the app's process)  --unix socket /dev/socket/wsa_elevate-->  wsa-elevated (daemon)
//!   wsa-elevated  --vsock "WSEV"-->  the host on Windows (Windows Hello with the app and the command)
//!   granted: wsa-elevated starts wsa-elevate-exec, whose executable enters the elevated domain;
//!   it takes the client's terminal or stdio from the client process itself (pidfd_getfd) and
//!   runs the command.
//! ```
//!
//! What runs where, as in the C++:
//!
//! | Program | Runs as | Module |
//! |---|---|---|
//! | `0` (`wsa-zero`) | the app | [`command`]; the pty in `tty` |
//! | `wsa-elevated` | root in a narrow SELinux domain; decides nothing, starts the launcher | [`request`], [`bridge`], `daemon` |
//! | `wsa-elevate-exec` | root in the elevated domain (`su`), started by the daemon only | [`text`], `exec` |
//!
//! Everything that reads bytes of another process ([`request`], [`bridge`], [`command`], [`text`])
//! is portable and total: it returns an error instead of panicking, and every error is a refusal.
//! AOSP builds device code with `panic=abort`, so a panic would end the daemon and close every
//! client's connection, which the client reports as a refusal: it can never grant.
//!
//! The wire formats are the ones of `wsa_proto` (`elevation`, `registration`, `identity`, `apk`,
//! `lock`). The unsafe code is in `sys` and `tty`.
#![deny(unsafe_code)]

pub mod bridge;
pub mod command;
pub mod request;
pub mod text;

#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod daemon;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod exec;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod sys;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod tty;

/// Android's system properties; plain Linux, where the tests of the rest run, has none.
#[cfg(target_os = "android")]
use wsa_guest::property;

#[cfg(target_os = "linux")]
mod property {
    use std::time::Duration;

    pub(crate) fn get(_: &str) -> Option<String> {
        None
    }

    pub(crate) fn set(_: &str, _: &str) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn wait_for(_: &str, _: &str, _: Option<Duration>) -> bool {
        false
    }
}
