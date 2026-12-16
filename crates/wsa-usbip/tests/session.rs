// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Port of `android/device/wsa/wsa_x86_64/usb/session_test.cpp`: the guest's WSU1 preface
//! validation, VHCI port choice, reply byte and attach line. No sockets or files: the status
//! text and preface bytes are built in memory, as the C++ test writes them to temp files.

use wsa_usbip::wsu1::{
    self, ACK_READY, ACK_REJECT, Handoff, PREFACE_LEN, PrefaceError, PrefaceReader, Speed, attach_line, decide,
    encode_preface, free_port, parse_preface,
};

fn status(busy: Option<usize>, count: usize) -> String {
    let mut s = String::from("hub port sta spd dev      sockfd local_busid\n");
    for i in 0..count {
        let hub = if i < 8 { "hs" } else { "ss" };
        let state = if Some(i) == busy { 5 } else { 4 };
        s.push_str(&format!("{hub}  {i:04} {state:03} 000 00000000 000000 0-0\n"));
    }
    s
}

struct Case {
    speed: u32,
    expected_port: Option<u32>,
    busy: Option<usize>,
    count: usize,
    device: u32,
    reserved: u32,
    bytes: usize,
    magic: &'static [u8; 4],
}

impl Case {
    fn new(speed: u32, expected_port: Option<u32>) -> Self {
        Self {
            speed,
            expected_port,
            busy: None,
            count: 16,
            device: 65537,
            reserved: 0,
            bytes: 16,
            magic: b"WSU1",
        }
    }

    /// `Check()` from session_test.cpp, minus the socket and file plumbing.
    fn check(self) {
        let mut request = [0u8; 16];
        request[..4].copy_from_slice(self.magic);
        request[4..8].copy_from_slice(&self.device.to_be_bytes());
        request[8..12].copy_from_slice(&self.speed.to_be_bytes());
        request[12..16].copy_from_slice(&self.reserved.to_be_bytes());
        let mut stream = request[..self.bytes].to_vec();
        if self.bytes == PREFACE_LEN {
            stream.extend_from_slice(b"data");
        }
        let mut reader = PrefaceReader::new();
        let used = reader.push(&stream);
        // Exactly the preface is consumed; the USB/IP bytes behind it stay for VHCI.
        assert_eq!(used, self.bytes);
        assert_eq!(
            &stream[used..],
            if self.bytes == PREFACE_LEN {
                &b"data"[..]
            } else {
                &[][..]
            }
        );
        let text = status(self.busy, self.count);
        let handoff = decide(reader.finish(), Some(&text));
        let expected_reply = if self.expected_port.is_some() {
            ACK_READY
        } else {
            ACK_REJECT
        };
        assert_eq!(handoff.reply, expected_reply);
        assert_eq!(handoff.attach.map(|(port, _)| port), self.expected_port);
        if let Some((port, speed)) = handoff.attach {
            assert_eq!(speed.linux(), self.speed);
            assert_eq!(attach_line(port, 7, speed), format!("{port} 7 65537 {}\n", self.speed));
        }
    }
}

#[test]
fn session_import_cases() {
    Case::new(2, Some(0)).check();
    Case::new(3, Some(0)).check();
    Case::new(5, Some(8)).check();
    for speed in 0..=7 {
        if speed != 2 && speed != 3 && speed != 5 {
            Case::new(speed, None).check();
        }
    }
    Case {
        busy: Some(15),
        ..Case::new(2, None)
    }
    .check();
    Case {
        busy: Some(0),
        ..Case::new(5, None)
    }
    .check();
    Case {
        count: 15,
        ..Case::new(2, None)
    }
    .check();
    Case {
        count: 17,
        ..Case::new(2, None)
    }
    .check();
    Case {
        device: 1,
        ..Case::new(2, None)
    }
    .check();
    Case {
        reserved: 1,
        ..Case::new(2, None)
    }
    .check();
    Case {
        magic: b"WSU2",
        ..Case::new(2, None)
    }
    .check();
    for bytes in 0..16 {
        Case {
            bytes,
            ..Case::new(2, None)
        }
        .check();
    }
}

