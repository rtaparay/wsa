// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's view of a PC/SC card (`Card`, `Kind` and `ProtocolOf` in
//! `legacy/src/nfc/NfcBridge.cpp`) on top of a [`CardReader`]; no winscard here.

use crate::controller::{Protocol, Tag, Transmit, MAX_APDU};

/// How a PC/SC reader is treated (`WN::Nfc::ReaderKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReaderKind {
    /// A contactless reader: watched automatically, its UID is read.
    Contactless,
    /// Any other reader (contact slots): shared only when the user picks it by name.
    Manual,
    /// Never shared: a modem's SIM, virtual and Windows Hello smart cards.
    Excluded,
}

/// Classifies a reader by its PC/SC name.
pub fn reader_kind(name: &str) -> ReaderKind {
    let lower: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let text: String = lower.iter().collect();
    if ["uicc", "sim", "virtual", "windows hello"]
        .iter()
        .any(|w| text.contains(w))
    {
        return ReaderKind::Excluded;
    }
    if ["contactless", "nfc", "picc", "acr122", "rfid"]
        .iter()
        .any(|w| text.contains(w))
    {
        return ReaderKind::Contactless;
    }
    // Match "CL" as a word, not the "cl" in e.g. "class".
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut i = 0;
    while i + 1 < lower.len() {
        if lower[i] == 'c' && lower[i + 1] == 'l' {
            if (i == 0 || !alnum(lower[i - 1])) && (i + 2 == lower.len() || !alnum(lower[i + 2])) {
                return ReaderKind::Contactless;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    ReaderKind::Manual
}

/// Longest ATR accepted (`SCARD_READERSTATEW::rgbAtr`).
pub const MAX_ATR: usize = 36;
/// Longest response accepted: a short APDU's 256 bytes plus SW1/SW2.
pub const MAX_RESPONSE: usize = 258;
/// PC/SC GET DATA for the UID.
pub const GET_UID: [u8; 5] = [0xff, 0xca, 0, 0, 0];

/// PC/SC Part 3: storage-card ATRs carry the PC/SC RID in their historical bytes. Accept the
/// known Ultralight/NTAG encodings, not MIFARE Classic, ISO 15693 or FeliCa. Any other
/// ISO 7816 ATR is ISO-DEP (the reader's APDU protocol, not storage-card pseudo APDUs).
pub fn protocol_of(atr: &[u8]) -> Option<Protocol> {
    const RID: [u8; 7] = [0x80, 0x4f, 0x0c, 0xa0, 0, 0, 3];
    const RID_END: [u8; 2] = [0x06, 0x03]; // PC/SC RID end, ISO 14443 Type A part 3
    if atr.len() < 2 || (atr[0] != 0x3b && atr[0] != 0x3f) {
        return None;
    }
    let Some(start) = atr.windows(RID.len()).position(|w| w == RID) else {
        return Some(Protocol::IsoDep);
    };
    let tail = &atr[start + RID.len()..];
    // Card names (PC/SC Part 3 supplement): 00 03 MIFARE Ultralight (readers report NTAG21x
    // the same way), 00 3A MIFARE Ultralight C. Both are NFC Forum Type 2.
    if tail.len() >= 4 && tail[..2] == RID_END && tail[2] == 0 && (tail[3] == 0x03 || tail[3] == 0x3a) {
        return Some(Protocol::Type2);
    }
    None
}

/// The PC/SC operations the bridge needs. The Windows layer implements it on winscard
/// (`SCardConnectW` shared with T=0|T=1, `SCardGetAttrib(SCARD_ATTR_ATR_STRING)`,
/// `SCardTransmit`, `SCardDisconnect(SCARD_LEAVE_CARD)`), re-opening its context once if the
/// service restarted.
pub trait CardReader {
    /// Connects to the card in `reader` and returns its ATR, or `None`.
    fn connect(&mut self, reader: &str) -> Option<Vec<u8>>;
    /// Sends one APDU to the connected card; the response includes SW1/SW2.
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>>;
    /// Leaves the card and drops the connection.
    fn disconnect(&mut self);
}

/// One connected card at a time.
#[derive(Debug)]
pub struct Card<R: CardReader> {
    reader: R,
    connected: bool,
}

impl<R: CardReader> Card<R> {
    /// No card connected yet.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            connected: false,
        }
    }

    /// The reader.
    pub fn reader(&self) -> &R {
        &self.reader
    }

    /// The reader, mutably.
    pub fn reader_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Whether a card is connected.
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// Drops the current card, if any.
    pub fn close(&mut self) {
        if core::mem::take(&mut self.connected) {
            self.reader.disconnect();
        }
    }

    /// Opens the card now present in `reader` (empty: none). Excluded readers and unknown
    /// cards give `None`. Only a contactless reader is asked for the UID.
    pub fn open(&mut self, reader: &str) -> Option<Tag> {
        self.close();
        let kind = reader_kind(reader);
        if reader.is_empty() || kind == ReaderKind::Excluded {
            return None;
        }
        let atr = self.reader.connect(reader)?;
        self.connected = true;
        let Some(protocol) = (atr.len() <= MAX_ATR).then(|| protocol_of(&atr)).flatten() else {
            self.close();
            return None;
        };
        let mut uid = Vec::new();
        if kind == ReaderKind::Contactless {
            if let Some(mut r) = self.transmit(&GET_UID) {
                if matches!(r.len(), 6 | 9 | 12) && r.ends_with(&[0x90, 0]) {
                    r.truncate(r.len() - 2);
                    uid = r;
                }
            }
        }
        Some(Tag { protocol, uid })
    }

    /// Sends an APDU to the card as the app sent it, PIN commands too, also in a contact
    /// slot: a contact reader is shared only when the user picks it by name, and the command
    /// line warns there that apps then reach the card's PIN (#115: the user decides,
    /// WSA-Rust warns).
    pub fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        if !self.connected || apdu.len() > MAX_APDU {
            return None;
        }
        self.reader
            .transmit(apdu)
            .filter(|r| (2..=MAX_RESPONSE).contains(&r.len()))
    }
}

