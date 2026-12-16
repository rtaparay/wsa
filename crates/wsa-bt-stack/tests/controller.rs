// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The controller driven like Android's stack drives it: the HCI initialization sequence over
//! H4, LE scanning and connections, ACL credits and fragmentation, classic inquiry,
//! connections and security commands, against a recording fake backend.

mod common;

use common::*;
use wsa_bt_stack::crypto::security_e;
use wsa_bt_stack::h4::{H4Reader, frame};
use wsa_bt_stack::hci::{self, Acl, PacketType};
use wsa_bt_stack::inquiry::DiscoveredDevice;
use wsa_bt_stack::le_link::LinkAddresses;
use wsa_bt_stack::scanner::Advertisement;
use wsa_bt_stack::{ConnectResult, SecurityCommand, Transport};

const PEER: u64 = 0xC0FF_EE12_3456;

/// Little-endian bytes of a value written most significant byte first.
fn msb(hex: &str) -> Vec<u8> {
    let mut v: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    v.reverse();
    v
}

#[test]
fn android_init_sequence_over_h4() {
    let mut c = controller();
    c.backend_mut().audio = vec![0xAABB_CCDD_EEFF];
    // What Android's stack sends when Bluetooth turns on, as one H4 stream.
    let commands: Vec<Vec<u8>> = vec![
        command(0x0C03, &[]),                                               // Reset
        command(0x1001, &[]),                                               // Read Local Version Information
        command(0x1002, &[]),                                               // Read Local Supported Commands
        command(0x1003, &[]),                                               // Read Local Supported Features
        command(0x1004, &[1]),                                              // Read Local Extended Features page 1
        command(0x1004, &[2]),                                              // ... page 2
        command(0x0C56, &[1]),                                              // Write Simple Pairing Mode
        command(0x0C6D, &[1, 0]),                                           // Write LE Host Support
        command(0x1005, &[]),                                               // Read Buffer Size
        command(0x2002, &[]),                                               // LE Read Buffer Size
        command(0x1009, &[]),                                               // Read BD_ADDR
        command(0x0C01, &[0xFF, 0xFF, 0xFB, 0xFF, 0x07, 0xF8, 0xBF, 0x3D]), // Set Event Mask
        command(0x2001, &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]),             // LE Set Event Mask
        command(0x2003, &[]),                                               // LE Read Local Supported Features
        command(0x201C, &[]),                                               // LE Read Supported States
        command(0x200F, &[]),                                               // LE Read Filter Accept List Size
        command(0xFD53, &[]),                                               // LE Get Vendor Capabilities
        command(0x202F, &[]),                                               // LE Read Maximum Data Length
        command(0x0C14, &[]),                                               // Read Local Name
        command(0x0C23, &[]),                                               // Read Class of Device
        command(0x0C45, &[2]),                                              // Write Inquiry Mode
        command(0x0C44, &[]),                                               // Read Inquiry Mode
        command(0x2018, &[]),                                               // LE Rand
    ];
    let stream: Vec<u8> = commands.iter().flat_map(|p| frame(PacketType::Command, p)).collect();
    let mut reader = H4Reader::new();
    for chunk in stream.chunks(7) {
        reader
            .feed(chunk, |kind, packet| {
                assert_eq!(kind, PacketType::Command);
                c.on_command(packet);
            })
            .unwrap();
    }
    let events = events(&mut c);
    let mut presence = b"WSAC".to_vec();
    presence.extend_from_slice(&[1, 1]);
    presence.extend(le(0xAABB_CCDD_EEFF, 6));
    let mut local_name = b"Android".to_vec();
    local_name.resize(248, 0);
    let expected = vec![
        command_complete(0x0C03, 0, &[]),
        (0xFF, presence),
        command_complete(0x1001, 0, &[0x08, 0x01, 0x00, 0x08, 0xFF, 0xFF, 0x01, 0x00]),
        command_complete(0x1002, 0, c.supported_commands()),
        command_complete(0x1003, 0, &le(0x875b_1fd8_7e8f_ffff, 8)),
        command_complete(0x1004, 0, &[1, 2, 0x0F, 0, 0, 0, 0, 0, 0, 0]),
        command_complete(0x1004, 0, &[2, 2, 0x00, 0x03, 0, 0, 0, 0, 0, 0]),
        command_complete(0x0C56, 0, &[]),
        command_complete(0x0C6D, 0, &[]),
        command_complete(0x1005, 0, &[0xFD, 0x03, 64, 8, 0, 8, 0]),
        command_complete(0x2002, 0, &[0xFB, 0x00, 8]),
        command_complete(0x1009, 0, &le(ADAPTER, 6)),
        command_complete(0x0C01, 0, &[]),
        command_complete(0x2001, 0, &[]),
        command_complete(0x2003, 0, &le(0x1F, 8)),
        command_complete(0x201C, 0, &le(0x3ff_ffff_ffff, 8)),
        command_complete(0x200F, 0, &[16]),
        command_complete(0xFD53, hci::UNKNOWN_COMMAND, &[]),
        command_complete(0x202F, hci::UNKNOWN_COMMAND, &[]),
        command_complete(0x0C14, 0, &local_name),
        command_complete(0x0C23, 0, &[0x0C, 0x01, 0x0C]),
        command_complete(0x0C45, 0, &[]),
        command_complete(0x0C44, 0, &[2]),
        command_complete(0x2018, 0, &[0, 1, 2, 3, 4, 5, 6, 7]),
    ];
    assert_eq!(events, expected);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::StopScan]); // the reset
}

