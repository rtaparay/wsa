// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Behaviour of the NCI controller (`NciController.cpp` has no C++ test of its own): the
//! sequences Android's NFC stack sends, card arrival and removal, data exchange and
//! malformed input.

use std::cell::RefCell;
use std::rc::Rc;
use wsa_nci::controller::{Controller, NoTransmit, Protocol, Tag, Transmit, MAX_APDU};
use wsa_nci::framing::{ReplayMismatch, SyncReplay};

type Log = Rc<RefCell<Vec<Vec<u8>>>>;

/// A card that logs every APDU and answers from a script.
fn scripted(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + 'static) -> (impl Transmit, Log) {
    let log: Log = Rc::default();
    let seen = log.clone();
    (
        move |apdu: &[u8]| {
            seen.borrow_mut().push(apdu.to_vec());
            answer(apdu)
        },
        log,
    )
}

fn run<T: Transmit>(c: &mut Controller<T>, packet: &[u8]) -> Vec<Vec<u8>> {
    c.packet(packet);
    c.take_packets()
}

fn cmd(gid: u8, oid: u8, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x20 | gid, oid, payload.len() as u8];
    p.extend_from_slice(payload);
    p
}

fn data(cid: u8, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![cid, 0, payload.len() as u8];
    p.extend_from_slice(payload);
    p
}

const CREDIT: [u8; 6] = [0x60, 6, 3, 1, 0, 1];
const ISO_DEP_MAP: [u8; 4] = [1, 4, 1, 2];

fn init<T: Transmit>(c: &mut Controller<T>) {
    run(c, &cmd(0, 0, &[1]));
    run(c, &cmd(0, 1, &[0, 0]));
}

/// Initialized, ISO-DEP mapped, polling NFC-A.
fn discovering<T: Transmit>(c: &mut Controller<T>) {
    init(c);
    assert_eq!(run(c, &cmd(1, 0, &ISO_DEP_MAP)), [vec![0x41, 0, 1, 0]]);
    assert_eq!(run(c, &cmd(1, 3, &[1, 0, 1])), [vec![0x41, 3, 1, 0]]);
}

fn iso_dep(uid: &[u8]) -> Option<Tag> {
    Some(Tag {
        protocol: Protocol::IsoDep,
        uid: uid.to_vec(),
    })
}

#[test]
fn reset_and_init() {
    let mut c = Controller::default();
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 0, 1])), [vec![0x41, 3, 1, 4]]); // not initialized
    assert_eq!(run(&mut c, &cmd(0, 0, &[2])), [vec![0x40, 0, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 0, &[])), [vec![0x40, 0, 1, 5]]);
    assert_eq!(
        run(&mut c, &cmd(0, 0, &[0])),
        [vec![0x40, 0, 1, 0], vec![0x60, 0, 5, 2, 0, 0x20, 0, 0]]
    );
    assert_eq!(run(&mut c, &cmd(0, 1, &[0])), [vec![0x40, 1, 1, 5]]);
    assert_eq!(
        run(&mut c, &cmd(0, 1, &[0, 0])),
        [vec![
            0x40, 1, 18, 0, 0, 0, 0, 0, 1, 0, 0, 255, 0, 0, 0, 0, 2, 1, 0, 2, 0
        ]]
    );
    assert_eq!(run(&mut c, &cmd(0, 9, &[0])), [vec![0x40, 9, 1, 0]]);
    assert_eq!(run(&mut c, &cmd(0, 9, &[])), [vec![0x40, 9, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 7, &[])), [vec![0x40, 7, 1, 8]]);
    assert_eq!(run(&mut c, &cmd(1, 9, &[])), [vec![0x41, 9, 1, 8]]);
    assert_eq!(run(&mut c, &cmd(2, 0, &[1])), [vec![0x42, 0, 2, 0, 0]]);
    assert_eq!(run(&mut c, &cmd(2, 1, &[])), [vec![0x42, 1, 1, 8]]);
    assert_eq!(run(&mut c, &cmd(3, 0, &[])), [vec![0x43, 0, 1, 7]]);
    assert_eq!(run(&mut c, &cmd(15, 0, &[])), [vec![0x4f, 0, 1, 7]]);
    // Reset drops initialization.
    run(&mut c, &cmd(0, 0, &[0]));
    assert_eq!(run(&mut c, &cmd(0, 2, &[0])), [vec![0x40, 2, 1, 4]]);
}

