// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Host Compute Service and Hyper-V sockets: finding WSA's VM and connecting to Android's vsock ports.
//!
//! Port of `legacy/src/host/Guest.{h,cpp}` (namespace `WN::Guest`):
//!
//! | C++ | Rust |
//! |---|---|
//! | `FindWsaVm`, `WsaVm` | [`find_wsa_vm`], [`WsaVm`] (rule: [`vm`] module docs; pure part [`pick_wsa_vm`]) |
//! | `ComputeSystemsJson` | [`compute_systems_json`] |
//! | `Serve` | [`serve`] |
//! | `ConnectWhenReady` | [`connect_when_ready`] |
//! | `ConnectOnce` | [`connect_once`] |
//! | `StopVm`, `VmStop` | [`stop_vm`], [`VmStop`] |
//! | `RemoveLegacyServiceRegistration` | [`remove_legacy_service_registration`] |
//! | `SOCKET` / `uintptr_t` | [`HvSocket`] (`Read`/`Write`, shutdown, `OwnedSocket` conversions) |
//! | `std::stop_source/stop_token/stop_callback` | [`StopSource`], [`StopToken`], [`StopCallback`] |
//! | `Bt::Log`, `NotifyHostChanged` | hooks installed with [`set_log_sink`], [`set_host_changed`] |
//!
//! The service GUID of a vsock port comes from [`wsa_proto::vsock::service_guid`]. Winsock is
//! started once per process by this crate (the C++ callers called `WSAStartup` themselves).
//!
//! Windows only: on other systems the crate is empty, so `cargo build --workspace` still works.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod guest;
mod hcs;
mod hooks;
mod registry;
mod socket;
pub mod stop;
mod sys;
pub mod vm;

pub use guest::{VM_LOOKUP, VmStop, connect_once, connect_when_ready, serve, stop_vm};
pub use hcs::{HcsError, compute_systems_json};
pub use hooks::{set_host_changed, set_log_sink};
pub use registry::{legacy_service_key, remove_legacy_service_registration};
pub use socket::{CONNECT_TIMEOUT, HvSocket, ShutdownHandle};
pub use stop::{StopCallback, StopSource, StopToken};
pub use vm::{WsaVm, find_wsa_vm, parse_guid, pick_wsa_vm};
pub use wsa_proto::vsock::Guid;
