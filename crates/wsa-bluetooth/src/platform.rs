// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What a session needs of Windows, the seam between its threads and WinRT (`winrt`); the tests
//! put fakes here. GATT itself is `wsa_bt_stack::le_link::LeDevice`.
//!
//! Calls may block; those with a [`StopToken`] return soon after a stop. They run on the radio
//! thread or on a link's worker, never under the controller's mutex.

use std::sync::Arc;

use wsa_bt_stack::classic::{PairingKind, RfcommService, WindowsAnswer};
use wsa_bt_stack::gatt::ServiceInfo;
use wsa_bt_stack::inquiry::DiscoveredDevice;
use wsa_bt_stack::le_link::{LeDevice, LinkAddresses};
use wsa_bt_stack::scanner::Advertisement;
use wsa_hyperv::StopToken;

/// A callback into the session from any thread.
pub(crate) type Callback<T> = Arc<dyn Fn(T) + Send + Sync>;

/// Where the watchers of a [`Radio`] report.
#[derive(Clone)]
pub(crate) struct RadioEvents {
    pub(crate) advertisement: Callback<Advertisement>,
    pub(crate) device: Callback<DiscoveredDevice>,
    /// The audio devices Windows has connected, in ascending order, whenever the set changes.
    pub(crate) audio: Callback<Vec<u64>>,
}

/// The advertisement watcher and the classic device search (`Scanner`, `Inquiry`) and, as long as
/// the value lives, the audio devices Windows has connected (`Presence`). Starting what runs and
/// stopping what does not are no-ops.
pub(crate) trait Radio {
    fn start_scan(&mut self, active: bool);
    fn stop_scan(&mut self);
    fn start_inquiry(&mut self);
    fn stop_inquiry(&mut self);
}

/// Where an LE device reports.
#[derive(Clone)]
pub(crate) struct LeEvents {
    /// A value of a watched characteristic, by its value handle.
    pub(crate) value: Callback<(u16, Vec<u8>)>,
    /// The device disconnected (also while it is still being connected).
    pub(crate) closed: Callback<()>,
}

/// An LE device Windows connected (dropping it releases it) and its GATT services.
pub(crate) struct LeConnection {
    pub(crate) services: Vec<ServiceInfo>,
    pub(crate) device: Box<dyn LeDevice>,
}

/// Windows waits for an answer to its pairing question; dropped without one, the pairing is
/// declined.
pub(crate) trait Question: Send {
    fn answer(self: Box<Self>, answer: WindowsAnswer);
}

/// What Windows' pairing with a classic device reports.
pub(crate) enum PairingEvent {
    Request {
        kind: PairingKind,
        pin: String,
        question: Box<dyn Question>,
    },
    /// The pairing ended; true: the device is paired.
    Done(bool),
}

/// A classic device Windows knows (`BluetoothDevice`); dropping it releases it.
pub(crate) trait ClassicPeer {
    /// Its RFCOMM services (`ClassicDevice::rfcomm_services`).
    fn services(&mut self) -> Vec<RfcommService>;
    /// A socket, not connected yet, to service `index` of [`services`](Self::services).
    fn socket(&mut self, index: usize) -> Arc<dyn DlcSocket>;
    fn paired(&mut self) -> bool;
    fn can_pair(&mut self) -> bool;
    /// Starts Windows' pairing; a failure to start is reported as [`PairingEvent::Done`] too.
    fn start_pairing(&mut self);
    /// The pairing is over; `cancel`: Windows has not finished.
    fn end_pairing(&mut self, cancel: bool);
}

/// The Windows socket of one RFCOMM data link connection. One thread reads, another writes.
/// Errors are texts for the log.
pub(crate) trait DlcSocket: Send + Sync {
    fn connect(&self, stop: &StopToken) -> Result<(), String>;
    /// The next bytes; empty at the end of the stream.
    fn read(&self, stop: &StopToken) -> Result<Vec<u8>, String>;
    fn write(&self, data: &[u8], stop: &StopToken) -> Result<(), String>;
    fn close(&self);
}

/// Windows' Bluetooth.
pub(crate) trait Platform: Send + Sync {
    /// The watchers; made, used and dropped on one thread.
    fn radio(&self, events: RadioEvents) -> Box<dyn Radio>;
    /// Connects to an LE device and reads its GATT database; the error is an HCI status.
    fn connect_le(&self, addresses: &LinkAddresses, events: LeEvents, stop: &StopToken) -> Result<LeConnection, u8>;
    /// Finds a classic device in Windows; the error is an HCI status.
    fn connect_classic(
        &self,
        address: u64,
        pairing: Callback<PairingEvent>,
        stop: &StopToken,
    ) -> Result<Box<dyn ClassicPeer>, u8>;
    /// The name Windows knows for a classic device, empty when it knows none.
    fn windows_name(&self, address: u64, stop: &StopToken) -> String;
}