#[test]
fn set_and_get_config() {
    let mut c = Controller::default();
    init(&mut c);
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[1, 0])),
        [vec![0x40, 3, 6, 0, 1, 0, 2, 0xf4, 0x01]]
    );
    assert_eq!(
        run(&mut c, &cmd(0, 2, &[2, 0x01, 1, 0x55, 0x30, 2, 1, 2])),
        [vec![0x40, 2, 2, 0, 0]]
    );
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[2, 0x30, 0x01])),
        [vec![0x40, 3, 9, 0, 2, 0x30, 2, 1, 2, 0x01, 1, 0x55]]
    );
    // Missing parameters are listed instead of values.
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[3, 0x01, 0x31, 0x32])),
        [vec![0x40, 3, 4, 9, 2, 0x31, 0x32]]
    );
    // The whole list is parsed before anything is applied.
    for bad in [
        &[][..],
        &[2, 0x01, 1, 0x66],
        &[1, 0x01, 2, 0x66],
        &[1, 0x01, 1, 0x66, 0],
        &[1, 0x01],
    ] {
        assert_eq!(run(&mut c, &cmd(0, 2, bad)), [vec![0x40, 2, 1, 5]], "{bad:?}");
    }
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[1, 0x01])),
        [vec![0x40, 3, 5, 0, 1, 0x01, 1, 0x55]]
    );
    assert_eq!(run(&mut c, &cmd(0, 3, &[])), [vec![0x40, 3, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 3, &[2, 0x01])), [vec![0x40, 3, 1, 5]]);
    // CORE_RESET keeps the configuration unless asked to reset it.
    run(&mut c, &cmd(0, 0, &[0]));
    run(&mut c, &cmd(0, 1, &[0, 0]));
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[1, 0x01])),
        [vec![0x40, 3, 5, 0, 1, 0x01, 1, 0x55]]
    );
    run(&mut c, &cmd(0, 0, &[1]));
    run(&mut c, &cmd(0, 1, &[0, 0]));
    assert_eq!(run(&mut c, &cmd(0, 3, &[1, 0x01])), [vec![0x40, 3, 3, 9, 1, 0x01]]);
}

#[test]
fn large_responses_are_segmented() {
    let mut c = Controller::default();
    init(&mut c);
    for param in [0x40u8, 0x41, 0x42] {
        let mut p = vec![1, param, 250];
        p.extend(std::iter::repeat_n(param, 250));
        assert_eq!(run(&mut c, &cmd(0, 2, &p)), [vec![0x40, 2, 2, 0, 0]]);
    }
    let out = run(&mut c, &cmd(0, 3, &[3, 0x40, 0x41, 0x42]));
    let total: usize = out.iter().map(|p| p[2] as usize).sum();
    assert_eq!(total, 2 + 3 * 252);
    assert_eq!(out.len(), 3);
    assert!(out[..2].iter().all(|p| p[0] == 0x50 && p[2] == 255));
    assert_eq!(out[2][0], 0x40);
    // Four values fit in 1024 bytes; a fifth would exceed the control limit.
    for param in [0x43u8, 0x44] {
        let mut p = vec![1, param, 250];
        p.extend(std::iter::repeat_n(0, 250));
        run(&mut c, &cmd(0, 2, &p));
    }
    assert_eq!(run(&mut c, &cmd(0, 3, &[4, 0x40, 0x41, 0x42, 0x43])).len(), 4);
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[5, 0x40, 0x41, 0x42, 0x43, 0x44])),
        [vec![0x40, 3, 1, 10]]
    );
}

