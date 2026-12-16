// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Port of `legacy/src/usb/tests/ExporterTest.cpp` (protocol assertions) plus malformed input.
//! A fake device stands in for HIDClass, usbser and WinUSB.

use std::collections::VecDeque;
use wsa_usbip::descriptors::{HID_REPORT, RawDevice, safe_configuration};
use wsa_usbip::wire::{self, MAX_PENDING, Reply, Submit, encode_unlink, parse_header, status};
use wsa_usbip::{
    Backend, Close, Completion, DeviceInfo, Direction, Exporter, HeaderError, LineCoding, ModemStatus, SetupPacket,
    SubmitError, Target, Transfer, UsbDevice,
};

const IN: Direction = Direction::In;
const OUT: Direction = Direction::Out;

#[derive(Debug, Default)]
struct FakeDevice {
    submitted: Vec<Transfer>,
    cancelled: Vec<u32>,
    refuse: VecDeque<SubmitError>,
    coding: Option<LineCoding>,
    applied: Vec<LineCoding>,
    lines: Vec<(bool, bool)>,
    breaks: Vec<bool>,
    modem: ModemStatus,
    alternates: Vec<(u8, u8)>,
    resets: Vec<(u8, u8)>,
}

impl UsbDevice for FakeDevice {
    fn submit(&mut self, transfer: Transfer) -> Result<(), SubmitError> {
        if let Some(e) = self.refuse.pop_front() {
            return Err(e);
        }
        self.submitted.push(transfer);
        Ok(())
    }
    fn cancel(&mut self, seq: u32) {
        self.cancelled.push(seq);
    }
    fn line_coding(&mut self) -> Option<LineCoding> {
        self.coding
    }
    fn set_line_coding(&mut self, coding: LineCoding) -> bool {
        self.applied.push(coding);
        self.coding.is_some()
    }
    fn set_control_lines(&mut self, dtr: bool, rts: bool) -> bool {
        self.lines.push((dtr, rts));
        true
    }
    fn set_break(&mut self, on: bool) -> bool {
        self.breaks.push(on);
        true
    }
    fn modem_status(&mut self) -> ModemStatus {
        self.modem
    }
    fn set_alternate(&mut self, interface: u8, alternate: u8) -> bool {
        self.alternates.push((interface, alternate));
        true
    }
    fn reset_pipe(&mut self, interface: u8, endpoint: u8) -> bool {
        self.resets.push((interface, endpoint));
        true
    }
}

fn info() -> DeviceInfo {
    DeviceInfo {
        vid: 0x1234,
        pid: 0x5678,
        ..Default::default()
    }
}

fn be32(b: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(b[offset..offset + 4].try_into().unwrap())
}

fn le16(b: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([b[offset], b[offset + 1]])
}

fn control(seq: u32, direction: Direction, size: u32, kind: u8, request: u8, value: u16) -> Submit {
    Submit::control(seq, direction, size, kind, request, value)
}

/// An exporter past the handshake, with the preface already drained.
fn session(backend: Backend) -> Exporter<FakeDevice> {
    let mut s = Exporter::new(FakeDevice::default(), backend, info());
    assert_eq!(s.take_output().len(), 16);
    s.receive(&[0]).unwrap();
    s
}

/// `call` from the C++ test: one valid header (plus payload), returns the reply bytes.
fn call(s: &mut Exporter<FakeDevice>, h: &Submit, data: &[u8]) -> Vec<u8> {
    let encoded = h.encode();
    assert!(parse_header(&encoded).is_ok());
    s.receive(&encoded).unwrap();
    s.receive(data).unwrap();
    s.take_output()
}

fn reply(b: &[u8]) -> Reply {
    wire::parse_reply(b).unwrap()
}

fn configure(s: &mut Exporter<FakeDevice>) {
    call(s, &control(1000, OUT, 0, 0, 9, 1), &[]);
    assert!(s.is_configured());
}