// Check(3, 0, ..., failedWrite = true): the reply 0 is queued before the attach write, so
// a failed write still leaves ACK_READY on the stream and the failure shows as EOF.
#[test]
fn ready_reply_precedes_attach() {
    let text = status(None, 16);
    let handoff = decide(parse_preface(&encode_preface(Speed::High)), Some(&text));
    assert_eq!(
        handoff,
        Handoff {
            reply: ACK_READY,
            attach: Some((0, Speed::High))
        }
    );
}

#[test]
fn unreadable_status_rejects() {
    assert_eq!(
        decide(Ok(Speed::Full), None),
        Handoff {
            reply: ACK_REJECT,
            attach: None
        }
    );
}

#[test]
fn host_preface_matches_guest_parser() {
    for speed in [Speed::Full, Speed::High, Speed::Super] {
        assert_eq!(parse_preface(&encode_preface(speed)), Ok(speed));
    }
    assert_eq!(
        encode_preface(Speed::Full),
        [b'W', b'S', b'U', b'1', 0, 1, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0]
    );
    assert_eq!(Speed::from_winusb(4), Some(Speed::Super));
    assert_eq!(Speed::from_winusb(1), None);
}

#[test]
fn preface_errors() {
    let good = encode_preface(Speed::Full);
    let mut p = good;
    p[3] = b'2';
    assert_eq!(parse_preface(&p), Err(PrefaceError::BadMagic));
    let mut p = good;
    p[7] = 2;
    assert_eq!(parse_preface(&p), Err(PrefaceError::WrongDevice(0x10002)));
    let mut p = good;
    p[15] = 1;
    assert_eq!(parse_preface(&p), Err(PrefaceError::Reserved(1)));
    let mut p = good;
    p[11] = 4;
    assert_eq!(parse_preface(&p), Err(PrefaceError::BadSpeed(4)));
    let mut reader = PrefaceReader::new();
    assert_eq!(reader.push(&good[..5]), 5);
    assert_eq!(reader.missing(), 11);
    assert_eq!(reader.finish(), Err(PrefaceError::Truncated(5)));
    assert_eq!(reader.push(&good[5..]), 11);
    assert_eq!(reader.push(&good), 0);
    assert_eq!(reader.finish(), Ok(Speed::Full));
    assert!(PrefaceError::Truncated(5).to_string().contains('5'));
}

#[test]
fn vhci_status_parsing_edges() {
    let ok = status(None, 16);
    assert_eq!(free_port(&ok, Speed::Full), Some(0));
    assert_eq!(free_port(&ok, Speed::Super), Some(8));
    // Wrong header, trailing data, missing final newline, swapped hubs, wrong port numbers.
    assert_eq!(
        free_port(&ok.replacen("hub port sta", "hub port stx", 1), Speed::Full),
        None
    );
    assert_eq!(free_port(&format!("{ok}x"), Speed::Full), None);
    assert_eq!(free_port(ok.trim_end_matches('\n'), Speed::Full), None);
    assert_eq!(free_port(&ok.replacen("hs  0000", "ss  0000", 1), Speed::Full), None);
    assert_eq!(free_port(&ok.replacen("hs  0001", "hs  0002", 1), Speed::Full), None);
    assert_eq!(
        free_port(&ok.replacen("hs  0001 004", "hs  0001 -04", 1), Speed::Full),
        None
    );
    assert_eq!(free_port(&ok.replacen("hs  0001", "hsx 0001", 1), Speed::Full), None);
    // A row longer than fgets' 128-byte buffer is refused.
    let long = ok.replacen("0-0\n", &format!("0-0{}\n", " ".repeat(120)), 1);
    assert_eq!(free_port(&long, Speed::Full), None);
    assert_eq!(free_port("", Speed::Full), None);
    assert_eq!(wsu1::PORT, 0x5753_5542);
}
