// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Android's storage as a drive in Windows (github.com/wesmar/wsa-next/discussions/90), the Rust
//! port of `smbd.cpp`.
//!
//! The kernel's SMB server (ksmbd, `CONFIG_SMB_SERVER`) does the protocol, the signing and the file
//! I/O. It asks user space for its settings, accounts and shares over generic netlink. Samba's
//! ksmbd-tools answer that on Linux but need glib; this daemon answers the few questions one share
//! needs ([`ksmbd`]):
//! - the server: SMB 3.0 to 3.1.1, listening on lo only, started the first time the host on Windows
//!   turns the drive on (an installation that never does has no SMB server running);
//! - one account, with the NT hash the host sends (it derives the password from the seed DPAPI keeps
//!   there), only while its control connection is open;
//! - one share, /data/media/0.
//!
//! The daemon opens no file for Windows: the names, links and limits below the share are the
//! server's business (kernel patch 0004). Windows reaches the server over vsock
//! (`wsa_proto::smb`): the host listens on a loopback port of its own and relays each connection
//! here, and it goes on to `[::1]:445`. Nothing on any network sees the server, whatever WSA's
//! network mode. All waits block on descriptors, without timeouts.
//!
//! ksmbd writes past MediaProvider's FUSE, so the daemon also watches the share and tells
//! MediaStore of the files Windows wrote ([`watch`]).
#![deny(unsafe_code)]
// Android and plain Linux have the daemon; elsewhere only the portable modules are tested.
#![cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]

mod ksmbd;
mod netlink;
mod watch;

#[cfg(any(target_os = "android", target_os = "linux"))]
mod media;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod server;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod sys;

#[cfg(any(target_os = "android", target_os = "linux"))]
fn main() -> std::process::ExitCode {
    server::run()
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn main() {}
