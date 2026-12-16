// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Port of `legacy/src/nfc/tests/CardTest.cpp`: a fake PC/SC card. Every APDU stays in this
//! process; commands, PIN commands too, reach the card unchanged in contact and contactless
//! readers.

use wsa_nci::card::{Card, CardReader, GET_UID, MAX_ATR};
use wsa_nci::controller::{Controller, Protocol, Tag};

#[derive(Debug, Default)]
struct FakeReader {
    sent: Vec<Vec<u8>>,
    atr: Vec<u8>,
    response: Option<Vec<u8>>,
    connects: Vec<String>,
    disconnects: usize,
}

impl CardReader for FakeReader {
    fn connect(&mut self, reader: &str) -> Option<Vec<u8>> {
        self.connects.push(reader.to_owned());
        Some(self.atr.clone())
    }
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        self.sent.push(apdu.to_vec());
        Some(self.response.clone().unwrap_or_else(|| vec![0x90, 0]))
    }
    fn disconnect(&mut self) {
        self.disconnects += 1;
    }
}

const SELECT: [u8; 13] = [0x00, 0xa4, 0x04, 0x00, 0x07, 0xa0, 0, 0, 0, 0x04, 0x10, 0x10, 0x00];

fn pin() -> Vec<Vec<u8>> {
    vec![
        vec![
            0x00, 0x20, 0x00, 0x80, 0x08, 0x24, 0x12, 0x34, 0xff, 0xff, 0xff, 0xff, 0xff,
        ], // VERIFY (EMV plaintext PIN)
        vec![0x00, 0x21, 0x00, 0x80, 0x00], // VERIFY, odd INS
        vec![0x84, 0x24, 0x00, 0x01, 0x00], // EMV PIN CHANGE/UNBLOCK
        vec![0x00, 0x25, 0x00, 0x01, 0x00],
        vec![0x00, 0x26, 0x00, 0x01],
        vec![0x00, 0x28, 0x00, 0x01],
        vec![0x00, 0x2c, 0x00, 0x81],
        vec![0x00, 0x2d, 0x00, 0x81, 0x00],
        vec![0x00, 0x20], // truncated
    ]
}

// A payment card in a contact slot: an EMV ATR without the PC/SC storage-card RID.
const EMV_ATR: [u8; 18] = [
    0x3b, 0x6e, 0x00, 0x00, 0x80, 0x31, 0x80, 0x66, 0xb0, 0x84, 0x0c, 0x01, 0x6e, 0x01, 0x83, 0x00, 0x90, 0x00,
];
const ISO_DEP_ATR: [u8; 13] = [
    0x3b, 0x88, 0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x33, 0x81, 0x81, 0x00, 0x3a,
];

#[test]
fn contact_reader_passes_pin_commands() {
    let pin = pin();
    let mut card = Card::new(FakeReader {
        atr: EMV_ATR.to_vec(),
        ..Default::default()
    });
    let tag = card.open("Alcorlink USB Smart Card Reader 0").unwrap();
    assert!(tag.uid.is_empty() && card.reader().sent.is_empty()); // no GET UID on a contact card
    assert_eq!(tag.protocol, Protocol::IsoDep);
    // Since #115 PIN commands reach a card in a contact slot too, unchanged: picking a contact
    // reader is the user's decision, and the command line warns about it.
    for apdu in &pin {
        if apdu.len() >= 4 {
            assert!(card.transmit(apdu).is_some());
        }
    }
    assert_eq!(card.reader().sent.len(), pin.len() - 1);
    for (sent, apdu) in card.reader().sent.iter().zip(&pin) {
        assert_eq!(sent, apdu);
    }
    card.reader_mut().sent.clear();
    assert!(card.transmit(&SELECT).is_some());
    assert_eq!(card.reader().sent, [SELECT.to_vec()]);
    let challenge = [0x00, 0x84, 0x00, 0x00, 0x08]; // GET CHALLENGE passes
    assert!(card.transmit(&challenge).is_some() && card.reader().sent.len() == 2);
}

#[test]
fn contactless_reader_passes_commands() {
    let pin = pin();
    let mut card = Card::new(FakeReader {
        atr: ISO_DEP_ATR.to_vec(),
        ..Default::default()
    });
    let tag = card.open("ACS ACR122U PICC Interface 0").unwrap();
    // A contactless reader is asked for the UID; this fake answers 90 00 only, so none is known.
    assert_eq!(card.reader().sent, [GET_UID.to_vec()]);
    assert!(tag.uid.is_empty());
    card.reader_mut().sent.clear();
    for apdu in &pin {
        if apdu.len() >= 4 {
            assert!(card.transmit(apdu).is_some());
        }
    }
    assert_eq!(card.reader().sent.len(), pin.len() - 1);
}

