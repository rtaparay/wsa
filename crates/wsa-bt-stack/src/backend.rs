// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the controller asks of the platform: the seams where `legacy/src/bluetooth/Controller.cpp`
//! called into `Scanner`, `Inquiry`, `Presence`, `LeLink` and `ClassicLink` (WinRT), plus the
//! clock and the random source.
//!
//! Every request is fire-and-forget: results come back through the controller's `on_*` methods
//! (`Controller::on_le_connect_result`, `on_advertisement`, ...). Implementations must not call
//! back into the controller from inside these methods (the platform queues and delivers later),
//! and start/stop requests must be idempotent, as the C++ `Scanner`/`Inquiry` were.

use crate::crypto::Rng;
use crate::le_link::LinkAddresses;
use crate::log::Logger;

/// Milliseconds from any fixed origin (inquiry length is the controller's only timer).
pub trait Clock {
    fn now_ms(&self) -> u64;
}

/// LE side of the platform: the advertisement watcher and LE links (`Scanner`, `LeLink`).
pub trait LeBackend {
    /// Starts the advertisement watcher (active: with scan requests); reports come back through
    /// `Controller::on_advertisement`.
    fn start_scan(&mut self, active: bool);
    fn stop_scan(&mut self);
    /// Opens an LE link (WinRT `BluetoothLEDevice` + `GattSession`) for `handle`; the outcome
    /// comes back through `Controller::on_le_connect_result`.
    fn le_connect(&mut self, handle: u16, addresses: LinkAddresses);
    /// An L2CAP frame from the host on an LE link (`LeLink::OnFrame`), for its
    /// [`crate::le_link::LeLinkCore`]. Answers go back through `Controller::send_l2cap`.
    fn le_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>);
    /// The host has encrypted the LE link (`LeLink::OnEncrypted`).
    fn le_encrypted(&mut self, handle: u16);
}

/// A security command of the host for a classic link (the controller has answered it already).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityCommand {
    /// Authentication Requested.
    Authenticate,
    /// Link Key Request (Negative) Reply: true when the host knows a key.
    LinkKeyReply(bool),
    /// IO Capability Request (Negative) Reply.
    IoCapabilityReply(bool),
    /// User Confirmation Request (Negative) Reply.
    UserConfirmation(bool),
    /// PIN Code Request Reply (the PIN) or Negative Reply (`None`).
    PinCode(Option<Vec<u8>>),
}

/// Classic side of the platform: inquiry, classic links, names and the audio devices Windows has
/// connected (`Inquiry`, `ClassicLink`, `Presence`).
pub trait ClassicBackend {
    /// Starts Windows' device search; devices come back through `Controller::on_inquiry_device`.
    fn start_inquiry(&mut self);
    fn stop_inquiry(&mut self);
    /// Opens a classic link (WinRT `BluetoothDevice`) for `handle`; the outcome comes back through
    /// `Controller::on_classic_connect_result`.
    fn classic_connect(&mut self, handle: u16, address: u64);
    /// An L2CAP frame from the host on a classic link, for its
    /// [`crate::classic::ClassicLinkCore`].
    fn classic_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>);
    /// The host's security command for the classic link `handle`.
    fn classic_security(&mut self, handle: u16, command: SecurityCommand);
    /// The name Windows knows for a classic device (`ClassicLink::WindowsName`); the answer, empty
    /// when Windows knows none, comes back through `Controller::on_windows_name`.
    fn request_name(&mut self, address: u64);
    /// The audio devices Windows has connected now, in ascending order (`Presence::Connected`).
    fn connected_audio_devices(&self) -> Vec<u64>;
}

/// Everything the controller needs.
pub trait Backend: LeBackend + ClassicBackend + Clock + Rng + Logger {
    /// Releases a link (LE or classic) that the controller no longer lists: the host
    /// disconnected, the device left, a reset, or a connection nobody waits for any more
    /// (`DestroyLater`). After this the link must not send anything for `handle`.
    fn close_link(&mut self, handle: u16);
}
