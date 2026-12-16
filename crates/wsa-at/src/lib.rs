// WSA-Next © 2026 Marek Wesołowski - wesmar
//! AT command modem and SIM model of the telephony bridge (sans-IO).
//!
//! Android's RIL in WSA (Cuttlefish's AT-command RIL, listening on vsock port [`RIL_PORT`]) talks
//! 27.007 / 27.005 (PDU mode for SMS) to the Windows host, which plays the modem with the PC's
//! mobile broadband modem. This crate is that modem without the socket and without the Windows
//! API: [`Session`] frames the byte stream, [`AtModem`] answers each command line, [`SimCard`]
//! serves the SIM files of `AT+CRSM`, and [`ModemBackend`] is the real modem.
//!
//! Port of `legacy/src/telephony/{AtModem,SimCard}.cpp` and the framing of `ModemBridge.cpp`,
//! with the same commands and the same response strings.
#![forbid(unsafe_code)]

pub mod at;
pub mod modem;
pub mod session;
pub mod sim;

pub use at::{AtModem, Reply, SmsSubmit};
pub use modem::{ModemBackend, ModemState};
pub use session::{Event, ReadTrigger, Session};
pub use sim::SimCard;

/// vsock port of the RIL: `"WSRL"` (`device/wsa/wsa_x86_64/telephony`).
pub const RIL_PORT: u32 = 0x5753_524C;
/// vsock port of the MMS relay: `"WSMM"` (`device/wsa/wsa_x86_64/telephony/wsa-mms.cpp`).
pub const MMS_PORT: u32 = 0x5753_4D4D;