#[test]
fn segmented_commands() {
    let mut c = Controller::default();
    init(&mut c);
    // SET_CONFIG in two segments.
    let mut first = cmd(0, 2, &[1, 0x01]);
    first[0] |= 0x10;
    assert!(run(&mut c, &first).is_empty());
    assert_eq!(run(&mut c, &cmd(0, 2, &[1, 0x77])), [vec![0x40, 2, 2, 0, 0]]);
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[1, 0x01])),
        [vec![0x40, 3, 5, 0, 1, 0x01, 1, 0x77]]
    );
    // A different command abandons an unfinished one.
    assert!(run(&mut c, &first).is_empty());
    assert_eq!(
        run(&mut c, &cmd(0, 3, &[1, 0x01])),
        [vec![0x40, 3, 5, 0, 1, 0x01, 1, 0x77]]
    );
    // More than 1024 bytes in total is refused and forgotten.
    let mut segment = vec![0x30, 2, 255];
    segment.extend(std::iter::repeat_n(0, 255));
    for _ in 0..4 {
        assert!(run(&mut c, &segment).is_empty());
    }
    assert_eq!(run(&mut c, &segment), [vec![0x40, 2, 1, 10]]);
    assert_eq!(run(&mut c, &cmd(0, 9, &[0])), [vec![0x40, 9, 1, 0]]);
}

#[test]
fn malformed_packets_are_dropped() {
    let mut c = Controller::default();
    init(&mut c);
    for bad in [
        &[][..],
        &[0x20],
        &[0x20, 0],
        &[0x20, 9, 2, 0],
        &[0x20, 9, 0, 0],
        &[0x40, 0, 0],
        &[0x60, 0, 1, 0],
    ] {
        assert!(run(&mut c, bad).is_empty(), "{bad:?}");
    }
    // The OID's two top bits are ignored.
    assert_eq!(run(&mut c, &[0x20, 0xc9, 1, 0]), [vec![0x40, 9, 1, 0]]);
}

#[test]
fn activation_atqa_by_uid_size() {
    for (uid, atqa) in [
        (&[1, 2, 3, 4][..], 0x04),
        (&[1, 2, 3, 4, 5, 6, 7], 0x44),
        (&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 0x84),
        (&[], 0x04),
    ] {
        let mut c = Controller::default();
        discovering(&mut c);
        c.card(iso_dep(uid));
        let out = c.take_packets();
        let mut tech = vec![atqa, 0, uid.len() as u8];
        tech.extend_from_slice(uid);
        tech.extend_from_slice(&[1, 0x20]);
        let mut message = vec![1, 2, 4, 0, 255, 1, tech.len() as u8];
        message.extend_from_slice(&tech);
        message.extend_from_slice(&[0, 0, 0, 1, 0]);
        let mut expected = vec![0x61, 5, message.len() as u8];
        expected.extend_from_slice(&message);
        assert_eq!(out, [expected]);
    }
}

#[test]
fn type2_activation_needs_nfc_a() {
    let mut c = Controller::default();
    init(&mut c);
    run(&mut c, &cmd(1, 0, &[0]));
    c.card(Some(Tag {
        protocol: Protocol::Type2,
        uid: vec![4, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
    }));
    assert!(c.take_packets().is_empty()); // not discovering yet
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 1, 1])), [vec![0x41, 3, 1, 0]]); // NFC-B only
    assert_eq!(run(&mut c, &cmd(1, 6, &[0])), [vec![0x41, 6, 1, 0]]);
    let out = run(&mut c, &cmd(1, 3, &[2, 0, 1, 1, 1]));
    assert_eq!(out[0], [0x41, 3, 1, 0]);
    assert_eq!(
        out[1],
        [0x61, 5, 23, 1, 1, 2, 0, 255, 1, 12, 0x44, 0, 7, 4, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 1, 0, 0, 0, 0, 0]
    );
    // Type 2 with a non-Frame interface mapping is not supported.
    assert_eq!(run(&mut c, &cmd(1, 0, &[1, 2, 1, 2])), [vec![0x41, 0, 1, 11]]);
    // A listen-only mapping entry is ignored.
    assert_eq!(run(&mut c, &cmd(1, 0, &[1, 2, 2, 2])), [vec![0x41, 0, 1, 0]]);
    assert_eq!(run(&mut c, &cmd(1, 0, &[1, 2])), [vec![0x41, 0, 1, 5]]);
}