// --- beyond CardTest.cpp ------------------------------------------------------------------

#[test]
fn uid_lengths_and_status() {
    for (response, uid) in [
        (vec![1, 2, 3, 4, 0x90, 0], vec![1, 2, 3, 4]),
        (vec![1, 2, 3, 4, 5, 6, 7, 0x90, 0], vec![1, 2, 3, 4, 5, 6, 7]),
        (
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0x90, 0],
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
        (vec![1, 2, 3, 4, 5, 0x90, 0], vec![]),
        (vec![1, 2, 3, 4, 0x6a, 0x81], vec![]),
    ] {
        let reader = FakeReader {
            atr: ISO_DEP_ATR.to_vec(),
            response: Some(response),
            ..Default::default()
        };
        let mut card = Card::new(reader);
        assert_eq!(
            card.open("Generic NFC reader").unwrap(),
            Tag {
                protocol: Protocol::IsoDep,
                uid
            }
        );
    }
}

#[test]
fn refused_readers_cards_and_apdus() {
    let mut card = Card::new(FakeReader {
        atr: ISO_DEP_ATR.to_vec(),
        ..Default::default()
    });
    assert!(card.open("").is_none());
    assert!(card.open("Microsoft Virtual Smart Card 0").is_none());
    assert!(card.reader().connects.is_empty());
    assert!(card.transmit(&SELECT).is_none()); // not connected
                                               // MIFARE Classic and over-long ATRs are closed again.
    let classic = vec![
        0x3b, 0x8f, 0x80, 0x01, 0x80, 0x4f, 0x0c, 0xa0, 0, 0, 3, 0x06, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0x6a,
    ];
    card.reader_mut().atr = classic;
    assert!(card.open("ACR122 0").is_none() && !card.is_connected());
    assert_eq!(card.reader().disconnects, 1);
    let mut long = ISO_DEP_ATR.to_vec();
    long.resize(MAX_ATR + 1, 0);
    card.reader_mut().atr = long;
    assert!(card.open("ACR122 0").is_none());
    assert_eq!(card.reader().disconnects, 2);
    card.reader_mut().atr = ISO_DEP_ATR.to_vec();
    assert!(card.open("ACR122 0").is_some());
    assert!(card.transmit(&[0; 262]).is_none());
    assert!(card.transmit(&[0; 261]).is_some());
    card.reader_mut().response = Some(vec![0x90]);
    assert!(card.transmit(&SELECT).is_none()); // no SW1/SW2
    card.reader_mut().response = Some(vec![0; 259]);
    assert!(card.transmit(&SELECT).is_none());
    // Opening again drops the previous card first.
    card.open("ACR122 0");
    assert_eq!(card.reader().disconnects, 3);
}

// The bridge wiring: the controller reaches the card through Card, and class FF commands from
// Android never reach the reader.
#[test]
fn controller_drives_card() {
    let reader = FakeReader {
        atr: ISO_DEP_ATR.to_vec(),
        response: Some(vec![1, 2, 3, 4, 0x90, 0]),
        ..Default::default()
    };
    let mut nci = Controller::new(Card::new(reader));
    for p in [
        &[0x20, 0, 1, 1][..],
        &[0x20, 1, 2, 0, 0],
        &[0x21, 0, 4, 1, 4, 1, 2],
        &[0x21, 3, 3, 1, 0, 1],
    ] {
        nci.packet(p);
    }
    let tag = nci.transmitter_mut().open("ACS ACR122U PICC Interface 0");
    assert_eq!(tag.as_ref().unwrap().uid, [1, 2, 3, 4]);
    nci.card(tag);
    nci.take_packets();
    nci.transmitter_mut().reader_mut().response = Some(vec![0x6f, 0x00, 0x90, 0x00]);
    let mut data = vec![0x00, 0x00, SELECT.len() as u8];
    data.extend_from_slice(&SELECT);
    nci.packet(&data);
    assert_eq!(
        nci.take_packets(),
        [vec![0x60, 6, 3, 1, 0, 1], vec![0, 0, 4, 0x6f, 0, 0x90, 0]]
    );
    nci.packet(&[0, 0, 5, 0xff, 0xca, 0, 0, 0]);
    assert_eq!(nci.take_packets()[1], [0, 0, 2, 0x6e, 0]);
    assert_eq!(nci.transmitter().reader().sent.last().unwrap(), &SELECT.to_vec());
}
