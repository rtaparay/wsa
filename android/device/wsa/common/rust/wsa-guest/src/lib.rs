// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! System calls and stream helpers shared by WSA-Rust's Rust daemons in Android
//! (`device/wsa/common/rust/README.md`).
//!
//! The daemons port the C++ ones in `device/wsa/wsa_x86_64/<feature>/` and keep their behaviour.
//! Everything that needs `unsafe` (vsock addresses, `poll`, init's control sockets, system
//! properties, uinput ioctls, liblog) is here, in small wrappers with a `// SAFETY:` comment on every
//! block, so that most daemons can `#![forbid(unsafe_code)]`.
//!
//! - Portable, built and tested on any OS: [`stream`] (bytes of a stream until whole messages are
//!   in), [`input`] (Linux input events as uinput reads them) and [`errno`] (errors as `strerror`
//!   writes them).
//! - Linux and Android: `socket`, `vsock`, `control`, `poll`, `uinput` and `logger`. They build for
//!   plain Linux so that the daemons' state machines are tested there over real sockets.
//! - Android only: `property` (bionic's system properties).
//!
//! The public API is frozen: add modules or functions, do not change the ones that are here.
#![deny(unsafe_code)]

pub mod errno;
pub mod input;
pub mod stream;

#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod control;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod logger;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod poll;
#[cfg(target_os = "android")]
pub mod property;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod socket;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod uinput;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod vsock;