#[test]
fn iso_dep_needs_mapping_and_uses_nfc_b_when_only_b() {
    let mut c = Controller::default();
    init(&mut c);
    run(&mut c, &cmd(1, 3, &[1, 0, 1]));
    c.card(iso_dep(&[1, 2, 3, 4]));
    assert!(c.take_packets().is_empty()); // ISO-DEP not mapped
    run(&mut c, &cmd(1, 6, &[0]));
    run(&mut c, &cmd(1, 0, &ISO_DEP_MAP));
    let out = run(&mut c, &cmd(1, 3, &[1, 1, 1]));
    let tech = [12, 0x50, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0x81, 0x81];
    let mut message = vec![1, 2, 4, 1, 255, 1, 13];
    message.extend_from_slice(&tech);
    message.extend_from_slice(&[1, 0, 0, 2, 1, 0]);
    let mut expected = vec![0x61, 5, message.len() as u8];
    expected.extend_from_slice(&message);
    assert_eq!(out, [vec![0x41, 3, 1, 0], expected]);
    // Without a four-byte PUPI the SENSB_RES keeps zeros.
    c.card(iso_dep(&[1, 2, 3, 4, 5, 6, 7]));
    let out = c.take_packets();
    assert_eq!(out[0], [0x61, 6, 2, 3, 2]);
    assert_eq!(&out[1][10..16], &[12, 0x50, 0, 0, 0, 0]);
}

#[test]
fn discover_is_rejected_unless_idle() {
    let mut c = Controller::default();
    discovering(&mut c);
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 0, 1])), [vec![0x41, 3, 1, 1]]);
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 0])), [vec![0x41, 3, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(1, 1, &[0, 0])), [vec![0x41, 1, 1, 0]]);
    assert_eq!(run(&mut c, &cmd(1, 1, &[0, 1])), [vec![0x41, 1, 1, 11]]);
    assert_eq!(
        run(&mut c, &cmd(1, 2, &[])),
        [vec![0x41, 2, 1, 0], vec![0x61, 2, 2, 0, 0]]
    );
}