// ExporterTest.cpp Check(): descriptors, validation, configuration, HID IN/OUT, unlink,
// CDC short read, bounded queue and peer loss.
#[test]
fn check_fido_session() {
    let mut s = session(Backend::Fido);
    let h = control(1, IN, 18, 0x80, 6, 0x100);
    let r = call(&mut s, &h, &[]);
    assert!(r.len() == 48 + 18 && be32(&r, 0) == 3 && be32(&r, 4) == 1 && be32(&r, 8) == 0 && be32(&r, 24) == 18);
    assert!(le16(&r, 56) == 0x1234 && le16(&r, 58) == 0x5678 && r[64] == 0);

    let encoded = h.encode();
    for (offset, value) in [(0, 5u32), (8, 0), (12, 2), (16, 16), (24, 65537), (32, 1)] {
        let mut invalid = encoded;
        invalid[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        assert!(parse_header(&invalid).is_err(), "offset {offset}");
    }
    let mut valid = encoded;
    valid[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(parse_header(&valid).is_ok());

    let r = call(&mut s, &control(2, IN, 9, 0x80, 6, 0x200), &[]);
    assert!(r.len() == 57 && le16(&r, 50) == 41 && !s.take_ready());
    let r = call(&mut s, &control(3, IN, 255, 0x80, 6, 0x200), &[]);
    assert!(r.len() == 89 && !s.take_ready() && r[62] == 3 && r[77] == 0x81 && r[84] == 1);
    let r = call(&mut s, &control(4, IN, 100, 0x81, 6, 0x2200), &[]);
    assert!(r.len() == 48 + HID_REPORT.len() && le16(&r, 49) == 0xf1d0);
    call(&mut s, &control(5, OUT, 0, 0, 9, 1), &[]);
    assert!(s.is_configured() && s.take_ready() && !s.take_ready());

    let r = call(&mut s, &Submit::new(6, 1, IN, 64), &[]);
    assert!(r.is_empty() && s.pending() == 1);
    let mut out = [0u8; 64];
    out[0] = 0xaa;
    out[63] = 0x55;
    call(&mut s, &Submit::new(7, 1, OUT, 64), &out);
    assert_eq!(s.pending(), 2);
    let write = s.device().submitted[1].clone();
    assert_eq!(
        (write.seq, write.target, write.direction, write.length),
        (7, Target::Hid, OUT, 65)
    );
    // HIDClass gets the zero report ID in front of the 64-byte report.
    assert!(write.data.len() == 65 && write.data[0] == 0 && write.data[1] == 0xaa && write.data[64] == 0x55);
    s.complete(7, Completion::Written(65)).unwrap();
    let r = s.take_output();
    assert!(r.len() == 48 && be32(&r, 4) == 7 && be32(&r, 24) == 64);

    let read = &s.device().submitted[0];
    assert_eq!((read.seq, read.direction, read.length), (6, IN, 65));
    s.complete(6, Completion::Read(write.data.clone())).unwrap();
    let r = s.take_output();
    assert!(r.len() == 112 && be32(&r, 4) == 6 && r[48] == 0xaa && r[111] == 0x55);

    call(&mut s, &Submit::new(8, 1, IN, 64), &[]);
    let cancel = encode_unlink(9, 8);
    s.receive(&cancel).unwrap();
    let r = s.take_output();
    assert!(s.pending() == 0 && be32(&r, 0) == 4 && reply(&r).status == status::UNLINKED);
    assert_eq!(s.device().cancelled, [8]);
    s.receive(&cancel).unwrap();
    assert_eq!(reply(&s.take_output()).status, 0);
    // A late completion of the unlinked URB produces no second reply.
    s.complete(8, Completion::Read(vec![0; 65])).unwrap();
    assert!(s.output().is_empty());

    let r = call(&mut s, &Submit::new(10, 1, OUT, 63), &out[..63]);
    assert_eq!(reply(&r).status, status::STALL);
}

#[test]
fn check_serial_session() {
    let mut s = session(Backend::Serial);
    let r = call(&mut s, &control(11, IN, 67, 0x80, 6, 0x200), &[]);
    assert!(r.len() == 115 && r[52] == 2 && r[62] == 2);
    configure(&mut s);
    assert!(s.take_ready());

    call(&mut s, &Submit::new(12, 2, IN, 4096), &[]);
    assert_eq!(s.device().submitted[0].target, Target::Serial);
    assert_eq!(s.device().submitted[0].length, 4096);
    s.complete(12, Completion::Read(vec![0xaa, 0, 0, 0, 0, 0, 0])).unwrap();
    let r = s.take_output();
    assert!(r.len() == 55 && r[48] == 0xaa && be32(&r, 24) == 7);

    let mut last = Vec::new();
    for i in 0..=MAX_PENDING as u32 {
        last = call(&mut s, &Submit::new(13 + i, 2, IN, 64), &[]);
    }
    assert!(s.pending() == MAX_PENDING && reply(&last).status == status::NO_SPACE);

    // The COM port went away: a failed serial read ends the session and reaps the rest.
    let first = s.pending_seqs().next().unwrap();
    assert_eq!(s.complete(first, Completion::Failed), Err(Close::DeviceFailed));
    assert_eq!(s.pending(), 0);
    assert_eq!(s.device().cancelled.len(), MAX_PENDING - 1);
    assert_eq!(s.closed(), Some(Close::DeviceFailed));
    assert_eq!(s.receive(&[0]), Err(Close::DeviceFailed));
}

// ExporterTest.cpp Wire(): greeting, acknowledgement, fragmented frames and peer exit with a
// partial OUT payload outstanding.
#[test]
fn wire_fragmented_frames_and_peer_loss() {
    for cancel in [false, true] {
        let mut s = Exporter::new(FakeDevice::default(), Backend::Fido, info());
        assert_eq!(
            s.take_output(),
            [b'W', b'S', b'U', b'1', 0, 1, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0]
        );
        s.receive(&[0]).unwrap();
        let config = control(31, IN, 41, 0x80, 6, 0x200).encode();
        s.receive(&config[..7]).unwrap();
        assert!(s.output().is_empty());
        s.receive(&config[7..]).unwrap();
        let r = s.take_output();
        assert!(r.len() == 89 && be32(&r, 4) == 31 && be32(&r, 24) == 41 && r[49] == 2);
        s.receive(&control(33, OUT, 0, 0, 9, 1).encode()).unwrap();
        assert_eq!(be32(&s.take_output(), 4), 33);
        // A partial OUT payload must not pin the exporter if the VM exits or the user detaches.
        s.receive(&Submit::new(32, 1, OUT, 64).encode()).unwrap();
        s.receive(&[0]).unwrap();
        assert!(s.output().is_empty() && s.device().submitted.is_empty());
        // Stop/detach (cancel) and peer exit both end up as close() in the driver.
        let _ = cancel;
        s.close();
        assert!(s.is_announced() && s.take_ready());
        assert_eq!(s.closed(), Some(Close::Closed));
    }
}

#[test]
fn ack_and_announcement() {
    let mut s = Exporter::new(FakeDevice::default(), Backend::Fido, info());
    s.take_output();
    assert_eq!(s.receive(&[1]), Err(Close::Refused(1)));
    // Selecting configuration 0 does not announce; neither does re-selecting 1 a second time.
    let mut s = session(Backend::Fido);
    call(&mut s, &control(1, OUT, 0, 0, 9, 0), &[]);
    assert!(!s.is_announced() && !s.take_ready());
    call(&mut s, &control(2, OUT, 0, 0, 9, 1), &[]);
    call(&mut s, &control(3, OUT, 0, 0, 9, 0), &[]);
    assert!(!s.is_configured());
    call(&mut s, &control(4, OUT, 0, 0, 9, 1), &[]);
    assert!(s.is_announced() && s.take_ready() && !s.take_ready());
}

// ExporterTest.cpp RawDescriptors().
#[test]
fn raw_descriptors() {
    let mut config: [u8; 32] = [
        9, 2, 32, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 2, 0xff, 0xff, 0, 0, 7, 5, 0x81, 2, 64, 0, 0, 7, 5, 0x02, 3, 64, 0,
        6,
    ];
    assert!(safe_configuration(&config));
    for protected in [2u8, 3, 8, 9, 0x0b, 0x0e, 0x11, 0xe0] {
        let mut denied = config;
        denied[14] = protected;
        assert!(!safe_configuration(&denied));
    }
    config[21] = 1; // isochronous
    assert!(!safe_configuration(&config));
    config[21] = 2;
    config[18] = 30; // runs off the descriptor buffer
    assert!(!safe_configuration(&config));
}

// --- malformed input -------------------------------------------------------------------

#[test]
fn truncated_header_waits() {
    let mut s = session(Backend::Fido);
    let h = control(1, IN, 18, 0x80, 6, 0x100).encode();
    for byte in &h[..47] {
        s.receive(std::slice::from_ref(byte)).unwrap();
    }
    assert!(s.output().is_empty() && s.closed().is_none());
    s.receive(&h[47..]).unwrap();
    assert_eq!(s.take_output().len(), 66);
}

#[test]
fn oversized_length_closes() {
    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, IN, 64), &[]);
    let h = Submit::new(2, 2, OUT, wire::MAX_TRANSFER + 1).encode();
    assert_eq!(s.receive(&h), Err(Close::Header(HeaderError::TooLong(65537))));
    assert_eq!(s.device().cancelled, [1]);
    assert!(s.output().is_empty());
    // Exactly 64 KiB is accepted and its payload is read.
    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(3, 2, OUT, wire::MAX_TRANSFER), &vec![7; 65536]);
    assert_eq!(s.device().submitted[0].data.len(), 65536);
}

