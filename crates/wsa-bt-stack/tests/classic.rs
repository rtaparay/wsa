// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The classic link core and the RFCOMM multiplexer: L2CAP signaling, SDP over a channel,
//! RFCOMM sessions with credits through a fake device, and the pairing ceremonies mirrored from
//! Windows.

mod common;

use common::CountingRng;
use wsa_bt_stack::classic::{ClassicDevice, ClassicLinkCore, ClassicOutput, PairingKind, RfcommService, WindowsAnswer};
use wsa_bt_stack::rfcomm::{self, DISC, DM, SABM, Session, SessionEvent, UA, UIH, build_frame, parse_frame};
use wsa_bt_stack::{hci, sdp};

const PEER: u64 = 0x0011_2233_4455;
const HANDLE: u16 = 0x0040;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Services,
    Open(u16, u8, usize),
    Write(u16, u8, Vec<u8>),
    Close(u16, u8),
    StartPairing,
    Answer(WindowsAnswer),
    EndPairing(bool),
}

#[derive(Debug, Default)]
struct FakeDevice {
    services: Vec<RfcommService>,
    paired: bool,
    can_pair: bool,
    ops: Vec<Op>,
}

impl ClassicDevice for FakeDevice {
    fn rfcomm_services(&mut self) -> Vec<RfcommService> {
        self.ops.push(Op::Services);
        self.services.clone()
    }
    fn open_rfcomm(&mut self, local_cid: u16, dlci: u8, service: usize) {
        self.ops.push(Op::Open(local_cid, dlci, service));
    }
    fn write_rfcomm(&mut self, local_cid: u16, dlci: u8, data: Vec<u8>) {
        self.ops.push(Op::Write(local_cid, dlci, data));
    }
    fn close_rfcomm(&mut self, local_cid: u16, dlci: u8) {
        self.ops.push(Op::Close(local_cid, dlci));
    }
    fn windows_paired(&mut self) -> bool {
        self.paired
    }
    fn windows_can_pair(&mut self) -> bool {
        self.can_pair
    }
    fn start_windows_pairing(&mut self) {
        self.ops.push(Op::StartPairing);
    }
    fn answer_windows_request(&mut self, answer: WindowsAnswer) {
        self.ops.push(Op::Answer(answer));
    }
    fn end_windows_pairing(&mut self, cancel: bool) {
        self.ops.push(Op::EndPairing(cancel));
    }
}

fn serial_port(channel: u8) -> RfcommService {
    let pdl = sdp::sequence(&[
        sdp::sequence(&[sdp::uuid_short(sdp::UUID_L2CAP)]),
        sdp::sequence(&[sdp::uuid_short(sdp::UUID_RFCOMM), sdp::uint8(channel)]),
    ]);
    RfcommService {
        uuid: sdp::from_short(0x1101),
        attributes: Some(vec![
            (
                u32::from(sdp::SERVICE_CLASS_ID_LIST),
                sdp::sequence(&[sdp::uuid_short(0x1101)]),
            ),
            (u32::from(sdp::PROTOCOL_DESCRIPTOR_LIST), pdl),
            (u32::from(sdp::SERVICE_NAME), sdp::text("COM")),
        ]),
    }
}

struct Harness {
    core: ClassicLinkCore,
    device: FakeDevice,
    rng: CountingRng,
}

fn signal(code: u8, id: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![code, id];
    p.extend((data.len() as u16).to_le_bytes());
    p.extend_from_slice(data);
    p
}