#[test]
fn removal_arrival_and_deactivation() {
    let mut c = Controller::default();
    discovering(&mut c);
    c.card(iso_dep(&[1, 2, 3, 4]));
    assert_eq!(c.take_packets()[0][..2], [0x61, 5]);
    // Removal while active: RF link loss, back to discovery.
    c.card(None);
    assert_eq!(c.take_packets(), [vec![0x61, 6, 2, 3, 2]]);
    c.card(None);
    assert!(c.take_packets().is_empty());
    c.card(iso_dep(&[1, 2, 3, 4]));
    assert_eq!(c.take_packets()[0][..2], [0x61, 5]);
    // Sleep, then select the same endpoint again.
    assert_eq!(
        run(&mut c, &cmd(1, 6, &[1])),
        [vec![0x41, 6, 1, 0], vec![0x61, 6, 2, 1, 0]]
    );
    assert_eq!(run(&mut c, &cmd(1, 6, &[1])), [vec![0x41, 6, 1, 1]]); // not active
    assert_eq!(run(&mut c, &cmd(1, 4, &[1, 2, 2])), [vec![0x41, 4, 1, 1]]); // wrong protocol
    assert_eq!(run(&mut c, &cmd(1, 4, &[1, 4])), [vec![0x41, 4, 1, 5]]);
    let out = run(&mut c, &cmd(1, 4, &[1, 4, 2]));
    assert_eq!(
        (out[0].clone(), out[1][..2].to_vec()),
        (vec![0x41, 4, 1, 0], vec![0x61, 5])
    );
    // Deselect to discovery: no instant reselection of the same card.
    assert_eq!(
        run(&mut c, &cmd(1, 6, &[3])),
        [vec![0x41, 6, 1, 0], vec![0x61, 6, 2, 3, 0]]
    );
    assert!(c.take_packets().is_empty());
    assert_eq!(run(&mut c, &cmd(1, 4, &[1, 4, 2])), [vec![0x41, 4, 1, 1]]);
    // A fresh observation of the card ends the wait.
    c.card(iso_dep(&[1, 2, 3, 4]));
    assert_eq!(c.take_packets()[0][..2], [0x61, 5]);
    assert_eq!(run(&mut c, &cmd(1, 6, &[4])), [vec![0x41, 6, 1, 5]]);
    assert_eq!(
        run(&mut c, &cmd(1, 6, &[0])),
        [vec![0x41, 6, 1, 0], vec![0x61, 6, 2, 0, 0]]
    );
    // Idle: removal reports nothing, deactivate to idle reports no notification.
    c.card(None);
    assert!(c.take_packets().is_empty());
    assert_eq!(run(&mut c, &cmd(1, 6, &[0])), [vec![0x41, 6, 1, 0]]);
}

#[test]
fn presence_check() {
    let mut c = Controller::default();
    discovering(&mut c);
    assert_eq!(run(&mut c, &cmd(1, 16, &[])), [vec![0x41, 16, 1, 1]]);
    c.card(iso_dep(&[1, 2, 3, 4]));
    c.take_packets();
    assert_eq!(run(&mut c, &cmd(1, 16, &[0])), [vec![0x41, 16, 1, 5]]);
    assert_eq!(
        run(&mut c, &cmd(1, 16, &[])),
        [vec![0x41, 16, 1, 0], vec![0x61, 16, 1, 0]]
    );
}

#[test]
fn iso_dep_data_exchange() {
    let (card, log) = scripted(|apdu| match apdu[1] {
        0xa4 => Some(vec![0x90, 0]),
        0xb0 => Some(vec![7; 258]),
        _ => None,
    });
    let mut c = Controller::new(card);
    // Data before activation is refused.
    assert_eq!(run(&mut c, &data(0, &[0, 0xa4, 4, 0])), [vec![0x60, 8, 2, 1, 0]]);
    discovering(&mut c);
    c.card(iso_dep(&[1, 2, 3, 4]));
    c.take_packets();
    assert_eq!(
        run(&mut c, &data(0, &[0, 0xa4, 4, 0])),
        [CREDIT.to_vec(), vec![0, 0, 2, 0x90, 0]]
    );
    // A 258-byte response leaves in two segments.
    let out = run(&mut c, &data(0, &[0, 0xb0, 0, 0, 0]));
    assert_eq!(out.len(), 3);
    assert_eq!((out[1][0], out[1][2], out[2][0], out[2][2]), (0x10, 255, 0, 3));
    // Class FF stays away from the reader; short APDUs and card failures are RF errors.
    assert_eq!(run(&mut c, &data(0, &[0xff, 0xca, 0, 0, 0]))[1], [0, 0, 2, 0x6e, 0]);
    assert_eq!(run(&mut c, &data(0, &[0, 0xa4, 4]))[1], [0x60, 8, 2, 0xb0, 0]);
    assert_eq!(run(&mut c, &data(0, &[0, 0x20, 0, 0x80]))[1], [0x60, 8, 2, 0xb0, 0]);
    assert_eq!(run(&mut c, &data(0, &[]))[1], [0x60, 8, 2, 0xb0, 0]);
    assert_eq!(log.borrow().len(), 3);
    // Wrong connection id.
    assert_eq!(run(&mut c, &data(1, &[0, 0xa4, 4, 0])), [vec![0x60, 8, 2, 1, 1]]);
    // Without card access every APDU is an RF error.
    let mut idle = Controller::new(NoTransmit);
    discovering(&mut idle);
    idle.card(iso_dep(&[1, 2, 3, 4]));
    idle.take_packets();
    assert_eq!(run(&mut idle, &data(0, &[0, 0xa4, 4, 0]))[1], [0x60, 8, 2, 0xb0, 0]);
}