#[test]
fn unknown_command_closes() {
    for command in [0u32, 3, 4, 5, u32::MAX] {
        let mut s = session(Backend::Fido);
        let mut h = Submit::new(1, 0, IN, 0).encode();
        h[..4].copy_from_slice(&command.to_be_bytes());
        assert_eq!(s.receive(&h), Err(Close::Header(HeaderError::UnknownCommand(command))));
    }
    let mut s = session(Backend::Fido);
    let mut u = encode_unlink(1, 2);
    u[16..20].copy_from_slice(&3u32.to_be_bytes());
    assert_eq!(s.receive(&u), Err(Close::Header(HeaderError::UnlinkEndpoint(3))));
    let mut s = session(Backend::Fido);
    let mut iso = Submit::new(1, 1, IN, 64);
    iso.packets = 8;
    assert_eq!(
        s.receive(&iso.encode()),
        Err(Close::Header(HeaderError::Isochronous(8)))
    );
}

#[test]
fn bytes_after_close_are_refused() {
    let mut s = session(Backend::Fido);
    let mut h = Submit::new(1, 0, IN, 0).encode();
    h[8] = 9;
    let mut stream = h.to_vec();
    stream.extend_from_slice(&control(2, IN, 18, 0x80, 6, 0x100).encode());
    assert!(matches!(
        s.receive(&stream),
        Err(Close::Header(HeaderError::WrongDevice(_)))
    ));
    assert!(s.output().is_empty());
    assert!(s.complete(2, Completion::Written(0)).is_err());
}