fn u16s(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

impl Harness {
    fn new() -> Self {
        let device = FakeDevice {
            services: vec![
                RfcommService {
                    uuid: sdp::from_short(0x111F),
                    attributes: None,
                },
                serial_port(2),
            ],
            paired: false,
            can_pair: true,
            ops: Vec::new(),
        };
        Self {
            core: ClassicLinkCore::new(PEER, HANDLE),
            device,
            rng: CountingRng::default(),
        }
    }

    fn frame(&mut self, cid: u16, payload: &[u8]) -> Vec<ClassicOutput> {
        self.core.on_frame(cid, payload, &mut self.device);
        self.core.take_output()
    }

    fn l2cap(&mut self, cid: u16, payload: &[u8]) -> Vec<(u16, Vec<u8>)> {
        self.frame(cid, payload)
            .into_iter()
            .map(|o| match o {
                ClassicOutput::L2cap { cid, payload } => (cid, payload),
                other @ ClassicOutput::Event { .. } => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn events(&mut self) -> Vec<(u8, Vec<u8>)> {
        self.core
            .take_output()
            .into_iter()
            .map(|o| match o {
                ClassicOutput::Event { code, params } => (code, params),
                other @ ClassicOutput::L2cap { .. } => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    /// Opens and configures a channel to `psm` with Android's CID `remote`; returns our CID.
    fn open_channel(&mut self, psm: u16, remote: u16) -> u16 {
        let out = self.l2cap(1, &signal(0x02, 1, &u16s(&[psm, remote])));
        assert_eq!(out.len(), 2);
        let local = u16::from_le_bytes([out[0].1[4], out[0].1[5]]);
        assert_eq!(out[0], (1, signal(0x03, 1, &u16s(&[local, remote, 0, 0]))));
        assert_eq!(
            out[1],
            (
                1,
                signal(
                    0x04,
                    1,
                    &[u16s(&[remote, 0]), vec![0x01, 2], 1017u16.to_le_bytes().to_vec()].concat()
                )
            )
        );
        // Android's configuration (MTU 1000), then its answer to ours.
        let out = self.l2cap(
            1,
            &signal(
                0x04,
                2,
                &[u16s(&[local, 0]), vec![0x01, 2], 1000u16.to_le_bytes().to_vec()].concat(),
            ),
        );
        assert_eq!(out, vec![(1, signal(0x05, 2, &u16s(&[remote, 0, 0])))]);
        assert!(self.l2cap(1, &signal(0x05, 1, &u16s(&[local, 0, 0]))).is_empty());
        local
    }
}

#[test]
fn signaling_commands() {
    let mut h = Harness::new();
    // PSMs other than SDP and RFCOMM are refused.
    assert_eq!(
        h.l2cap(1, &signal(0x02, 3, &u16s(&[0x0011, 0x0070]))),
        vec![(1, signal(0x03, 3, &u16s(&[0, 0x70, 2, 0])))]
    );
    assert_eq!(
        h.l2cap(1, &signal(0x08, 4, b"ping")),
        vec![(1, signal(0x09, 4, b"ping"))]
    );
    assert_eq!(
        h.l2cap(1, &signal(0x0A, 5, &u16s(&[2]))),
        vec![(1, signal(0x0B, 5, &[2, 0, 0, 0, 0, 0, 0, 0]))]
    );
    assert_eq!(
        h.l2cap(1, &signal(0x0A, 6, &u16s(&[3]))),
        vec![(1, signal(0x0B, 6, &[3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]))]
    );
    assert_eq!(
        h.l2cap(1, &signal(0x0A, 7, &u16s(&[1]))),
        vec![(1, signal(0x0B, 7, &[1, 0, 1, 0]))]
    );
    // Unknown and truncated commands are rejected; responses are not answered.
    assert_eq!(h.l2cap(1, &signal(0x20, 8, &[])), vec![(1, signal(0x01, 8, &[0, 0]))]);
    assert_eq!(
        h.l2cap(1, &signal(0x02, 9, &[1, 0])),
        vec![(1, signal(0x01, 9, &[0, 0]))]
    );
    assert!(h.l2cap(1, &signal(0x03, 10, &u16s(&[0x40, 0x41, 0, 0]))).is_empty());
    // Configuration of an unknown channel: invalid CID.
    assert_eq!(
        h.l2cap(1, &signal(0x04, 11, &u16s(&[0x99, 0]))),
        vec![(1, signal(0x01, 11, &u16s(&[2, 0x99, 0])))]
    );
    // Two commands in one frame; a command longer than the frame ends the frame.
    let mut two = signal(0x08, 12, b"a");
    two.extend(signal(0x08, 13, b"b"));
    two.extend([0x08, 14, 9, 0]);
    assert_eq!(
        h.l2cap(1, &two),
        vec![(1, signal(0x09, 12, b"a")), (1, signal(0x09, 13, b"b"))]
    );
    // Frames for channels that do not exist are dropped.
    assert!(h.l2cap(0x40, &[1, 2, 3]).is_empty());
}

#[test]
fn configuration_refused_falls_back_to_the_default_mtu() {
    let mut h = Harness::new();
    let out = h.l2cap(1, &signal(0x02, 1, &u16s(&[1, 0x50])));
    let local = u16::from_le_bytes([out[0].1[4], out[0].1[5]]);
    // Our MTU refused: a plain configuration request follows; its answer completes it.
    assert_eq!(
        h.l2cap(1, &signal(0x05, 1, &u16s(&[local, 0, 1]))),
        vec![(1, signal(0x04, 2, &u16s(&[0x50, 0])))]
    );
    assert!(h.l2cap(1, &signal(0x05, 2, &u16s(&[local, 0, 1]))).is_empty());
    // A configuration with continuation flag and a truncated option.
    assert_eq!(
        h.l2cap(1, &signal(0x04, 3, &u16s(&[local, 1]))),
        vec![(1, signal(0x05, 3, &u16s(&[0x50, 1, 0])))]
    );
    assert_eq!(
        h.l2cap(1, &signal(0x04, 4, &[u16s(&[local, 0]), vec![0x01, 2, 0]].concat())),
        vec![(1, signal(0x01, 4, &[0, 0]))]
    );
    // Disconnection.
    assert_eq!(
        h.l2cap(1, &signal(0x06, 5, &u16s(&[local, 0x50]))),
        vec![(1, signal(0x07, 5, &u16s(&[local, 0x50])))]
    );
    assert!(h.core.channels().is_empty());
}

#[test]
fn sdp_over_its_channel() {
    let mut h = Harness::new();
    let local = h.open_channel(1, 0x0050);
    // Service Search Attribute for the serial port: one record (hands-free stays with Windows).
    let mut params = sdp::sequence(&[sdp::uuid_short(0x1101)]);
    params.extend([0x03, 0xF0]);
    params.extend(sdp::sequence(&[sdp::uint32(0x0000_FFFF)]));
    params.push(0);
    let mut request = vec![0x06, 0x00, 0x01];
    request.extend((params.len() as u16).to_be_bytes());
    request.extend(&params);
    let out = h.l2cap(local, &request);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 0x0050);
    let answer = &out[0].1;
    assert_eq!(answer[0], 0x07);
    let count = usize::from(u16::from_be_bytes([answer[5], answer[6]]));
    let lists = sdp::parse(&answer[7..7 + count]).unwrap();
    let records = sdp::items(lists.value).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(h.device.ops, vec![Op::Services]);
    let server = h.core.sdp().unwrap();
    assert_eq!(server.records().len(), 1);
    assert_eq!(server.records()[0].rfcomm_channel(), 2);
    // The services are read once.
    h.l2cap(local, &request);
    assert_eq!(h.device.ops, vec![Op::Services]);
}

/// A multiplexer command from Android (the initiator).
fn mux_command(ty: u8, value: &[u8]) -> Vec<u8> {
    let mut info = vec![(ty << 2) | 0x03, ((value.len() as u8) << 1) | 1];
    info.extend_from_slice(value);
    build_frame(0, true, UIH, false, &info, None)
}

/// A multiplexer response from the device side.
fn mux_response(ty: u8, command: bool, value: &[u8]) -> Vec<u8> {
    let mut info = vec![
        (ty << 2) | if command { 0x02 } else { 0 } | 1,
        ((value.len() as u8) << 1) | 1,
    ];
    info.extend_from_slice(value);
    build_frame(0, false, UIH, false, &info, None)
}

#[test]
fn rfcomm_through_the_classic_link() {
    let mut h = Harness::new();
    let local = h.open_channel(3, 0x0051);
    let remote = 0x0051;
    assert_eq!(
        h.l2cap(local, &build_frame(0, true, SABM, true, &[], None)),
        vec![(remote, build_frame(0, true, UA, true, &[], None))]
    );
    // Parameter negotiation for DLCI 4 (channel 2): credit flow, 7 initial credits, frame 990.
    let pn = [4, 0xF0, 7, 0, 0xDE, 0x03, 0, 7];
    let answer = [4, 0xE0, 7, 0, 0xDE, 0x03, 0, 7];
    assert_eq!(
        h.l2cap(local, &mux_command(0x20, &pn)),
        vec![(remote, mux_response(0x20, false, &answer))]
    );
    // SABM: the device's channel is connected through the platform.
    assert!(h.l2cap(local, &build_frame(4, true, SABM, true, &[], None)).is_empty());
    assert_eq!(h.device.ops.last(), Some(&Op::Open(local, 4, 1)));
    h.core.on_rfcomm_connected(local, 4, true, &mut h.device);
    let out = h.core.take_output();
    assert_eq!(
        out,
        vec![
            ClassicOutput::L2cap {
                cid: remote,
                payload: build_frame(4, true, UA, true, &[], None)
            },
            ClassicOutput::L2cap {
                cid: remote,
                payload: mux_response(0x38, true, &[0x13, 0x8D])
            },
            ClassicOutput::L2cap {
                cid: remote,
                payload: build_frame(4, false, UIH, true, &[], Some(25))
            },
        ]
    );
    // Data from Android with a credit byte: to the device; our 7 credits grow to 9.
    h.device.ops.clear();
    assert!(
        h.l2cap(local, &build_frame(4, true, UIH, true, b"AT\r", Some(2)))
            .is_empty()
    );
    assert_eq!(h.device.ops, vec![Op::Write(local, 4, b"AT\r".to_vec())]);
    // The device answers: 9 frames allowed, frame size 990.
    let big = vec![0x55; 990 * 10];
    h.core.on_rfcomm_data(local, 4, &big, &mut h.device);
    let out = h.core.take_output();
    assert_eq!(out.len(), 9);
    assert_eq!(h.core.rfcomm_pending(local, 4), 990);
    // Delivering Android's frame returns its credit with the next data frame... once credits come.
    h.core.on_rfcomm_written(local, 4, 3, &mut h.device);
    assert!(h.core.take_output().is_empty()); // 31 credits left on Android's side: kept
    assert!(h.l2cap(local, &build_frame(4, true, UIH, true, &[], Some(1))).len() == 1);
    assert_eq!(h.core.rfcomm_pending(local, 4), 0);
    // Android closes the DLC: UA, the socket goes.
    h.device.ops.clear();
    assert_eq!(
        h.l2cap(local, &build_frame(4, true, DISC, true, &[], None)),
        vec![(remote, build_frame(4, true, UA, true, &[], None))]
    );
    assert_eq!(h.device.ops, vec![Op::Close(local, 4)]);
    // A channel without a service gets DM.
    assert_eq!(
        h.l2cap(local, &build_frame(6, true, SABM, true, &[], None)),
        vec![(remote, build_frame(6, true, DM, true, &[], None))]
    );
    // The device closes a DLC: DISC to Android.
    h.l2cap(local, &build_frame(4, true, SABM, true, &[], None));
    h.core.on_rfcomm_connected(local, 4, true, &mut h.device);
    h.core.take_output();
    h.device.ops.clear();
    h.core.on_rfcomm_closed(local, 4, &mut h.device);
    assert_eq!(
        h.core.take_output(),
        vec![ClassicOutput::L2cap {
            cid: remote,
            payload: build_frame(4, false, DISC, true, &[], None)
        }]
    );
    assert_eq!(h.device.ops, vec![Op::Close(local, 4)]);
    // A failed socket: DM.
    h.l2cap(local, &build_frame(4, true, SABM, true, &[], None));
    h.device.ops.clear();
    h.core.on_rfcomm_connected(local, 4, false, &mut h.device);
    assert_eq!(
        h.core.take_output(),
        vec![ClassicOutput::L2cap {
            cid: remote,
            payload: build_frame(4, true, DM, true, &[], None)
        }]
    );
    assert_eq!(h.device.ops, vec![Op::Close(local, 4)]);
    // Closing the link ends everything.
    h.l2cap(local, &build_frame(4, true, SABM, true, &[], None));
    h.device.ops.clear();
    h.core.close(&mut h.device);
    assert_eq!(h.device.ops, vec![Op::Close(local, 4)]);
    assert!(h.core.channels().is_empty());
}

#[test]
fn rfcomm_flood_closes_the_dlc() {
    let mut h = Harness::new();
    let local = h.open_channel(3, 0x0052);
    h.l2cap(local, &build_frame(0, true, SABM, true, &[], None));
    // Channel 2 without parameter negotiation: no credits bound Android.
    h.l2cap(local, &build_frame(4, true, SABM, true, &[], None));
    h.core.on_rfcomm_connected(local, 4, true, &mut h.device);
    h.core.take_output();
    let chunk = vec![0u8; 127];
    let mut closed = false;
    for _ in 0..(wsa_bt_stack::classic::MAX_QUEUED / 127 + 2) {
        let out = h.l2cap(local, &build_frame(4, true, UIH, false, &chunk, None));
        if !out.is_empty() {
            assert_eq!(out, vec![(0x0052, build_frame(4, false, DISC, true, &[], None))]);
            closed = true;
            break;
        }
    }
    assert!(closed);
    assert_eq!(h.device.ops.last(), Some(&Op::Close(local, 4)));
}

#[test]
fn session_multiplexer_messages() {
    let mut s = Session::new(1000);
    // Nothing before DLCI 0; DLCI 1 and above 61 are refused.
    s.on_pdu(&build_frame(4, true, SABM, true, &[], None));
    assert_eq!(s.take_output(), vec![build_frame(4, true, DM, true, &[], None)]);
    s.on_pdu(&build_frame(0, true, SABM, true, &[], None));
    s.on_pdu(&build_frame(1, true, SABM, true, &[], None));
    s.on_pdu(&build_frame(62, true, SABM, true, &[], None));
    assert_eq!(
        s.take_output(),
        vec![
            build_frame(0, true, UA, true, &[], None),
            build_frame(1, true, DM, true, &[], None),
            build_frame(62, true, DM, true, &[], None),
        ]
    );
    // A damaged frame is dropped.
    let mut damaged = build_frame(4, true, SABM, true, &[], None);
    damaged[3] ^= 0xFF;
    s.on_pdu(&damaged);
    assert!(s.take_output().is_empty() && s.take_events().is_empty());
    // Modem status, line status and test are echoed; port negotiation answered; others NSC.
    s.on_pdu(&mux_command(0x38, &[0x13, 0x8D]));
    s.on_pdu(&mux_command(0x14, &[0x13, 0x00]));
    s.on_pdu(&mux_command(0x08, b"hello"));
    s.on_pdu(&mux_command(0x24, &[0x13]));
    s.on_pdu(&mux_command(0x24, &[0x13, 0x07, 0x03, 0, 0x11, 0x13, 0x7F, 0x00]));
    s.on_pdu(&mux_command(0x28, &[]));
    s.on_pdu(&mux_command(0x30, &[]));
    s.on_pdu(&mux_command(0x3F, &[1]));
    s.on_pdu(&mux_response(0x38, false, &[0x13, 0x8D])); // a response: nothing to say
    assert_eq!(
        s.take_output(),
        vec![
            mux_response(0x38, false, &[0x13, 0x8D]),
            mux_response(0x14, false, &[0x13, 0x00]),
            mux_response(0x08, false, b"hello"),
            mux_response(0x24, false, &[0x13, 0x03, 0x03, 0x00, 0x11, 0x13, 0x00, 0x00]),
            mux_response(0x24, false, &[0x13, 0x07, 0x03, 0, 0x11, 0x13, 0x7F, 0x00]),
            mux_response(0x28, false, &[]),
            mux_response(0x30, false, &[]),
            mux_response(0x04, false, &[0xFF]),
        ]
    );
    // Without negotiation: frames of 127 bytes, no credits.
    s.on_pdu(&build_frame(8, true, SABM, true, &[], None));
    assert_eq!(s.take_events(), vec![SessionEvent::Open { channel: 4, dlci: 8 }]);
    assert!(s.opened(8, true));
    assert!(!s.opened(8, true)); // not waiting any more
    let out = s.take_output();
    assert_eq!(out.len(), 2); // UA, MSC: no credits
    assert!(s.write(8, &[1; 300]));
    let sizes: Vec<usize> = s
        .take_output()
        .iter()
        .map(|f| parse_frame(f).unwrap().body.len())
        .collect();
    assert_eq!(sizes, [127, 127, 46]);
    assert!(!s.write(10, b"x")); // not open
    // An open DLC's repeated SABM is acknowledged again.
    s.on_pdu(&build_frame(8, true, SABM, true, &[], None));
    assert_eq!(s.take_output(), vec![build_frame(8, true, UA, true, &[], None)]);
    // DISC on DLCI 0 ends the session's DLCs.
    s.on_pdu(&build_frame(0, true, DISC, true, &[], None));
    assert_eq!(s.take_output(), vec![build_frame(0, true, UA, true, &[], None)]);
    assert_eq!(s.take_events(), vec![SessionEvent::Closed { dlci: 8 }]);
    assert!(!s.is_open(8));
    // After shutdown nothing is sent.
    s.shutdown();
    s.on_pdu(&build_frame(0, true, SABM, true, &[], None));
    assert!(s.take_output().is_empty());
    assert!(!s.write(8, b"x"));
}

#[test]
fn session_credit_flow() {
    let mut s = Session::new(100);
    s.on_pdu(&build_frame(0, true, SABM, true, &[], None));
    // PN proposing 2000 bytes: cut to the channel's 100; 2 initial credits for us.
    s.on_pdu(&mux_command(0x20, &[6, 0xF0, 0, 0, 0xD0, 0x07, 0, 2]));
    assert_eq!(s.frame_size(6), Some(100));
    s.on_pdu(&build_frame(6, true, SABM, true, &[], None));
    s.take_output();
    assert_eq!(s.take_events(), vec![SessionEvent::Open { channel: 3, dlci: 6 }]);
    assert!(s.opened(6, true));
    let out = s.take_output();
    assert_eq!(out[2], build_frame(6, false, UIH, true, &[], Some(25)));
    // Two frames allowed: the third waits.
    assert!(s.write(6, &[7; 250]));
    assert_eq!(s.take_output().len(), 2);
    assert_eq!(s.pending(6), 50);
    // Android delivers 16 frames: half the window comes back in one grant.
    for _ in 0..16 {
        s.on_pdu(&build_frame(6, true, UIH, false, b"x", None));
    }
    assert_eq!(s.take_events().len(), 16);
    for _ in 0..15 {
        s.delivered(6);
    }
    assert!(s.take_output().is_empty());
    s.delivered(6);
    assert_eq!(s.take_output(), vec![build_frame(6, false, UIH, true, &[], Some(16))]);
    // A credit arrives: the waiting rest goes, with returned credits riding along.
    s.delivered(6);
    s.on_pdu(&build_frame(6, true, UIH, true, &[], Some(1)));
    let out = s.take_output();
    assert_eq!(out, vec![build_frame(6, false, UIH, false, &[7; 50], Some(1))]);
    assert_eq!(s.pending(6), 0);
    // The device closes: DISC; Android's DM for an unknown DLC is ignored.
    s.close(6);
    assert_eq!(s.take_output(), vec![build_frame(6, false, DISC, true, &[], None)]);
    s.on_pdu(&build_frame(6, true, DM, true, &[], None));
    assert!(s.take_events().is_empty());
    assert_eq!(rfcomm::INITIAL_CREDITS, 7);
}

#[test]
fn pairing_just_works_when_windows_is_paired() {
    let mut h = Harness::new();
    h.device.paired = true;
    h.core.on_authenticate();
    assert_eq!(
        h.events(),
        vec![(hci::EVT_LINK_KEY_REQUEST, PEER.to_le_bytes()[..6].to_vec())]
    );
    h.core.on_link_key(false, &mut h.device);
    assert_eq!(
        h.events(),
        vec![(hci::EVT_IO_CAPABILITY_REQUEST, PEER.to_le_bytes()[..6].to_vec())]
    );
    h.core.on_io_capability(true, &mut h.device, &mut h.rng);
    let addr = PEER.to_le_bytes()[..6].to_vec();
    assert_eq!(
        h.events(),
        vec![
            (
                hci::EVT_IO_CAPABILITY_RESPONSE,
                [addr.clone(), vec![0x03, 0x00, 0x00]].concat()
            ),
            (hci::EVT_USER_CONFIRMATION_REQUEST, [addr.clone(), vec![0; 4]].concat()),
        ]
    );
    h.core.on_user_confirmation(true, &mut h.device, &mut h.rng);
    let key: Vec<u8> = (0..16).collect();
    assert_eq!(
        h.events(),
        vec![
            (hci::EVT_SIMPLE_PAIRING_COMPLETE, [vec![0], addr.clone()].concat()),
            (hci::EVT_LINK_KEY_NOTIFICATION, [addr.clone(), key, vec![0x04]].concat()),
            (hci::EVT_AUTHENTICATION_COMPLETE, vec![0, 0x40, 0x00]),
        ]
    );
    assert!(h.device.ops.is_empty()); // Windows was never asked
    // A known key stands while Windows' pairing does.
    h.core.on_authenticate();
    h.events();
    h.core.on_link_key(true, &mut h.device);
    assert_eq!(
        h.events(),
        vec![(hci::EVT_AUTHENTICATION_COMPLETE, vec![0, 0x40, 0x00])]
    );
    h.device.paired = false;
    h.core.on_authenticate();
    h.events();
    h.core.on_link_key(true, &mut h.device);
    assert_eq!(
        h.events(),
        vec![(hci::EVT_AUTHENTICATION_COMPLETE, vec![0x06, 0x40, 0x00])]
    );
}

#[test]
fn pairing_numeric_comparison_through_windows() {
    let mut h = Harness::new();
    let addr = PEER.to_le_bytes()[..6].to_vec();
    h.core.on_authenticate();
    h.core.on_link_key(false, &mut h.device);
    h.events();
    assert_eq!(h.device.ops, vec![Op::StartPairing]);
    assert!(
        h.core
            .on_windows_request(PairingKind::ConfirmPinMatch, "123456", &mut h.device)
    );
    assert!(!h.core.on_windows_request(PairingKind::ConfirmOnly, "", &mut h.device)); // one at a time
    assert_eq!(h.events(), vec![(hci::EVT_IO_CAPABILITY_REQUEST, addr.clone())]);
    h.core.on_io_capability(true, &mut h.device, &mut h.rng);
    assert_eq!(
        h.events(),
        vec![
            (
                hci::EVT_IO_CAPABILITY_RESPONSE,
                [addr.clone(), vec![0x01, 0x00, 0x03]].concat()
            ),
            (
                hci::EVT_USER_CONFIRMATION_REQUEST,
                [addr.clone(), 123_456u32.to_le_bytes().to_vec()].concat()
            ),
        ]
    );
    h.core.on_user_confirmation(true, &mut h.device, &mut h.rng);
    assert!(h.events().is_empty()); // waiting for Windows
    h.core.on_windows_done(true, &mut h.device, &mut h.rng);
    let events = h.events();
    assert_eq!(events.len(), 3);
    assert_eq!(events[1].1[22], 0x05); // authenticated key
    assert_eq!(
        h.device.ops,
        vec![
            Op::StartPairing,
            Op::Answer(WindowsAnswer::Accept),
            Op::EndPairing(false)
        ]
    );
}

#[test]
fn pairing_pin_and_rejection() {
    let mut h = Harness::new();
    let addr = PEER.to_le_bytes()[..6].to_vec();
    // A PIN typed in Android goes to Windows; legacy pairing has no Simple Pairing Complete.
    h.core.on_authenticate();
    h.core.on_link_key(false, &mut h.device);
    h.core.on_windows_request(PairingKind::ProvidePin, "", &mut h.device);
    assert_eq!(h.events().last(), Some(&(hci::EVT_PIN_CODE_REQUEST, addr.clone())));
    h.core.on_windows_done(true, &mut h.device, &mut h.rng); // Windows finished first
    h.core.on_pin_code(Some(b"0000"), &mut h.device, &mut h.rng);
    let events = h.events();
    assert_eq!(
        events.iter().map(|e| e.0).collect::<Vec<_>>(),
        vec![hci::EVT_LINK_KEY_NOTIFICATION, hci::EVT_AUTHENTICATION_COMPLETE]
    );
    assert_eq!(events[0].1[22], 0x00); // combination key
    assert_eq!(
        h.device.ops,
        vec![
            Op::StartPairing,
            Op::Answer(WindowsAnswer::AcceptWithPin(b"0000".to_vec())),
            Op::EndPairing(false)
        ]
    );

    // The user declines the passkey Android shows... a display ceremony needs no answer; a
    // declined confirmation fails once Windows ends.
    h.device.ops.clear();
    h.core.on_authenticate();
    h.core.on_link_key(false, &mut h.device);
    h.core.on_windows_request(PairingKind::ConfirmOnly, "", &mut h.device);
    h.core.on_io_capability(true, &mut h.device, &mut h.rng);
    h.events();
    h.core.on_user_confirmation(false, &mut h.device, &mut h.rng);
    assert!(h.events().is_empty());
    h.core.on_windows_done(false, &mut h.device, &mut h.rng);
    assert_eq!(
        h.events(),
        vec![
            (hci::EVT_SIMPLE_PAIRING_COMPLETE, [vec![0x05], addr.clone()].concat()),
            (hci::EVT_AUTHENTICATION_COMPLETE, vec![0x05, 0x40, 0x00]),
        ]
    );
    assert_eq!(
        h.device.ops,
        vec![
            Op::StartPairing,
            Op::Answer(WindowsAnswer::Decline),
            Op::EndPairing(false)
        ]
    );

    // The passkey Windows shows is typed on the device: Android only displays it.
    h.device.ops.clear();
    h.core.on_authenticate();
    h.core.on_link_key(false, &mut h.device);
    h.core
        .on_windows_request(PairingKind::DisplayPin, "004711", &mut h.device);
    h.events();
    h.core.on_io_capability(true, &mut h.device, &mut h.rng);
    assert_eq!(
        h.events(),
        vec![
            (
                hci::EVT_IO_CAPABILITY_RESPONSE,
                [addr.clone(), vec![0x02, 0x00, 0x03]].concat()
            ),
            (
                hci::EVT_USER_PASSKEY_NOTIFICATION,
                [addr.clone(), 4711u32.to_le_bytes().to_vec()].concat()
            ),
        ]
    );
    // Android's link closes before Windows finishes: the pairing is cancelled.
    h.core.close(&mut h.device);
    assert_eq!(
        h.device.ops,
        vec![
            Op::StartPairing,
            Op::Answer(WindowsAnswer::Accept),
            Op::EndPairing(true)
        ]
    );

    // A negative IO capability reply without a Windows pairing in progress fails at once.
    let mut h = Harness::new();
    h.device.paired = true;
    h.core.on_authenticate();
    h.core.on_link_key(false, &mut h.device);
    h.events();
    h.core.on_io_capability(false, &mut h.device, &mut h.rng);
    assert_eq!(
        h.events().last(),
        Some(&(hci::EVT_AUTHENTICATION_COMPLETE, vec![0x05, 0x40, 0x00]))
    );
    // Out-of-order replies are ignored.
    h.core.on_user_confirmation(true, &mut h.device, &mut h.rng);
    h.core.on_pin_code(None, &mut h.device, &mut h.rng);
    h.core.on_link_key(true, &mut h.device);
    assert!(h.events().is_empty());
}