#[test]
fn segmented_and_oversized_data() {
    let (card, log) = scripted(|_| Some(vec![0x90, 0]));
    let mut c = Controller::new(card);
    discovering(&mut c);
    c.card(iso_dep(&[1, 2, 3, 4]));
    c.take_packets();
    let mut first = data(0, &[0, 0xa4]);
    first[0] |= 0x10;
    assert_eq!(run(&mut c, &first), [CREDIT.to_vec()]); // every fragment returns its credit
    assert_eq!(
        run(&mut c, &data(0, &[4, 0])),
        [CREDIT.to_vec(), vec![0, 0, 2, 0x90, 0]]
    );
    assert_eq!(log.borrow().last().unwrap(), &vec![0, 0xa4, 4, 0]);
    // 261 bytes is the most; one more is discarded up to the last segment, then reported.
    let mut big = data(0, &[0; 255]);
    big[0] |= 0x10;
    assert_eq!(run(&mut c, &big), [CREDIT.to_vec()]);
    assert_eq!(run(&mut c, &data(0, &[0; MAX_APDU - 255])).len(), 2);
    assert_eq!(run(&mut c, &big), [CREDIT.to_vec()]);
    let mut over = data(0, &[0; MAX_APDU - 254]);
    over[0] |= 0x10;
    assert_eq!(run(&mut c, &over), [CREDIT.to_vec()]);
    assert_eq!(run(&mut c, &big), [CREDIT.to_vec()]); // still discarding
    assert_eq!(
        run(&mut c, &data(0, &[1, 2, 3, 4])),
        [CREDIT.to_vec(), vec![0x60, 8, 2, 10, 0]]
    );
    let calls = log.borrow().len();
    assert_eq!(run(&mut c, &data(0, &[0, 0xa4, 4, 0]))[1], [0, 0, 2, 0x90, 0]);
    assert_eq!(log.borrow().len(), calls + 1);
    // A single oversized final segment is reported at once.
    assert_eq!(run(&mut c, &big), [CREDIT.to_vec()]);
    assert_eq!(
        run(&mut c, &data(0, &[0; 7])),
        [CREDIT.to_vec(), vec![0x60, 8, 2, 10, 0]]
    );
    // Link loss drops a partial message.
    run(&mut c, &first);
    c.card(None);
    c.card(iso_dep(&[1, 2, 3, 4]));
    c.take_packets();
    assert_eq!(run(&mut c, &data(0, &[0, 0xa4, 4, 0]))[1], [0, 0, 2, 0x90, 0]);
    assert_eq!(log.borrow().last().unwrap(), &vec![0, 0xa4, 4, 0]);
}