#[test]
fn too_many_outstanding_urbs() {
    let mut s = session(Backend::Fido);
    configure(&mut s);
    for seq in 0..MAX_PENDING as u32 {
        assert!(call(&mut s, &Submit::new(seq, 1, IN, 64), &[]).is_empty());
    }
    let r = call(&mut s, &Submit::new(100, 1, OUT, 64), &[0; 64]);
    assert_eq!(
        reply(&r),
        Reply {
            command: 3,
            seq: 100,
            status: status::NO_SPACE,
            actual_length: 0
        }
    );
    // A control transfer that needs no device I/O still works with a full queue.
    assert_eq!(call(&mut s, &control(101, IN, 1, 0x80, 8, 0), &[]).len(), 49);
    // SET_CONFIGURATION is refused while I/O is outstanding.
    assert_eq!(
        reply(&call(&mut s, &control(102, OUT, 0, 0, 9, 0), &[])).status,
        status::BUSY
    );
    assert!(s.is_configured());
    s.complete(0, Completion::Read(vec![0; 65])).unwrap();
    s.take_output();
    assert!(call(&mut s, &Submit::new(103, 1, IN, 64), &[]).is_empty());
    assert_eq!(s.pending(), MAX_PENDING);
}

#[test]
fn unlink_of_unknown_seqnum() {
    let mut s = session(Backend::Fido);
    s.receive(&encode_unlink(5, 12345)).unwrap();
    assert_eq!(
        reply(&s.take_output()),
        Reply {
            command: 4,
            seq: 5,
            status: 0,
            actual_length: 0
        }
    );
    assert!(s.device().cancelled.is_empty() && s.closed().is_none());
}

#[test]
fn duplicate_seqnum_closes() {
    let mut s = session(Backend::Fido);
    configure(&mut s);
    call(&mut s, &Submit::new(7, 1, IN, 64), &[]);
    call(&mut s, &Submit::new(8, 1, IN, 64), &[]);
    assert_eq!(
        s.receive(&Submit::new(7, 1, IN, 64).encode()),
        Err(Close::DuplicateSeq(7))
    );
    assert_eq!(s.device().cancelled, [7, 8]);
}

#[test]
fn completions_are_checked() {
    let mut s = session(Backend::Fido);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 1, IN, 64), &[]);
    let mut bad = vec![0u8; 65];
    bad[0] = 1; // a numbered report
    assert_eq!(s.complete(1, Completion::Read(bad)), Err(Close::BadCompletion(1)));

    let mut s = session(Backend::Fido);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 1, IN, 64), &[]);
    assert_eq!(
        s.complete(1, Completion::Read(vec![0; 64])),
        Err(Close::BadCompletion(1))
    );

    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, IN, 16), &[]);
    assert_eq!(
        s.complete(1, Completion::Read(vec![0; 17])),
        Err(Close::BadCompletion(1))
    );

    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, IN, 16), &[]);
    assert_eq!(s.complete(1, Completion::Written(1)), Err(Close::BadCompletion(1)));

    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, OUT, 4), &[1, 2, 3, 4]);
    assert_eq!(s.complete(1, Completion::Written(5)), Err(Close::BadCompletion(1)));

    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, OUT, 4), &[1, 2, 3, 4]);
    s.complete(1, Completion::Written(3)).unwrap();
    assert_eq!(reply(&s.take_output()).actual_length, 3);
    call(&mut s, &Submit::new(2, 2, IN, 4), &[]);
    assert_eq!(s.complete(2, Completion::Gone), Err(Close::DeviceGone));
}

