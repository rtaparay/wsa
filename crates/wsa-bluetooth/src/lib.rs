// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's Bluetooth adapter for Android: the Windows side (WinRT, threads, the HCI connection)
//! of `legacy/src/bluetooth`, on top of the sans-IO stack in `wsa-bt-stack`.
//!
//! ```text
//! Android's Bluetooth stack -> HCI HAL == H4 over a Hyper-V socket ("WSBT") == session
//!     session: reader -> Mutex<Controller<LinkBackend>> -> outbox (writer thread)
//!     LinkBackend -> radio thread (scanner, inquiry, presence), one worker thread per link
//!     workers, WinRT callbacks and the timer -> Controller::on_* (under the same mutex)
//! ```
//!
//! | Module | Ports | Role |
//! |---|---|---|
//! | [`bridge`] | `Bridge.{h,cpp}` | [`run`]: administrator check, adapter, serving the HAL |
//! | [`cli`] | `Bluetooth` of `app/Cli.cpp` | `bluetooth`, `bluetooth --list-vms` |
//! | `session` | `RunSession`, threads of `Controller.cpp` | one HAL connection, `wsa_bt_stack::Backend` |
//! | `outbox` | `Outbox` of `Bridge.cpp` | packets for Android, which advertising reports are dropped |
//! | `le_link` | threads of `LeLink.cpp` | one LE link: `LeLinkCore` on a worker |
//! | `classic_link` | threads of `ClassicLink.cpp` | one classic link: `ClassicLinkCore`, its RFCOMM sockets |
//! | `platform` | - | what the above need of Windows (tests use fakes) |
//! | `winrt` | WinRT parts of `LeLink`, `ClassicLink`, `Scanner`, `Inquiry`, `Presence` | the real platform |
//! | [`log`] | `Log.{h,cpp}` | `bluetooth.log` and the console |
//! | `sys` | `ConnectedSignal`, `RandomBytes`, Ctrl+C | Win32 |
//!
//! One rule keeps the threads apart: nothing calls WinRT while it holds the controller's mutex.
//! Requests go to the radio thread or to a link's worker, so a command is answered at once and a
//! WinRT callback may always wait for the mutex. (In the C++ a callback that waited held up the
//! command that stopped the scan until Android's HCI timeout.)
//!
//! Log lines go to [`wsa_core::hooks::log`]; [`log::install_hooks`] makes [`log::write`] its sink.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod bridge;
mod classic_link;
pub mod cli;
mod le_link;
pub mod log;
mod mailbox;
mod outbox;
mod platform;
mod session;
mod sys;
#[cfg(test)]
mod tests;
mod threads;
mod winrt;

pub use bridge::{BRIDGE_VERSION, BridgeResult, android_connected, connected_event, run};
