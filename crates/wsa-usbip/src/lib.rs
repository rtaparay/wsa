// WSA-Next © 2026 Marek Wesołowski - wesmar
//! USB/IP and WSU1 framing and session logic (sans-IO).
//!
//! Both ends of the WSUB stream (vsock port `0x57535542`) live here:
//!
//! - [`wsu1`]: the 16-byte preface the Windows host sends, the guest's validation of it, its
//!   VHCI port choice and acknowledgement (`android/device/wsa/wsa_x86_64/usb/session.cpp`);
//! - [`wire`]: USB/IP command and reply headers with the exporter's limits;
//! - [`exporter`]: the host's USB/IP state machine (`legacy/src/usb/Exporter.cpp`), which
//!   drives a [`UsbDevice`] and produces the bytes to send;
//! - [`descriptors`]: synthesized FIDO/CDC descriptors and the WinUSB descriptor checks;
//! - [`host`]: the attach/detach lifecycle (`legacy/src/usb/UsbBridge.cpp`).
//!
//! No sockets, threads, WinUSB, HID or COM calls: the Windows layer supplies those.
#![forbid(unsafe_code)]

pub mod descriptors;
pub mod exporter;
pub mod host;
pub mod wire;
pub mod wsu1;

pub use descriptors::{RawDevice, RawError};
pub use exporter::{
    Backend, Close, Completion, DeviceInfo, Exporter, LineCoding, ModemStatus, SubmitError, Target, Transfer, UsbDevice,
};
pub use wire::{Command, Direction, HeaderError, SetupPacket, Submit};
pub use wsu1::Speed;