#[test]
fn submit_failures() {
    let mut s = session(Backend::Serial);
    configure(&mut s);
    s.device_mut().refuse.push_back(SubmitError::Failed);
    assert_eq!(
        reply(&call(&mut s, &Submit::new(1, 2, IN, 4), &[])).status,
        status::STALL
    );
    assert_eq!(s.pending(), 0);
    s.device_mut().refuse.push_back(SubmitError::Gone);
    assert_eq!(s.receive(&Submit::new(2, 2, IN, 4).encode()), Err(Close::DeviceGone));
    assert_eq!(s.closed(), Some(Close::DeviceGone));
}

#[test]
fn unconfigured_and_wrong_endpoints_stall() {
    let mut s = session(Backend::Fido);
    assert_eq!(
        reply(&call(&mut s, &Submit::new(1, 1, IN, 64), &[])).status,
        status::STALL
    );
    configure(&mut s);
    for h in [
        Submit::new(2, 2, IN, 64),
        Submit::new(3, 1, IN, 63),
        Submit::new(4, 1, OUT, 0),
    ] {
        assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    }
    // HID IN may ask for more than one report; the device still reads 65 bytes.
    call(&mut s, &Submit::new(5, 1, IN, 4096), &[]);
    assert_eq!(s.device().submitted[0].length, 65);
    let mut s = session(Backend::Serial);
    configure(&mut s);
    assert_eq!(
        reply(&call(&mut s, &Submit::new(6, 1, IN, 64), &[])).status,
        status::STALL
    );
    let r = call(&mut s, &Submit::new(7, 2, IN, 0), &[]);
    assert_eq!(
        reply(&r),
        Reply {
            command: 3,
            seq: 7,
            status: 0,
            actual_length: 0
        }
    );
    assert!(s.device().submitted.is_empty());
}

#[test]
fn control_direction_and_length_mismatch_stall() {
    let mut s = session(Backend::Fido);
    let mut h = control(1, IN, 18, 0x80, 6, 0x100);
    h.setup.length = 17;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    let h = control(2, OUT, 2, 0x80, 0, 0);
    assert_eq!(reply(&call(&mut s, &h, &[0, 0])).status, status::STALL);
}

#[test]
fn synthesized_strings_and_standard_requests() {
    let named = DeviceInfo {
        vid: 1,
        pid: 2,
        name: "Friendly".into(),
        manufacturer: "Ac\u{e9}".into(),
        product: String::new(),
    };
    let mut s = Exporter::new(FakeDevice::default(), Backend::Serial, named);
    s.take_output();
    s.receive(&[0]).unwrap();
    let r = call(&mut s, &control(1, IN, 18, 0x80, 6, 0x100), &[]);
    assert_eq!((r[48 + 4], r[48 + 14], r[48 + 15]), (2, 1, 2));
    assert_eq!(
        &call(&mut s, &control(2, IN, 255, 0x80, 6, 0x300), &[])[48..],
        &[4, 3, 9, 4]
    );
    assert_eq!(
        &call(&mut s, &control(3, IN, 255, 0x80, 6, 0x301), &[])[48..],
        &[8, 3, b'A', 0, b'c', 0, 0xe9, 0]
    );
    let product = call(&mut s, &control(4, IN, 255, 0x80, 6, 0x302), &[]);
    assert_eq!(product[48], 18); // "Friendly" in place of the empty product
    assert_eq!(call(&mut s, &control(5, IN, 4, 0x80, 6, 0x302), &[]).len(), 52);
    assert_eq!(
        reply(&call(&mut s, &control(6, IN, 255, 0x80, 6, 0x303), &[])).status,
        status::STALL
    );
    assert_eq!(&call(&mut s, &control(7, IN, 2, 0x80, 0, 0), &[])[48..], &[0, 0]);
    assert_eq!(&call(&mut s, &control(8, IN, 1, 0x81, 10, 0), &[])[48..], &[0]);
    assert_eq!(&call(&mut s, &control(9, IN, 1, 0x80, 8, 0), &[])[48..], &[0]);
    for (seq, kind, request, value) in [(10, 1u8, 11u8, 0u16), (11, 2, 1, 0), (12, 0, 5, 9)] {
        assert_eq!(
            reply(&call(&mut s, &control(seq, OUT, 0, kind, request, value), &[])).status,
            0
        );
    }
    // SET_IDLE is a HID request only.
    assert_eq!(
        reply(&call(&mut s, &control(13, OUT, 0, 0x21, 10, 0), &[])).status,
        status::STALL
    );
    // HID class descriptors are not offered on the serial function.
    assert_eq!(
        reply(&call(&mut s, &control(14, IN, 64, 0x81, 6, 0x2200), &[])).status,
        status::STALL
    );

    let long = "x".repeat(200);
    let mut s = Exporter::new(
        FakeDevice::default(),
        Backend::Fido,
        DeviceInfo {
            product: long,
            ..info()
        },
    );
    s.take_output();
    s.receive(&[0]).unwrap();
    let r = call(&mut s, &control(1, IN, 255, 0x80, 6, 0x302), &[]);
    assert_eq!((r[48], r.len()), (254, 48 + 254)); // 126 UTF-16 units
    assert_eq!(
        &call(&mut s, &control(2, IN, 64, 0x81, 6, 0x2100), &[])[48..50],
        &[9, 0x21]
    );
    assert_eq!(reply(&call(&mut s, &control(3, OUT, 0, 0x21, 10, 0), &[])).status, 0);
    assert_eq!(
        reply(&call(&mut s, &control(4, IN, 255, 0x80, 6, 0x301), &[])).status,
        status::STALL
    );
}