#[test]
fn supported_commands_mask_matches_the_handlers() {
    let mask = *controller().supported_commands();
    let bit = |opcode: u16| {
        let info = hci::find_opcode(opcode).unwrap();
        mask[usize::from(info.octet)] & (1 << info.bit) != 0
    };
    assert!(bit(0x0C03) && bit(0x0401) && bit(0x2017) && bit(0x200D) && bit(0x1405) && bit(0x0405));
    assert!(!bit(0x0403) && !bit(0x2036) && !bit(0x202F));
    // Every opcode the table knows: in the mask exactly when the controller handles it.
    for info in hci::all_opcodes() {
        let mut c = controller();
        let answers = run(&mut c, info.opcode, &[]);
        let unknown = answers.iter().any(|(code, p)| {
            (*code == 0x0E && p.len() >= 4 && p[3] == hci::UNKNOWN_COMMAND)
                || (*code == 0x0F && p[0] == hci::UNKNOWN_COMMAND)
        });
        assert_eq!(unknown, !bit(info.opcode), "0x{:04X} {}", info.opcode, info.name);
        assert!(!answers.is_empty(), "0x{:04X} answered", info.opcode);
    }
}

#[test]
fn unknown_and_malformed_commands() {
    let mut c = controller();
    // Link control commands outside the "cancel and reply" list, and some LE ones, get Command
    // Status; everything else Command Complete.
    assert_eq!(
        run(&mut c, 0x0403, &[]),
        vec![command_status(0x0403, hci::UNKNOWN_COMMAND)]
    );
    assert_eq!(
        run(&mut c, 0x0404, &[]),
        vec![command_complete(0x0404, hci::UNKNOWN_COMMAND, &[])]
    );
    assert_eq!(
        run(&mut c, 0x2025, &[]),
        vec![command_status(0x2025, hci::UNKNOWN_COMMAND)]
    );
    assert_eq!(
        run(&mut c, 0xFC01, &[1, 2]),
        vec![command_complete(0xFC01, hci::UNKNOWN_COMMAND, &[])]
    );
    // Truncated parameters: table handlers answer Command Complete, connection commands Command
    // Status, both with "invalid parameters" and nothing else.
    assert_eq!(
        run(&mut c, 0x200C, &[1]),
        vec![command_complete(0x200C, hci::INVALID_PARAMETERS, &[])]
    );
    assert_eq!(
        run(&mut c, 0x2017, &[0; 31]),
        vec![command_complete(0x2017, hci::INVALID_PARAMETERS, &[])]
    );
    assert_eq!(
        run(&mut c, 0x0406, &[0x40]),
        vec![command_status(0x0406, hci::INVALID_PARAMETERS)]
    );
    assert_eq!(
        run(&mut c, 0x200D, &[0; 20]),
        vec![command_status(0x200D, hci::INVALID_PARAMETERS)]
    );
    assert_eq!(
        run(&mut c, 0x040D, &[0; 22]),
        vec![command_status(0x040D, hci::INVALID_PARAMETERS)]
    );
    assert_eq!(
        run(&mut c, 0x0C45, &[3]),
        vec![command_complete(0x0C45, hci::INVALID_PARAMETERS, &[])]
    );
    // Packets shorter than a command header are ignored; a length field beyond the packet is cut.
    c.on_command(&[0x03, 0x0C]);
    assert!(events(&mut c).is_empty());
    c.on_command(&[0x04, 0x10, 0xFF, 0x01]);
    assert_eq!(
        events(&mut c),
        vec![command_complete(0x1004, 0, &[1, 2, 0x0F, 0, 0, 0, 0, 0, 0, 0])]
    );
    // No randomness: hardware failure.
    c.backend_mut().rng.fail = true;
    assert_eq!(
        run(&mut c, 0x2018, &[]),
        vec![command_complete(0x2018, hci::HARDWARE_FAILURE, &[])]
    );
    assert!(c.backend().log.iter().any(|l| l.contains("unsupported command 0x0403")));
}