#[test]
fn type2_read_and_write_translation() {
    let (card, log) = scripted(|apdu| match (apdu[1], apdu[3]) {
        (0xb0, 4) => {
            let mut r: Vec<u8> = (0..16).collect();
            r.extend_from_slice(&[0x90, 0]);
            Some(r)
        }
        (0xb0, 5) => Some(vec![0x63, 0]),
        (0xd6, 6) => Some(vec![0x90, 0]),
        _ => None,
    });
    let mut c = Controller::new(card);
    init(&mut c);
    run(&mut c, &cmd(1, 3, &[1, 0, 1]));
    c.card(Some(Tag {
        protocol: Protocol::Type2,
        uid: vec![4, 1, 2, 3, 4, 5, 6],
    }));
    c.take_packets();
    let mut expected = vec![0, 0, 17];
    expected.extend(0..16u8);
    expected.push(0);
    assert_eq!(run(&mut c, &data(0, &[0x30, 4])), [CREDIT.to_vec(), expected]);
    assert_eq!(run(&mut c, &data(0, &[0x30, 5]))[1], [0, 0, 2, 0, 0x14]); // NAK
    assert_eq!(run(&mut c, &data(0, &[0xa2, 6, 1, 2, 3, 4]))[1], [0, 0, 2, 0x0a, 0x14]); // ACK
    assert_eq!(run(&mut c, &data(0, &[0xa2, 7, 1, 2, 3, 4]))[1], [0, 0, 2, 0, 0x14]);
    // Anything else (GET_VERSION, READ_SIG, malformed READ) is a NAK without card access.
    for request in [&[0x60][..], &[0x3c, 0], &[0x30], &[0x30, 4, 0], &[0xa2, 6, 1, 2, 3]] {
        assert_eq!(run(&mut c, &data(0, request))[1], [0, 0, 2, 0, 0x14], "{request:?}");
    }
    assert_eq!(
        *log.borrow(),
        [
            vec![0xff, 0xb0, 0, 4, 16],
            vec![0xff, 0xb0, 0, 5, 16],
            vec![0xff, 0xd6, 0, 6, 4, 1, 2, 3, 4],
            vec![0xff, 0xd6, 0, 7, 4, 1, 2, 3, 4]
        ]
    );
}

#[test]
fn loopback_connection() {
    let mut c = Controller::default();
    init(&mut c);
    assert_eq!(run(&mut c, &data(2, &[1])), [vec![0x60, 8, 2, 1, 2]]);
    assert_eq!(run(&mut c, &cmd(0, 4, &[1])), [vec![0x40, 4, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 4, &[2, 0])), [vec![0x40, 4, 1, 11]]);
    assert_eq!(run(&mut c, &cmd(0, 4, &[1, 1])), [vec![0x40, 4, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 4, &[1, 0])), [vec![0x40, 4, 4, 0, 255, 1, 2]]);
    assert_eq!(run(&mut c, &cmd(0, 4, &[1, 0])), [vec![0x40, 4, 1, 1]]);
    assert_eq!(
        run(&mut c, &data(2, &[1, 2, 3])),
        [vec![0x60, 6, 3, 1, 2, 1], vec![2, 0, 3, 1, 2, 3]]
    );
    assert_eq!(run(&mut c, &data(2, &[])), [vec![0x60, 6, 3, 1, 2, 1], vec![2, 0, 0]]);
    assert_eq!(run(&mut c, &cmd(0, 5, &[0])), [vec![0x40, 5, 1, 9]]);
    assert_eq!(run(&mut c, &cmd(0, 5, &[])), [vec![0x40, 5, 1, 5]]);
    assert_eq!(run(&mut c, &cmd(0, 5, &[2])), [vec![0x40, 5, 1, 0]]);
    assert_eq!(run(&mut c, &cmd(0, 5, &[2])), [vec![0x40, 5, 1, 9]]);
}