#[test]
fn serial_line_control() {
    let mut s = session(Backend::Serial);
    assert_eq!(
        reply(&call(&mut s, &control(1, IN, 7, 0xa1, 0x21, 0), &[])).status,
        status::STALL
    );
    s.device_mut().coding = Some(LineCoding {
        baud: 115_200,
        stop_bits: 0,
        parity: 0,
        data_bits: 8,
    });
    assert_eq!(
        &call(&mut s, &control(2, IN, 7, 0xa1, 0x21, 0), &[])[48..],
        &[0x00, 0xc2, 0x01, 0, 0, 0, 8]
    );
    let r = call(&mut s, &control(3, OUT, 7, 0x21, 0x20, 0), &[0x80, 0x25, 0, 0, 2, 2, 7]);
    assert_eq!(
        reply(&r),
        Reply {
            command: 3,
            seq: 3,
            status: 0,
            actual_length: 7
        }
    );
    assert_eq!(
        s.device().applied,
        [LineCoding {
            baud: 9600,
            stop_bits: 2,
            parity: 2,
            data_bits: 7
        }]
    );
    assert_eq!(reply(&call(&mut s, &control(4, OUT, 0, 0x21, 0x22, 3), &[])).status, 0);
    assert_eq!(
        reply(&call(&mut s, &control(5, OUT, 0, 0x21, 0x22, 4), &[])).status,
        status::STALL
    );
    assert_eq!(s.device().lines, [(true, true)]);
    assert_eq!(
        reply(&call(&mut s, &control(6, OUT, 0, 0x21, 0x23, 0xffff), &[])).status,
        0
    );
    assert_eq!(reply(&call(&mut s, &control(7, OUT, 0, 0x21, 0x23, 0), &[])).status, 0);
    assert_eq!(
        reply(&call(&mut s, &control(8, OUT, 0, 0x21, 0x23, 5), &[])).status,
        status::STALL
    );
    assert_eq!(s.device().breaks, [true, false]);
    // A non-zero interface index is not the communication interface.
    let mut h = control(9, OUT, 0, 0x21, 0x22, 1);
    h.setup.index = 1;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
}

#[test]
fn serial_state_once_then_pending_until_unlink() {
    let mut s = session(Backend::Serial);
    configure(&mut s);
    s.device_mut().modem = ModemStatus { dcd: true, dsr: true };
    let r = call(&mut s, &Submit::new(1, 3, IN, 16), &[]);
    assert_eq!(&r[48..], &[0xa1, 0x20, 0, 0, 0, 0, 2, 0, 3, 0]);
    assert!(call(&mut s, &Submit::new(2, 3, IN, 16), &[]).is_empty());
    assert_eq!(s.pending(), 0);
    // A second waiting interrupt is not supported; it stalls.
    assert_eq!(
        reply(&call(&mut s, &Submit::new(3, 3, IN, 16), &[])).status,
        status::STALL
    );
    // Reusing the waiting interrupt's seq is a protocol error.
    let mut dup = session(Backend::Serial);
    configure(&mut dup);
    call(&mut dup, &Submit::new(1, 3, IN, 16), &[]);
    call(&mut dup, &Submit::new(2, 3, IN, 16), &[]);
    assert_eq!(
        dup.receive(&Submit::new(2, 2, IN, 16).encode()),
        Err(Close::DuplicateSeq(2))
    );
    s.receive(&encode_unlink(4, 2)).unwrap();
    assert_eq!(reply(&s.take_output()).status, status::UNLINKED);
    assert!(s.device().cancelled.is_empty());
    s.receive(&encode_unlink(5, 2)).unwrap();
    assert_eq!(reply(&s.take_output()).status, 0);
    // Short interrupt buffers go nowhere.
    assert_eq!(
        reply(&call(&mut s, &Submit::new(6, 3, IN, 9), &[])).status,
        status::STALL
    );
}