#[test]
fn le_encrypt_test_vector() {
    let mut c = controller();
    // FIPS-197 C.1 as HCI carries it: key and plaintext least significant octet first.
    let mut params = msb("000102030405060708090a0b0c0d0e0f");
    params.extend(msb("00112233445566778899aabbccddeeff"));
    assert_eq!(
        complete(&mut c, 0x2017, &params),
        msb("69c4e0d86a7b0430d8cdb78070b4c55a")
    );
    // Core Vol 6 Part C 1 (session key from LTK and SKD).
    let mut params = msb("4c68384139f574d836bcf34e9dfb01bf");
    params.extend(msb("0213243546576879acbdcedfe0f10213"));
    assert_eq!(
        complete(&mut c, 0x2017, &params),
        msb("99ad1b5226a37e3e058e3b8e27c2c666")
    );
    let key: [u8; 16] = core::array::from_fn(|i| i as u8);
    assert_eq!(
        security_e(&key, &[0; 16]).to_vec(),
        complete(&mut c, 0x2017, &[key.to_vec(), vec![0; 16]].concat())
    );
}

#[test]
fn local_name_and_accept_list() {
    let mut c = controller();
    let mut name = b"Pixel".to_vec();
    name.resize(248, 0);
    complete(&mut c, 0x0C13, &name);
    let read = complete(&mut c, 0x0C14, &[]);
    assert_eq!(&read[..6], b"Pixel\0");
    assert_eq!(read.len(), 248);
    for i in 0..16u64 {
        complete(&mut c, 0x2011, &[[0].as_slice(), &le(0x1000 + i, 6)].concat());
    }
    complete(&mut c, 0x2011, &[[0].as_slice(), &le(0x1000, 6)].concat()); // already listed
    complete(&mut c, 0x2011, &[[0xFF].as_slice(), &le(0, 6)].concat()); // anonymous: ignored
    assert_eq!(
        run(&mut c, 0x2011, &[[1].as_slice(), &le(0x2000, 6)].concat()),
        vec![command_complete(0x2011, hci::MEMORY_CAPACITY_EXCEEDED, &[])]
    );
    complete(&mut c, 0x2012, &[[0].as_slice(), &le(0x1000, 6)].concat());
    complete(&mut c, 0x2011, &[[1].as_slice(), &le(0x2000, 6)].concat());
    complete(&mut c, 0x2010, &[]);
    complete(&mut c, 0x2011, &[[1].as_slice(), &le(0x2000, 6)].concat());
}

fn advertisement(address: u64, event_type: u8, data: &[u8]) -> Advertisement {
    Advertisement {
        address,
        random_address: true,
        event_type,
        rssi: -50,
        data: data.to_vec(),
    }
}

fn report(a: &Advertisement) -> (u8, Vec<u8>) {
    let mut p = vec![0x02, 1, a.event_type, u8::from(a.random_address)];
    p.extend(le(a.address, 6));
    p.push(a.data.len() as u8);
    p.extend_from_slice(&a.data);
    p.push(a.rssi as u8);
    (0x3E, p)
}

#[test]
fn scanning_reports_and_duplicate_filter() {
    let mut c = controller();
    let adv = advertisement(PEER, hci::ADV_IND, &[2, 1, 6, 5, 0x09, b'S', b'c', b'a', b'l']);
    c.on_advertisement(&adv);
    assert!(events(&mut c).is_empty()); // not scanning
    complete(&mut c, 0x200B, &[0x00, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00]); // passive
    complete(&mut c, 0x200C, &[1, 1]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::StartScan(false)]);
    c.on_advertisement(&adv);
    c.on_advertisement(&adv); // duplicate
    c.on_advertisement(&advertisement(PEER, hci::SCAN_RSP, &[2, 0x0A, 0])); // passive: no scan responses
    let changed = advertisement(PEER, hci::ADV_IND, &[2, 1, 4]);
    c.on_advertisement(&changed);
    c.on_advertisement(&advertisement(PEER, hci::ADV_IND, &[0; 32])); // not a legacy report
    assert_eq!(events(&mut c), vec![report(&adv), report(&changed)]);
    // Active scanning without the filter.
    complete(&mut c, 0x200B, &[0x01, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00]);
    complete(&mut c, 0x200C, &[1, 0]);
    let rsp = advertisement(PEER, hci::SCAN_RSP, &[]);
    c.on_advertisement(&rsp);
    c.on_advertisement(&rsp);
    assert_eq!(events(&mut c), vec![report(&rsp), report(&rsp)]);
    complete(&mut c, 0x200C, &[0, 0]);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::StartScan(true), Call::StopScan]
    );
    // The advertised name answers a Remote Name Request.
    let answers = run(&mut c, 0x0419, &[le(PEER, 6), vec![1, 0, 0, 0]].concat());
    assert_eq!(answers[0], command_status(0x0419, 0));
    assert_eq!(answers[1], (0x3D, [le(PEER, 6), le(1, 8)].concat()));
    assert_eq!(answers[2].0, 0x07);
    assert_eq!(
        &answers[2].1[..11],
        &[[0].as_slice(), &le(PEER, 6), b"Scal"].concat()[..]
    );
    assert_eq!(answers[2].1.len(), 255);
}

