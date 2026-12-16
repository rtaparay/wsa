// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's modem as the AT side sees it (port of `legacy/src/telephony/Modem.h`): its state and
//! the few operations the AT commands need. The Windows implementation (mobile broadband API,
//! `mbnapi.h`, and the SMS router) implements [`ModemBackend`].

/// 27.007 `<stat>` values of [`ModemState::registration`].
pub mod registration {
    /// Not registered, not searching.
    pub const NOT_REGISTERED: i32 = 0;
    /// Registered, home network.
    pub const HOME: i32 = 1;
    /// Not registered, searching.
    pub const SEARCHING: i32 = 2;
    /// Registration denied.
    pub const DENIED: i32 = 3;
    /// Registered, roaming.
    pub const ROAMING: i32 = 5;
}

/// What the modem knows now: the card, the network and the signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModemState {
    /// The SIM card is present and unlocked.
    pub sim_ready: bool,
    /// The modem's IMEI (digits).
    pub imei: String,
    /// The card's ICCID (digits as printed on the card).
    pub iccid: String,
    /// The card's IMSI (digits).
    pub imsi: String,
    /// 27.007 `<stat>`: 0 not registered, 1 home, 2 searching, 3 denied, 5 roaming.
    pub registration: i32,
    /// MCC + MNC digits, e.g. `"26006"`.
    pub operator_id: String,
    /// The operator's name, e.g. `"Play"`.
    pub operator_name: String,
    /// 27.007 `<AcT>`: 0 GSM, 2 UTRAN, 7 E-UTRAN, 13 NR (5G SA).
    pub access_technology: i32,
    /// 27.007 `<rssi>`: 0..31, 99 unknown.
    pub rssi: i32,
    /// The service centre's number (`+` and digits); empty when unknown.
    pub smsc: String,
}

impl Default for ModemState {
    fn default() -> Self {
        Self {
            sim_ready: false,
            imei: String::new(),
            iccid: String::new(),
            imsi: String::new(),
            registration: registration::NOT_REGISTERED,
            operator_id: String::new(),
            operator_name: String::new(),
            access_technology: 7,
            rssi: 99,
            smsc: String::new(),
        }
    }
}

impl ModemState {
    /// Registered on the home network or roaming.
    #[must_use]
    pub fn registered(&self) -> bool {
        self.registration == registration::HOME || self.registration == registration::ROAMING
    }

    /// The length of the MNC in the operator's MCC + MNC (Poland's 260 06: two digits).
    #[must_use]
    pub fn mnc_length(&self) -> u32 {
        if self.operator_id.len() == 6 { 3 } else { 2 }
    }
}

/// The real modem, as the AT responder drives it. All calls may block on the modem; the
/// responder calls them while it answers a command.
pub trait ModemBackend {
    /// The modem's current state.
    fn state(&self) -> ModemState;
    /// Sends an SMS (the hex the RIL wrote after `AT+CMGS`'s prompt, whitespace removed: the
    /// service centre part and the TPDU) whose TPDU is `length` octets, and waits for the
    /// modem's answer. True when the network took the message.
    fn send(&mut self, pdu_hex: &str, length: u32) -> bool;
    /// Removes message `index` from the modem's store: Android acknowledged it (`AT+CNMA`).
    fn delete(&mut self, index: u32);
    /// Android refused message `index` (`AT+CNMA=2`) or it is not a PDU Android could take: it
    /// stays in the store and the next read gives it again.
    fn release(&mut self, index: u32);
}

impl<T: ModemBackend + ?Sized> ModemBackend for &mut T {
    fn state(&self) -> ModemState {
        (**self).state()
    }
    fn send(&mut self, pdu_hex: &str, length: u32) -> bool {
        (**self).send(pdu_hex, length)
    }
    fn delete(&mut self, index: u32) {
        (**self).delete(index);
    }
    fn release(&mut self, index: u32) {
        (**self).release(index);
    }
}
