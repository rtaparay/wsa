// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What a RIL session and the `modem` command need of a modem (`class Modem` of
//! `legacy/src/telephony/Modem.h`): [`crate::Modem`] is the PC's, the tests bring fakes.
use std::time::Duration;

use wsa_at::{ModemBackend, ModemState};
use wsa_hyperv::StopToken;

use crate::{ModemEvents, StoredMessage};

/// A modem. Every call may block on it, and may come from any thread.
pub trait Phone: Send + Sync {
    /// The card, the network and the signal now.
    fn state(&self) -> ModemState;
    /// Sends an SMS (hex with the service centre part; `length`: the TPDU's octets) and waits for
    /// the modem's answer, or until `stop`. True when the network took the message.
    fn send(&self, pdu_hex: &str, length: u32, stop: &StopToken) -> bool;
    /// Subscribes to the modem's notifications. Events come on other threads until [`Phone::stop`].
    fn start(&self, events: ModemEvents);
    /// No event comes after this returns. Never call it from an event.
    fn stop(&self);
    /// Gives the received messages waiting in the modem's store, read or not (as `message` events,
    /// each once per session), and the MMS notices kept from Windows' SMS router.
    fn read_received(&self);
    /// Removes a message from the modem's store once Android has it.
    fn delete(&self, index: u32);
    /// Android refused a message: it stays in the store and the next read gives it again.
    fn release(&self, index: u32);
    /// The store's messages (all, or the unread ones), without giving them to Android. Needs
    /// [`Phone::start`]; `None` when the store gave no answer within `timeout`.
    fn read_store(&self, unread_only: bool, timeout: Duration) -> Option<Vec<StoredMessage>>;
}

/// A [`Phone`] as `wsa-at`'s responder drives it.
pub(crate) struct Backend<'a, P: ?Sized> {
    pub(crate) phone: &'a P,
    pub(crate) stop: &'a StopToken,
}

impl<P: Phone + ?Sized> ModemBackend for Backend<'_, P> {
    fn state(&self) -> ModemState {
        self.phone.state()
    }
    fn send(&mut self, pdu_hex: &str, length: u32) -> bool {
        self.phone.send(pdu_hex, length, self.stop)
    }
    fn delete(&mut self, index: u32) {
        self.phone.delete(index);
    }
    fn release(&mut self, index: u32) {
        self.phone.release(index);
    }
}