fn le_create_connection(filter: u8, scan_interval: u16, peer_type: u8, peer: u64, own_type: u8) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend(scan_interval.to_le_bytes());
    p.extend(0x0030u16.to_le_bytes());
    p.push(filter);
    p.push(peer_type);
    p.extend(le(peer, 6));
    p.push(own_type);
    p.extend(0x0018u16.to_le_bytes()); // interval min
    p.extend(0x0028u16.to_le_bytes()); // interval max
    p.extend(0u16.to_le_bytes()); // latency
    p.extend(0x01F4u16.to_le_bytes()); // timeout
    p.extend([0, 0, 0, 0]);
    p
}

fn connection_complete(status: u8, handle: u16, peer_type: u8, peer: u64, connected: bool) -> (u8, Vec<u8>) {
    let mut p = vec![0x01, status];
    p.extend(handle.to_le_bytes());
    p.push(0);
    p.push(peer_type);
    p.extend(le(peer, 6));
    if connected {
        p.extend([0x18, 0x00, 0x00, 0x00, 0xF4, 0x01]);
    } else {
        p.extend([0; 6]);
    }
    p.push(0);
    (0x3E, p)
}

/// An LE link with handle 0x0040 to PEER.
fn connected_le() -> wsa_bt_stack::Controller<FakeBackend> {
    let mut c = controller();
    complete(&mut c, 0x2005, &le(0xC1C2_C3C4_C5C6, 6));
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(0, 0x60, 1, PEER, 1)),
        vec![command_status(0x200D, 0)]
    );
    let addresses = LinkAddresses {
        own: 0xC1C2_C3C4_C5C6,
        own_random: true,
        peer: PEER,
        peer_random: true,
    };
    assert_eq!(c.backend_mut().take_calls(), vec![Call::LeConnect(0x0040, addresses)]);
    c.on_le_connect_result(0x0040, ConnectResult::Connected);
    assert_eq!(events(&mut c), vec![connection_complete(0, 0x0040, 1, PEER, true)]);
    assert!(c.has_link(0x0040));
    c
}

#[test]
fn le_connection_lifecycle() {
    let mut c = connected_le();
    // A second connection while one is in progress is refused; this one is done.
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, 0x1234, 0)),
        vec![command_status(0x200D, 0)]
    );
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, 0x5678, 0)),
        vec![command_status(0x200D, 0x0C)]
    );
    let calls = c.backend_mut().take_calls();
    assert_eq!(
        calls,
        vec![Call::LeConnect(
            0x0041,
            LinkAddresses {
                own: ADAPTER,
                own_random: false,
                peer: 0x1234,
                peer_random: false
            }
        )]
    );
    c.on_le_connect_result(0x0041, ConnectResult::Failed(hci::CONNECTION_FAILED_TO_BE_ESTABLISHED));
    assert_eq!(events(&mut c), vec![connection_complete(0x3E, 0, 0, 0x1234, false)]);

    // Per-link commands.
    assert_eq!(
        run(&mut c, 0x2016, &[0x40, 0x00]),
        vec![
            command_status(0x2016, 0),
            (0x3E, [vec![0x04, 0, 0x40, 0], le(0x1F, 8)].concat())
        ]
    );
    assert_eq!(
        run(&mut c, 0x041D, &[0x40, 0x00]),
        vec![
            command_status(0x041D, 0),
            (0x0C, vec![0, 0x40, 0, 0x08, 0xFF, 0xFF, 0, 0])
        ]
    );
    assert_eq!(
        run(&mut c, 0x2019, &[0x40, 0x00]),
        vec![command_status(0x2019, 0), (0x08, vec![0, 0x40, 0, 1])]
    );
    assert_eq!(c.backend_mut().take_calls(), vec![Call::LeEncrypted(0x40)]);
    let update = [0x40, 0x00, 0x06, 0x00, 0x0C, 0x00, 0x00, 0x00, 0xC8, 0x00];
    assert_eq!(
        run(&mut c, 0x2013, &update),
        vec![
            command_status(0x2013, 0),
            (0x3E, vec![0x03, 0, 0x40, 0, 0x0C, 0, 0, 0, 0xC8, 0])
        ]
    );
    assert_eq!(complete(&mut c, 0x1405, &[0x40, 0x00]), vec![0x40, 0x00, (-60i8) as u8]);
    c.on_advertisement(&advertisement(PEER, 0, &[]));
    assert_eq!(complete(&mut c, 0x1405, &[0x40, 0x00]), vec![0x40, 0x00, (-50i8) as u8]);
    assert_eq!(
        run(&mut c, 0x1405, &[0x41, 0x00]),
        vec![command_complete(0x1405, 0x02, &[])]
    );
    assert_eq!(run(&mut c, 0x2016, &[0x41, 0x00]), vec![command_status(0x2016, 0x02)]);
    assert_eq!(run(&mut c, 0x2019, &[0x41, 0x00]), vec![command_status(0x2019, 0x02)]);
    // Classic-only commands do not know an LE handle; settings do.
    assert_eq!(run(&mut c, 0x041B, &[0x40, 0x00]), vec![command_status(0x041B, 0x02)]);
    assert_eq!(
        run(&mut c, 0x1408, &[0x40, 0x00]),
        vec![command_complete(0x1408, 0, &[0x40, 0x00, 16])]
    );

    // Disconnection by the host, then by the device on another link.
    assert_eq!(
        run(&mut c, 0x0406, &[0x40, 0x00, 0x13]),
        vec![command_status(0x0406, 0), (0x05, vec![0, 0x40, 0, 0x16])]
    );
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x40)]);
    assert_eq!(
        run(&mut c, 0x0406, &[0x40, 0x00, 0x13]),
        vec![command_status(0x0406, 0x02)]
    );
    run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, 0x1234, 0));
    c.backend_mut().take_calls();
    c.on_le_connect_result(0x0042, ConnectResult::Connected);
    events(&mut c);
    c.on_link_closed(0x0042, hci::CONNECTION_TIMEOUT);
    assert_eq!(events(&mut c), vec![(0x05, vec![0, 0x42, 0, 0x08])]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x42)]);
    c.on_link_closed(0x0042, hci::CONNECTION_TIMEOUT);
    assert!(events(&mut c).is_empty());
}

