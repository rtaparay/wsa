// WSA-Next © 2026 Marek Wesołowski - wesmar
//! NFC Controller Interface 2.0 controller logic shared by the host and Android's HAL.
//!
//! - [`controller`]: the reader/writer NCI 2.0 controller (`NciController.cpp`), fed NCI
//!   packets from Android's NFC stack and card arrivals/removals; it reaches the card through
//!   [`Transmit`] and produces NCI packets.
//! - [`card`]: the host's PC/SC card handling (`NfcBridge.cpp`): reader classification, ATR
//!   parsing, UID read and APDU pass-through on top of a [`CardReader`].
//! - [`framing`]: NCI packet splitting on the WSNF stream and the HAL's replay check.
//!
//! No winscard, sockets, Binder or threads here.
#![forbid(unsafe_code)]

pub mod card;
pub mod controller;
pub mod framing;

pub use card::{protocol_of, reader_kind, Card, CardReader, ReaderKind};
pub use controller::{Controller, NoTransmit, Protocol, Tag, Transmit};
pub use framing::{PacketReader, SyncReplay};