#[test]
fn drop_cancels_outstanding_io() {
    let mut s = session(Backend::Serial);
    configure(&mut s);
    call(&mut s, &Submit::new(1, 2, IN, 4), &[]);
    call(&mut s, &Submit::new(2, 2, IN, 4), &[]);
    s.close();
    assert_eq!(s.device().cancelled, [1, 2]);
    s.close();
    assert_eq!(s.device().cancelled, [1, 2]);
}

// --- WinUSB backend ----------------------------------------------------------------------

const RAW_DEVICE: [u8; 18] = [18, 1, 0, 2, 0xff, 0, 0, 64, 0x34, 0x12, 0x78, 0x56, 0, 1, 1, 2, 3, 1];
const RAW_CONFIG: [u8; 41] = [
    9, 2, 41, 0, 2, 7, 0, 0x80, 50, //
    9, 4, 0, 0, 2, 0xff, 0, 0, 0, 7, 5, 0x81, 2, 64, 0, 0, 7, 5, 0x02, 2, 64, 0, 0, //
    9, 4, 1, 1, 0, 0xff, 0, 0, 0,
];

fn raw_session() -> Exporter<FakeDevice> {
    let mut config = RAW_CONFIG.to_vec();
    // Interface 1 needs an alternate setting 0 to count as an interface.
    config.extend_from_slice(&[9, 4, 1, 0, 1, 0xff, 0, 0, 0, 7, 5, 0x83, 3, 8, 0, 4]);
    let total = config.len() as u16;
    config[2..4].copy_from_slice(&total.to_le_bytes());
    let raw = RawDevice::new(&RAW_DEVICE, &config, 0x1234, 0x5678, 3, &[0, 1]).unwrap();
    let mut s = Exporter::new(FakeDevice::default(), Backend::WinUsb(raw), info());
    assert_eq!(s.take_output()[11], 3); // high speed in the preface
    s.receive(&[0]).unwrap();
    s
}

#[test]
fn raw_descriptors_and_configuration() {
    let mut s = raw_session();
    assert_eq!(
        &call(&mut s, &control(1, IN, 18, 0x80, 6, 0x100), &[])[48..],
        &RAW_DEVICE
    );
    let r = call(&mut s, &control(2, IN, 9, 0x80, 6, 0x200), &[]);
    assert_eq!(&r[48..53], &[9, 2, 57, 0, 2]);
    assert_eq!(reply(&call(&mut s, &control(3, OUT, 0, 0, 5, 7), &[])).status, 0);
    assert_eq!(
        reply(&call(&mut s, &control(4, OUT, 0, 0, 5, 128), &[])).status,
        status::STALL
    );
    assert_eq!(&call(&mut s, &control(5, IN, 1, 0x80, 8, 0), &[])[48..], &[0]);
    // Only the real configuration value (7) or 0 is accepted.
    assert_eq!(
        reply(&call(&mut s, &control(6, OUT, 0, 0, 9, 1), &[])).status,
        status::STALL
    );
    assert_eq!(
        reply(&call(&mut s, &Submit::new(7, 1, IN, 64), &[])).status,
        status::STALL
    );
    assert_eq!(
        reply(&call(&mut s, &control(8, OUT, 0, 1, 11, 0), &[])).status,
        status::STALL
    );
    call(&mut s, &control(9, OUT, 0, 0, 9, 7), &[]);
    assert!(s.take_ready());
    assert_eq!(&call(&mut s, &control(10, IN, 1, 0x80, 8, 0), &[])[48..], &[7]);
    // String descriptors come from the device itself.
    call(&mut s, &control(11, IN, 255, 0x80, 6, 0x302), &[]);
    let t = s.device().submitted.last().unwrap();
    assert_eq!(
        t.target,
        Target::Control {
            interface: 0,
            setup: SetupPacket {
                request_type: 0x80,
                request: 6,
                value: 0x302,
                index: 0,
                length: 255
            }
        }
    );
    assert_eq!(t.length, 255);
    s.complete(11, Completion::Read(vec![4, 3, b'h', 0])).unwrap();
    assert_eq!(&s.take_output()[48..], &[4, 3, b'h', 0]);
}