#[test]
fn acl_credits_reassembly_and_fragmentation() {
    let mut c = connected_le();
    c.backend_mut().take_calls();
    // An ATT Read By Group Type request in three fragments.
    let payload = [0x10, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28];
    let packets = wsa_bt_stack::l2cap::acl_packets(0x40, 4, &payload, 4);
    assert_eq!(packets.len(), 3);
    for p in &packets {
        c.on_acl(p);
    }
    assert_eq!(events(&mut c), vec![(0x13, vec![1, 0x40, 0, 1, 0]); 3]);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::LeFrame(0x40, 4, payload.to_vec())]
    );
    // ACL for an unknown handle still returns its credit; a short packet does not.
    c.on_acl(&[0x55, 0x20, 0x01, 0x00, 0xAA]);
    c.on_acl(&[0x40, 0x20]);
    assert_eq!(events(&mut c), vec![(0x13, vec![1, 0x55, 0, 1, 0])]);
    assert!(c.backend_mut().take_calls().is_empty());
    // Answers are fragmented to the LE buffer size (251).
    let answer: Vec<u8> = (0..400u32).map(|i| i as u8).collect();
    c.send_l2cap(Transport::Le, 0x40, 4, &answer);
    let out = c.take_output();
    assert_eq!(out.len(), 2);
    let first = Acl::parse(&out[0].1).unwrap();
    let second = Acl::parse(&out[1].1).unwrap();
    assert_eq!(
        (first.handle, first.pb, first.data.len()),
        (0x40, hci::PB_FIRST_FLUSHABLE, 251)
    );
    assert_eq!((second.pb, second.data.len()), (hci::PB_CONTINUATION, 153));
    assert!(out.iter().all(|(kind, _)| *kind == PacketType::Acl));
    // Classic links use the BR/EDR size (1021).
    c.send_l2cap(Transport::BrEdr, 0x41, 0x40, &vec![0; 2000]);
    let sizes: Vec<usize> = c.take_output().iter().map(|(_, p)| p.len() - 4).collect();
    assert_eq!(sizes, [1021, 983]);
}