#[test]
fn sync_packets_and_replay() {
    let mut c = Controller::default();
    assert!(c.sync_packets().is_empty());
    init(&mut c);
    assert_eq!(
        c.sync_packets(),
        [vec![0x20, 0, 1, 1], vec![0x20, 1, 2, 0, 0], vec![0x21, 0, 1, 0]]
    );
    run(&mut c, &cmd(0, 2, &[2, 0x01, 1, 0x55, 0x00, 2, 0xe8, 0x03]));
    run(&mut c, &cmd(1, 0, &ISO_DEP_MAP));
    run(&mut c, &cmd(0, 4, &[1, 0]));
    run(&mut c, &cmd(1, 3, &[2, 0, 1, 1, 1]));
    let sync = c.sync_packets();
    assert_eq!(
        sync,
        [
            vec![0x20, 0, 1, 1],
            vec![0x20, 1, 2, 0, 0],
            vec![0x20, 2, 8, 2, 0x00, 2, 0xe8, 0x03, 0x01, 1, 0x55],
            vec![0x21, 0, 4, 1, 4, 1, 2],
            vec![0x20, 4, 2, 1, 0],
            vec![0x21, 3, 5, 2, 0, 1, 1, 1]
        ]
    );
    // A fresh host controller replaying these answers exactly what the HAL expects.
    let mut host = Controller::default();
    let mut replay = SyncReplay::new(&sync);
    for packet in &sync {
        for answer in run(&mut host, packet) {
            assert_eq!(replay.accept(&answer), Ok(true));
        }
    }
    assert!(!replay.pending());
    assert_eq!(replay.accept(&[0x61, 5, 1, 0]), Ok(false));
    assert_eq!(host.sync_packets(), sync);
    // A failed response or an unexpected packet ends the replay.
    let mut replay = SyncReplay::new(&sync);
    assert_eq!(replay.accept(&[0x40, 0, 1, 1]), Err(ReplayMismatch));
    let mut replay = SyncReplay::new(&sync);
    assert_eq!(replay.accept(&[0x40, 0, 0]), Err(ReplayMismatch));
    assert_eq!(replay.accept(&[0x41, 0, 1, 0]), Err(ReplayMismatch));
    // Not discovering: no discovery command; deactivated loopback is not replayed.
    run(&mut c, &cmd(1, 6, &[0]));
    run(&mut c, &cmd(0, 5, &[2]));
    assert_eq!(c.sync_packets().len(), 4);
}

#[test]
fn sync_config_is_bounded() {
    let mut c = Controller::default();
    init(&mut c);
    for param in 0x40u8..0x45 {
        let mut p = vec![1, param, 250];
        p.extend(std::iter::repeat_n(param, 250));
        run(&mut c, &cmd(0, 2, &p));
    }
    let sync = c.sync_packets();
    let config: Vec<&Vec<u8>> = sync.iter().filter(|p| p[0] & 0xef == 0x20 && p[1] == 2).collect();
    // Two SET_CONFIG messages (4 values, then 1), each at most 1024 bytes, segmented by 255.
    let mut messages = Vec::new();
    let mut current = Vec::new();
    for p in &config {
        current.extend_from_slice(&p[3..]);
        if p[0] & 0x10 == 0 {
            messages.push(std::mem::take(&mut current));
        }
    }
    assert_eq!(
        messages.iter().map(|m| (m[0], m.len())).collect::<Vec<_>>(),
        [(4, 1 + 4 * 252), (1, 1 + 252)]
    );
    let mut host = Controller::default();
    for packet in &sync {
        host.packet(packet);
    }
    let answers = host.take_packets();
    assert!(answers.iter().filter(|p| p[0] == 0x40 && p[1] == 2).all(|p| p[3] == 0));
}

#[test]
fn observe_rf_mirrors_host_state() {
    let mut c = Controller::default();
    discovering(&mut c);
    c.observe_rf(&[0x61, 5, 1, 1]);
    // Active: a local removal now reports link loss.
    c.card(None);
    assert_eq!(c.take_packets(), [vec![0x61, 6, 2, 3, 2]]);
    c.observe_rf(&[0x61, 6, 2, 0, 0]);
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 0, 1])), [vec![0x41, 3, 1, 0]]); // idle again
    c.observe_rf(&[0x61, 6, 2, 1, 0]);
    c.card(None);
    assert_eq!(c.take_packets(), [vec![0x61, 6, 2, 3, 2]]); // sleeping counts too
                                                            // Short or non-RF packets are ignored.
    c.observe_rf(&[0x61, 6, 1]);
    c.observe_rf(&[0x41, 6, 1, 0]);
    c.observe_rf(&[0x60, 5, 1, 0]);
    assert_eq!(run(&mut c, &cmd(1, 3, &[1, 0, 1])), [vec![0x41, 3, 1, 1]]); // still discovering
}
