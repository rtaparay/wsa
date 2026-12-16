// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Bluetooth H4, HCI, L2CAP, SDP and RFCOMM logic of the Bluetooth bridge (sans-IO), ported from
//! `legacy/src/bluetooth` (see its README for the architecture).
//!
//! WSA-Rust emulates a Bluetooth controller for Android: Android's HCI HAL sends HCI in H4
//! framing over vsock (port "WSBT"); the Windows side implements the controller on top of WinRT.
//! This crate is the platform-independent part of that controller:
//!
//! | Module | Ports | Role |
//! |---|---|---|
//! | [`h4`] | `H4.*` | H4 framing of the vsock stream |
//! | [`hci`] | `Hci.*`, `Opcodes.inc` | constants, opcode table, strict packet codec |
//! | [`bytes`] | `Bytes.h` | little-endian writer and bounds-checked reader |
//! | [`controller`] | `Controller.*` | the emulated controller: HCI commands and events |
//! | [`l2cap`] | `L2cap.*` | ACL reassembly and fragmentation |
//! | [`gatt`], [`le_link`] | `LeLink.*` | GATT snapshot, ATT server, LE signaling, SMP |
//! | [`classic`] | `ClassicLink.*` | BR/EDR L2CAP signaling, SDP records, RFCOMM routing, pairing |
//! | [`sdp`] | `Sdp.*` | SDP server |
//! | [`rfcomm`] | `Rfcomm.*` | RFCOMM multiplexer (device side) |
//! | [`crypto`] | `Crypto.*` | e, c1, s1 (AES-128 from RustCrypto) |
//! | [`scanner`], [`inquiry`] | `Scanner.*`, `Inquiry.*` | advertisement and inquiry data |
//! | [`log`] | `Log.*` | log helpers |
//!
//! WinRT stays outside, behind the traits of [`backend`] (controller), [`le_link::LeDevice`] and
//! [`classic::ClassicDevice`] (links), [`crypto::Rng`] and [`log::Logger`].
#![forbid(unsafe_code)]

pub mod backend;
pub mod bytes;
pub mod classic;
pub mod controller;
pub mod crypto;
pub mod gatt;
pub mod h4;
pub mod hci;
pub mod inquiry;
pub mod l2cap;
pub mod le_link;
pub mod log;
mod opcodes;
pub mod rfcomm;
pub mod scanner;
pub mod sdp;

pub use backend::{Backend, ClassicBackend, Clock, LeBackend, SecurityCommand};
pub use controller::{ConnectResult, Controller, Transport};
pub use crypto::Rng;
pub use log::Logger;