#[test]
fn le_connection_corner_cases() {
    // The device leaves before the link is listed.
    let mut c = controller();
    run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, PEER, 0));
    c.on_link_closed(0x0040, 0x08);
    assert!(events(&mut c).is_empty());
    c.backend_mut().take_calls();
    c.on_le_connect_result(0x0040, ConnectResult::Connected);
    assert_eq!(
        events(&mut c),
        vec![
            connection_complete(0, 0x40, 0, PEER, true),
            (0x05, vec![0, 0x40, 0, 0x08])
        ]
    );
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x40)]);
    assert!(!c.has_link(0x40));

    // Cancelled while Windows connects.
    run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, PEER, 0));
    assert_eq!(run(&mut c, 0x200E, &[]), vec![command_complete(0x200E, 0, &[])]);
    c.backend_mut().take_calls();
    c.on_le_connect_result(0x0041, ConnectResult::Connected);
    assert_eq!(events(&mut c), vec![connection_complete(0x02, 0, 0, PEER, false)]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x41)]);
    assert_eq!(run(&mut c, 0x200E, &[]), vec![command_complete(0x200E, 0x0C, &[])]);

    // A reset drops the attempt: no event, the link goes when it comes.
    run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, PEER, 0));
    complete_reset(&mut c);
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(0, 0x60, 0, PEER, 0)),
        vec![command_status(0x200D, 0x0C)]
    );
    c.backend_mut().take_calls();
    c.on_le_connect_result(0x0042, ConnectResult::Connected);
    assert!(events(&mut c).is_empty());
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x42)]);
    // A result nobody asked for is closed.
    c.on_le_connect_result(0x0099, ConnectResult::Connected);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x99)]);
}

fn complete_reset(c: &mut wsa_bt_stack::Controller<FakeBackend>) {
    let events = run(c, 0x0C03, &[]);
    assert_eq!(events[0], command_complete(0x0C03, 0, &[]));
    assert_eq!(events[1].0, 0xFF);
}

#[test]
fn accept_list_connections() {
    let mut c = controller();
    complete(&mut c, 0x2011, &[[1].as_slice(), &le(0xAAAA, 6)].concat());
    complete(&mut c, 0x2011, &[[0].as_slice(), &le(PEER, 6)].concat());
    c.on_advertisement(&advertisement(PEER, 0, &[]));
    // Direct (fast scan): the listed device Windows has seen.
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(1, 0x60, 0, 0, 0)),
        vec![command_status(0x200D, 0)]
    );
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::LeConnect(
            0x40,
            LinkAddresses {
                own: ADAPTER,
                own_random: false,
                peer: PEER,
                peer_random: false
            }
        )]
    );
    c.on_le_connect_result(0x40, ConnectResult::Connected);
    assert_eq!(events(&mut c), vec![connection_complete(0, 0x40, 0, PEER, true)]);
    // Background (slow scan): waits for its cancellation, then reports "unknown connection".
    assert_eq!(
        run(&mut c, 0x200D, &le_create_connection(1, 0x800, 0, 0, 0)),
        vec![command_status(0x200D, 0)]
    );
    assert!(c.backend_mut().take_calls().is_empty());
    assert_eq!(
        run(&mut c, 0x200E, &[]),
        vec![
            command_complete(0x200E, 0, &[]),
            connection_complete(0x02, 0, 0, 0, false)
        ]
    );
    // A reset ends the wait without an event.
    run(&mut c, 0x200D, &le_create_connection(1, 0x800, 0, 0, 0));
    complete_reset(&mut c);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::StopScan, Call::CloseLink(0x40)]
    );
    assert_eq!(run(&mut c, 0x200E, &[]), vec![command_complete(0x200E, 0x0C, &[])]);
    // With one listed device it is the one, seen or not.
    complete(&mut c, 0x2010, &[]);
    complete(&mut c, 0x2011, &[[1].as_slice(), &le(0xBBBB, 6)].concat());
    run(&mut c, 0x200D, &le_create_connection(1, 0x60, 0, 0, 0));
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::LeConnect(
            0x41,
            LinkAddresses {
                own: ADAPTER,
                own_random: false,
                peer: 0xBBBB,
                peer_random: true
            }
        )]
    );
}

fn device(address: u64, name: &str) -> DiscoveredDevice {
    DiscoveredDevice {
        address,
        class_of_device: 0x5A020C,
        rssi: -40,
        name: name.as_bytes().to_vec(),
        paired: false,
    }
}

