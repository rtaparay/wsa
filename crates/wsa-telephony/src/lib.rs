// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's mobile broadband modem for Android: the SIM, the network, SMS and MMS.
//!
//! | Module | C++ (`legacy/src/`) |
//! |---|---|
//! | [`modem`] | `telephony/Modem.{h,cpp}`: mbnapi (plain COM) and Windows' SMS router (WinRT) |
//! | [`pdu`] | the PDU and 27.007 helpers of `telephony/Modem.cpp`; `Describe` of `app/Cli.cpp` |
//! | [`ril`] | `telephony/ModemBridge.{h,cpp}`: Android's RIL (vsock `WSRL`) and [`run`] |
//! | [`mms`], `apn` | `telephony/MmsRelay.{h,cpp}`: Android's MMS exchanges (vsock `WSMM`) |
//! | [`report`] | `ModemCheck` of `app/Cli.cpp` (the `modem` command) |
//!
//! `AtModem`, `SimCard` and the session's framing are `wsa-at`'s; the MMS lines are `wsa-proto`'s.
//! The sessions run over a [`wsa_bridges::io::Duplex`] stream against the [`Phone`] and
//! [`mms::Network`] traits, so the tests use fakes and TCP loopback, never a modem. `unsafe` is in
//! `modem` and `apn` only.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

/// `Bt::Log` with `format!` arguments, through the app's one log ([`wsa_core::hooks::log`]).
macro_rules! log {
    ($($arg:tt)*) => {
        ::wsa_core::hooks::log(&format!($($arg)*))
    };
}

mod apn;
pub mod mms;
pub mod modem;
pub mod pdu;
pub mod phone;
pub mod report;
pub mod ril;
mod shared;

pub use modem::Modem;
pub use phone::Phone;
pub use ril::run;
pub use shared::{ModemEvents, StoredMessage, StoredStatus};
