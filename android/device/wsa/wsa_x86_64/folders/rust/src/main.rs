// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! wsa-folders: Windows drives and folders in Android at /sdcard/PC/<name>, a port of
//! `../folders.cpp` (github.com/wesmar/wsa-next/discussions/90).
//!
//! WSA-Rust on Windows serves the folders with Windows' own Plan9 file server, started for WSA's VM
//! as the Windows user without administrator rights, and tells this daemon over vsock port "WSFD"
//! which shares to mount (`wsa_proto::folders`). Each share is a 9p mount over a vsock connection of
//! its own (trans=fd): the kernel's 9p client does the file I/O, nothing passes through this
//! process. The mounts go below /data/media/0 with the SELinux context of MediaProvider's files
//! (copied from Documents); PC holds a .nomedia. The host keeps its connection open while it shares
//! anything; its end unmounts everything. All waits block on descriptors or on a property.
//!
//! Only the daemon's system calls are Android-specific ([`sys`], [`daemon`]); [`plan`] is pure and
//! tested on any OS with `cargo test`.
#![deny(unsafe_code)]
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

mod plan;

#[cfg(target_os = "android")]
mod daemon;
#[cfg(target_os = "android")]
mod sys;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    wsa_guest::logger::init("wsa-folders");
    daemon::run()
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("wsa-folders runs in Android only");
    std::process::exit(1);
}