#[test]
fn inquiry_modes_limit_and_length() {
    let mut c = controller();
    c.backend().now.set(1000);
    // Standard results, at most two responses, 2 x 1.28 s.
    assert_eq!(
        run(&mut c, 0x0401, &[0x33, 0x8B, 0x9E, 2, 2]),
        vec![command_status(0x0401, 0)]
    );
    assert_eq!(c.backend_mut().take_calls(), vec![Call::StartInquiry]);
    assert_eq!(c.next_deadline(), Some(1000 + 2560));
    c.on_inquiry_device(&device(0x01, "One"));
    c.on_inquiry_device(&device(0x01, "One"));
    c.on_inquiry_device(&device(0x02, ""));
    c.on_inquiry_device(&device(0x03, "Three"));
    let mut standard = vec![1];
    standard.extend(le(0x01, 6));
    standard.extend([1, 0, 0, 0x0C, 0x02, 0x5A, 0, 0]);
    let events1 = events(&mut c);
    assert_eq!(events1.len(), 2);
    assert_eq!(events1[0], (0x02, standard));
    c.backend().now.set(3559);
    c.on_timer();
    assert!(events(&mut c).is_empty());
    c.backend().now.set(3560);
    c.on_timer();
    assert_eq!(events(&mut c), vec![(0x01, vec![0])]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::StopInquiry]);
    assert_eq!(c.next_deadline(), None);
    c.on_inquiry_device(&device(0x04, "Late"));
    assert!(events(&mut c).is_empty());

    // With RSSI, then extended with the name; a new inquiry replaces the running one.
    complete(&mut c, 0x0C45, &[1]);
    run(&mut c, 0x0401, &[0x33, 0x8B, 0x9E, 8, 0]);
    c.on_inquiry_device(&device(0x01, "One"));
    let (code, p) = &events(&mut c)[0];
    assert_eq!((*code, p.len(), p[14]), (0x22, 15, (-40i8) as u8));
    complete(&mut c, 0x0C45, &[2]);
    run(&mut c, 0x0401, &[0x33, 0x8B, 0x9E, 8, 0]);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::StartInquiry, Call::StopInquiry, Call::StartInquiry]
    );
    c.on_inquiry_device(&device(0x01, "One"));
    let (code, p) = &events(&mut c)[0];
    assert_eq!((*code, p.len()), (0x2F, 255));
    assert_eq!(&p[15..20], &[4, 0x09, b'O', b'n', b'e']);
    // Inquiry Cancel.
    assert_eq!(run(&mut c, 0x0402, &[]), vec![command_complete(0x0402, 0, &[])]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::StopInquiry]);
    assert_eq!(c.next_deadline(), None);
    // The inquired name answers a Remote Name Request; an unknown one asks Windows.
    let answers = run(&mut c, 0x0419, &[le(0x01, 6), vec![1, 0, 0, 0]].concat());
    assert_eq!(answers.len(), 3);
    let answers = run(&mut c, 0x0419, &[le(0x77, 6), vec![1, 0, 0, 0]].concat());
    assert_eq!(answers, vec![command_status(0x0419, 0)]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::RequestName(0x77)]);
    c.on_windows_name(0x77, b"");
    let answers = events(&mut c);
    assert_eq!(answers.len(), 1);
    assert_eq!(&answers[0].1[..7], &[[0x04].as_slice(), &le(0x77, 6)].concat()[..]);
    assert_eq!(
        run(&mut c, 0x041A, &le(0x77, 6)),
        vec![command_complete(0x041A, 0, &le(0x77, 6))]
    );
}