#[test]
fn raw_pipes_alternates_and_vendor_requests() {
    let mut s = raw_session();
    call(&mut s, &control(1, OUT, 0, 0, 9, 7), &[]);
    call(&mut s, &Submit::new(2, 1, IN, 512), &[]);
    call(&mut s, &Submit::new(3, 2, OUT, 3), &[1, 2, 3]);
    let d = &s.device().submitted;
    assert_eq!(
        (d[0].target, d[0].length),
        (
            Target::Pipe {
                interface: 0,
                endpoint: 0x81
            },
            512
        )
    );
    assert_eq!(
        (d[1].target, d[1].data.clone()),
        (
            Target::Pipe {
                interface: 0,
                endpoint: 0x02
            },
            vec![1, 2, 3]
        )
    );
    // Interrupt endpoint 0x83 lives in interface 1 alternate 0.
    call(&mut s, &Submit::new(4, 3, IN, 8), &[]);
    assert_eq!(
        s.device().submitted[2].target,
        Target::Pipe {
            interface: 1,
            endpoint: 0x83
        }
    );
    // No alternate setting while I/O is outstanding.
    let set_interface = |seq, alternate| {
        let mut h = control(seq, OUT, 0, 1, 11, alternate);
        h.setup.index = 1;
        h
    };
    assert_eq!(reply(&call(&mut s, &set_interface(5, 1), &[])).status, status::STALL);
    // Zero-length raw transfers still go to the device.
    s.complete(2, Completion::Read(vec![9; 10])).unwrap();
    s.complete(3, Completion::Written(3)).unwrap();
    s.complete(4, Completion::Failed).unwrap(); // raw failure stalls, session goes on
    let out = s.take_output();
    assert_eq!(reply(&out).actual_length, 10);
    assert_eq!(reply(&out[58..]).actual_length, 3);
    assert_eq!(reply(&out[106..]).status, status::STALL);
    assert_eq!(
        reply(&call(&mut s, &control(6, OUT, 0, 1, 11, 1), &[])).status,
        status::STALL
    ); // interface 0 has no alternate 1
    assert_eq!(reply(&call(&mut s, &set_interface(18, 1), &[])).status, 0);
    assert_eq!(s.device().alternates, [(1, 1)]);
    assert_eq!(
        reply(&call(&mut s, &Submit::new(7, 3, IN, 8), &[])).status,
        status::STALL
    );
    assert_eq!(reply(&call(&mut s, &set_interface(8, 5), &[])).status, status::STALL);
    let mut h = control(9, OUT, 0, 2, 1, 0);
    h.setup.index = 0x81;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, 0);
    h.seq = 10;
    h.setup.index = 0x85;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    assert_eq!(s.device().resets, [(0, 0x81)]);
    // Standard SET_ADDRESS/SET_CONFIGURATION/SET_INTERFACE never reach the device.
    let mut h = control(11, OUT, 0, 0, 9, 7);
    h.setup.index = 1;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    let mut h = control(12, OUT, 0, 1, 11, 0);
    h.setup.index = 0x100;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    // Vendor requests to an interface reach that interface's handle.
    let mut h = control(13, OUT, 2, 0x41, 0x55, 0);
    h.setup.index = 1;
    call(&mut s, &h, &[0xaa, 0xbb]);
    let t = s.device().submitted.last().unwrap();
    assert_eq!((t.seq, t.data.clone()), (13, vec![0xaa, 0xbb]));
    assert!(matches!(t.target, Target::Control { interface: 1, .. }));
    let mut h = control(14, IN, 4, 0xc1, 0x55, 0);
    h.setup.index = 9;
    assert_eq!(reply(&call(&mut s, &h, &[])).status, status::STALL);
    assert_eq!(
        reply(&call(&mut s, &control(15, IN, 4, 0xc4, 1, 0), &[])).status,
        status::STALL
    );
    // SET_CONFIGURATION 0 is refused while I/O is outstanding, then deconfigures.
    assert_eq!(
        reply(&call(&mut s, &control(16, OUT, 0, 0, 9, 0), &[])).status,
        status::BUSY
    );
    s.complete(13, Completion::Written(2)).unwrap();
    s.take_output();
    assert_eq!(reply(&call(&mut s, &control(17, OUT, 0, 0, 9, 0), &[])).status, 0);
    assert!(!s.is_configured() && s.is_announced());
}
