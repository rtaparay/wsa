// WSA-Next © 2026 Marek Wesołowski - wesmar
//! USB devices for Android: PnP inventory, WinUSB driver switching and the USB/IP bridge (WSUB).
//!
//! Port of `legacy/src/usb/` (namespace `WN::Usb`); its design is in `legacy/src/usb/README.md`:
//!
//! | C++ | Rust |
//! |---|---|
//! | `Device.h`, `PublicId`, `Label`, `CanAttach` | [`Device`], [`Status`], [`public_id`], [`label`], [`can_attach`] |
//! | `Inventory.cpp` (`Enumerate`) | [`enumerate`] (`inventory`: the walk; `pnp`: the configuration manager) |
//! | `DriverBinding.cpp` | [`has_driver_backup`], [`switch_driver`], [`restore_driver`] (`driver`, `setup`) |
//! | `WinUsbDevice.cpp` | `winusb` (handles) and `wsa_usbip::RawDevice` (descriptors) |
//! | `Exporter.cpp` | `export` (event loop), `backend` (device I/O), `serial`, `overlapped`; the protocol is `wsa_usbip::Exporter` |
//! | `UsbBridge.cpp` | [`run`], [`query`], [`connect`], [`disconnect`], [`notify_changed`] (`bridge`, `pipe`) |
//!
//! **Command line** (`usb ...`): `--list` is [`enumerate`] filtered with [`listed`] and printed with
//! [`list_line`]; `--status` is [`query`] and [`state_label`]; `--attach`, `--switch-driver` and
//! `--restore-driver` pick the row with [`select`]. All but `--list` and `--status` need an
//! elevated process; `--status` reads "offline" without one.
//!
//! **Background host**: [`run`] on its own thread, only for a verified executable and Android
//! release (the caller's check, as `Host.cpp` does). One interface at a time; nothing is attached
//! again after removal, host exit or VM shutdown.
//!
//! Device paths may contain serial numbers: they are never logged or shown, [`public_id`] is.
//!
//! Windows only: on other systems the crate is empty, so `cargo build --workspace` still works.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod backend;
mod bridge;
mod device;
mod driver;
mod export;
mod inventory;
mod overlapped;
mod pipe;
mod pnp;
mod removal;
mod serial;
mod setup;
mod sys;
mod winusb;

pub use bridge::{USB_CHANGED_EVENT, connect, disconnect, notify_changed, query, run};
pub use device::{Device, Kind, State, Status, can_attach, label, list_line, listed, public_id, select, state_label};
pub use driver::{has_driver_backup, restore_driver, switch_driver};
pub use inventory::enumerate;