#[test]
fn classic_connection_and_security_commands() {
    let mut c = controller();
    let create = [le(PEER, 6), vec![0x18, 0xCC, 0x01, 0x00, 0x00, 0x00, 0x01]].concat();
    assert_eq!(run(&mut c, 0x0405, &create), vec![command_status(0x0405, 0)]);
    assert_eq!(run(&mut c, 0x0405, &create), vec![command_status(0x0405, 0x0C)]);
    assert_eq!(c.backend_mut().take_calls(), vec![Call::ClassicConnect(0x40, PEER)]);
    c.on_classic_connect_result(0x40, ConnectResult::Connected);
    assert_eq!(
        events(&mut c),
        vec![(0x03, [vec![0, 0x40, 0], le(PEER, 6), vec![1, 0]].concat())]
    );
    assert_eq!(run(&mut c, 0x0405, &create), vec![command_status(0x0405, 0x0B)]);

    // Frames of the classic link go to its core.
    c.on_acl(&wsa_bt_stack::l2cap::acl_packets(0x40, 1, &[0x0A, 1, 2, 0, 2, 0], 1021)[0]);
    events(&mut c);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::ClassicFrame(0x40, 1, vec![0x0A, 1, 2, 0, 2, 0])]
    );

    // Security commands: answered here, carried on by the link.
    assert_eq!(run(&mut c, 0x0411, &[0x40, 0x00]), vec![command_status(0x0411, 0)]);
    assert_eq!(run(&mut c, 0x0411, &[0x41, 0x00]), vec![command_status(0x0411, 0x02)]);
    assert_eq!(
        run(&mut c, 0x040B, &[le(PEER, 6), vec![0; 16]].concat()),
        vec![command_complete(0x040B, 0, &le(PEER, 6))]
    );
    assert_eq!(
        run(&mut c, 0x042B, &[le(PEER, 6), vec![1, 0, 3]].concat()),
        vec![command_complete(0x042B, 0, &le(PEER, 6))]
    );
    assert_eq!(
        run(&mut c, 0x042D, &le(PEER, 6)),
        vec![command_complete(0x042D, 0, &le(PEER, 6))]
    );
    assert_eq!(
        run(&mut c, 0x042E, &[le(PEER, 6), vec![0; 4]].concat()),
        vec![command_complete(0x042E, 0, &le(PEER, 6))]
    );
    let mut pin = vec![0u8; 16];
    pin[..4].copy_from_slice(b"1234");
    assert_eq!(
        run(&mut c, 0x040D, &[le(PEER, 6), vec![4], pin].concat()),
        vec![command_complete(0x040D, 0, &le(PEER, 6))]
    );
    assert_eq!(
        run(&mut c, 0x040E, &le(0x99, 6)),
        vec![command_complete(0x040E, 0, &le(0x99, 6))]
    ); // no such link
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![
            Call::Security(0x40, SecurityCommand::Authenticate),
            Call::Security(0x40, SecurityCommand::LinkKeyReply(true)),
            Call::Security(0x40, SecurityCommand::IoCapabilityReply(true)),
            Call::Security(0x40, SecurityCommand::UserConfirmation(false)),
            Call::Security(0x40, SecurityCommand::PinCode(Some(b"1234".to_vec()))),
        ]
    );
    assert_eq!(
        run(&mut c, 0x0413, &[0x40, 0x00, 1]),
        vec![command_status(0x0413, 0), (0x08, vec![0, 0x40, 0, 1])]
    );
    assert_eq!(
        run(&mut c, 0x041C, &[0x40, 0x00, 1]),
        vec![
            command_status(0x041C, 0),
            (0x23, [vec![0, 0x40, 0, 1, 1], le(1, 8)].concat())
        ]
    );
    assert_eq!(
        run(&mut c, 0x041F, &[0x40, 0x00]),
        vec![command_status(0x041F, 0), (0x1C, vec![0, 0x40, 0, 0, 0])]
    );
    assert_eq!(
        run(&mut c, 0x0803, &[0x40, 0x00, 0x20, 0x03, 0x10, 0x00, 4, 0, 1, 0]),
        vec![command_status(0x0803, 0), (0x14, vec![0, 0x40, 0, 2, 0x20, 0x03])]
    );
    assert_eq!(
        run(&mut c, 0x0809, &[0x40, 0x00]),
        vec![command_complete(0x0809, 0, &[0x40, 0x00, 0x00])]
    );
    assert_eq!(
        run(&mut c, 0x080C, &[0x40, 0x00]),
        vec![command_complete(0x080C, 0, &[0x40, 0x00, 0x05, 0x00])]
    );
    assert_eq!(
        run(&mut c, 0x0C36, &[0x41, 0x00]),
        vec![command_complete(0x0C36, 0x02, &[0x41, 0x00])]
    );
    assert_eq!(
        run(&mut c, 0x0C37, &[0x40, 0x00, 0x00, 0x7D]),
        vec![command_complete(0x0C37, 0, &[0x40, 0x00])]
    );

    // Create Connection Cancel: only for the pending peer.
    let other = 0x0102_0304_0506u64;
    run(&mut c, 0x0405, &[le(other, 6), vec![0; 7]].concat());
    c.backend_mut().take_calls();
    assert_eq!(
        run(&mut c, 0x0408, &le(PEER, 6)),
        vec![command_complete(0x0408, 0x02, &le(PEER, 6))]
    );
    assert_eq!(
        run(&mut c, 0x0408, &le(other, 6)),
        vec![command_complete(0x0408, 0, &le(other, 6))]
    );
    c.on_classic_connect_result(0x41, ConnectResult::Connected);
    assert_eq!(
        events(&mut c),
        vec![(0x03, [vec![0x02, 0, 0], le(other, 6), vec![1, 0]].concat())]
    );
    assert_eq!(c.backend_mut().take_calls(), vec![Call::CloseLink(0x41)]);
    // A failed page.
    run(&mut c, 0x0405, &[le(other, 6), vec![0; 7]].concat());
    c.on_classic_connect_result(0x42, ConnectResult::Failed(hci::PAGE_TIMEOUT));
    assert_eq!(
        events(&mut c),
        vec![(0x03, [vec![0x04, 0, 0], le(other, 6), vec![1, 0]].concat())]
    );
    // Reset closes the classic link as well.
    c.backend_mut().take_calls();
    complete_reset(&mut c);
    assert_eq!(
        c.backend_mut().take_calls(),
        vec![Call::StopScan, Call::CloseLink(0x40)]
    );
}

#[test]
fn presence_vendor_event() {
    let mut c = controller();
    let many: Vec<u64> = (1..=50).collect();
    c.on_presence_changed(&many);
    let events = events(&mut c);
    assert_eq!(events.len(), 1);
    let (code, p) = &events[0];
    assert_eq!(*code, 0xFF);
    assert_eq!(&p[..6], &[b'W', b'S', b'A', b'C', 1, 40]);
    assert_eq!(p.len(), 6 + 40 * 6);
    c.on_presence_changed(&[]);
    assert!(c.backend().log.iter().any(|l| l.contains("no audio device")));
}