impl<R: CardReader> Transmit for Card<R> {
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        Card::transmit(self, apdu)
    }
}

impl<R: CardReader> Drop for Card<R> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_kinds() {
        for (name, kind) in [
            ("ACS ACR122U PICC Interface 0", ReaderKind::Contactless),
            ("Identiv uTrust 3700 F CL Reader 0", ReaderKind::Contactless),
            ("OMNIKEY 5427 CK 0", ReaderKind::Manual),
            ("Generic CL", ReaderKind::Contactless),
            ("CL", ReaderKind::Contactless),
            ("cl-reader", ReaderKind::Contactless),
            ("Class Reader", ReaderKind::Manual),
            ("Uncle", ReaderKind::Manual),
            ("CL2 reader", ReaderKind::Manual),
            ("Alcorlink USB Smart Card Reader 0", ReaderKind::Manual),
            ("Microsoft Virtual Smart Card 0", ReaderKind::Excluded),
            ("Windows Hello for Business 1", ReaderKind::Excluded),
            ("Qualcomm UICC 0", ReaderKind::Excluded),
            ("Modem SIM reader", ReaderKind::Excluded),
            ("NFC Simulator", ReaderKind::Excluded), // "sim" wins over "nfc"
            ("Sony RC-S380 NFC", ReaderKind::Contactless),
            ("RFID reader", ReaderKind::Contactless),
            ("", ReaderKind::Manual),
        ] {
            assert_eq!(reader_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn atr_protocols() {
        let ultralight = [
            0x3b, 0x8f, 0x80, 0x01, 0x80, 0x4f, 0x0c, 0xa0, 0, 0, 3, 0x06, 0x03, 0x00, 0x03, 0, 0, 0, 0, 0x68,
        ];
        assert_eq!(protocol_of(&ultralight), Some(Protocol::Type2));
        let mut ultralight_c = ultralight;
        ultralight_c[14] = 0x3a;
        assert_eq!(protocol_of(&ultralight_c), Some(Protocol::Type2));
        let mut classic = ultralight;
        classic[14] = 0x01; // MIFARE Classic 1K
        assert_eq!(protocol_of(&classic), None);
        let mut iso15693 = ultralight;
        iso15693[12] = 0x0b;
        assert_eq!(protocol_of(&iso15693), None);
        assert_eq!(protocol_of(&ultralight[..13]), None); // RID end cut short
        assert_eq!(
            protocol_of(&[0x3b, 0x88, 0x80, 0x01, 0, 0, 0, 0, 0x33, 0x81, 0x81, 0, 0x3a]),
            Some(Protocol::IsoDep)
        );
        assert_eq!(protocol_of(&[0x3f, 0x00]), Some(Protocol::IsoDep));
        assert_eq!(protocol_of(&[0x3b]), None);
        assert_eq!(protocol_of(&[0x3c, 0x00]), None);
        assert_eq!(protocol_of(&[]), None);
    }
}
