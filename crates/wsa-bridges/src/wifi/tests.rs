// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::test_support::pair;
use std::net::TcpStream;
use std::sync::Mutex;

#[test]
fn standards_and_channels() {
    assert_eq!([7, 8, 9, 10, 11].map(standard), [4, 5, 7, 6, 8]);
    assert_eq!([2, 4, 5, 6].map(standard), [1; 4]);
    assert_eq!([0, 1, 3, 12, -1].map(standard), [0; 5]);
    assert_eq!(channel_frequency(1), 2412);
    assert_eq!(channel_frequency(6), 2437);
    assert_eq!(channel_frequency(13), 2472);
    assert_eq!(channel_frequency(14), 2484);
    assert_eq!(channel_frequency(36), 5180);
    assert_eq!(channel_frequency(177), 5885);
    assert_eq!([0, 15, 31, 178].map(channel_frequency), [0; 4]);
    assert_eq!(rssi_from_quality(0), -100);
    assert_eq!(rssi_from_quality(100), -50);
    assert_eq!(rssi_from_quality(57), -72);
}

#[test]
fn changed_ignores_small_signal_moves() {
    let a = wired_connection();
    assert!(!changed(&a, &a));
    assert!(!changed(&Connection { rssi: -52, ..a }, &a));
    assert!(changed(&Connection { rssi: -53, ..a }, &a));
    assert!(changed(&Connection { rssi: -47, ..a }, &a));
    assert!(changed(&Connection { link_mbps: 1, ..a }, &a));
    assert!(changed(
        &Connection {
            rssi: -51,
            frequency: 1,
            ..a
        },
        &a
    ));
}

#[test]
fn whole_elements_never_cuts_an_element() {
    assert_eq!(whole_elements(&[]), 0);
    assert_eq!(whole_elements(&[0]), 0);
    assert_eq!(whole_elements(&[0, 2, 1, 2, 3, 1]), 4);
    assert_eq!(whole_elements(&[0, 2, 1, 2, 3, 1, 9]), 7);
    let mut long = Vec::new();
    for _ in 0..20 {
        long.extend_from_slice(&[221, 255]);
        long.extend_from_slice(&[0; 255]);
    }
    assert_eq!(whole_elements(&long), 15 * 257, "at most 4096 bytes, whole elements");
}

#[test]
fn ages() {
    let now = 134_000_000_000_000_000u64;
    assert_eq!(age_ms(0, now), 0);
    assert_eq!(age_ms(now + 1, now), 0);
    assert_eq!(age_ms(now - 12_340_000, now), 1234);
    assert_eq!(age_ms(now - 3600 * 1000 * 10_000, now), 3_600_000);
    assert_eq!(age_ms(now - 3600 * 1000 * 10_000 - 10_000, now), 0);
}

fn bss(last: u8) -> Bss {
    Bss {
        rssi: -60,
        frequency: 5180,
        age_ms: 0,
        capability: 0x11,
        ie_length: 99,
        bssid: [1, 2, 3, 4, 5, last],
        ssid_length: 1,
        reserved: 0,
        ssid: [b'x'; 32],
    }
}

#[test]
fn scan_list_dedupes_and_respects_limits() {
    let mut scan = ScanList::new();
    assert!(scan.add(&bss(1), &[0, 1, b'x']));
    assert!(scan.add(&bss(1), &[]), "the same access point twice: kept once");
    assert_eq!(scan.len(), 1);
    let records: Vec<_> = wsa_proto::wifi::decode_scan(scan.payload()).unwrap().collect();
    assert_eq!(records[0].0.ie_length, 3);
    assert_eq!(records[0].1, &[0, 1, b'x']);
    for i in 0..300u32 {
        let mut b = bss(0);
        b.bssid[2..6].copy_from_slice(&i.to_be_bytes());
        b.bssid[0] = 9;
        if !scan.add(&b, &[]) {
            break;
        }
    }
    assert_eq!(scan.len(), MAX_BSS as usize);
    assert!(!scan.add(&bss(200), &[]));
    let mut big = ScanList::new();
    let ies = vec![0u8; 4096];
    let mut n = 0u32;
    loop {
        let mut b = bss(0);
        b.bssid[2..6].copy_from_slice(&n.to_be_bytes());
        if !big.add(&b, &ies) {
            break;
        }
        n += 1;
    }
    assert!(big.payload().len() <= MAX_PAYLOAD as usize);
    assert_eq!(n as usize, MAX_PAYLOAD as usize / (Bss::SIZE + 4096));
}

#[test]
fn wired_network_is_virtwifi() {
    let c = wired_connection();
    assert_eq!(c.ssid(), b"VirtWifi");
    assert!(Connection::decode(&c.encode()).is_ok());
    let mut scan = ScanList::new();
    add_wired(&mut scan);
    let records: Vec<_> = wsa_proto::wifi::decode_scan(scan.payload()).unwrap().collect();
    assert_eq!(records.len(), 1);
    let (b, ies) = &records[0];
    assert_eq!(
        (b.ssid(), b.frequency, b.capability, b.bssid),
        (&b"VirtWifi"[..], 2437, 1, WIRED_BSSID)
    );
    assert_eq!(&ies[..10], b"\x00\x08VirtWifi");
    assert_eq!(&ies[ies.len() - 3..], &[3, 1, 6]);
}

struct FakeWifi {
    connection: Mutex<Option<Connection>>,
    scan: ScanStart,
    scans_started: Mutex<u32>,
}

impl WifiSource for &FakeWifi {
    fn connection(&mut self) -> Option<Connection> {
        *self.connection.lock().unwrap()
    }
    fn scan_payload(&mut self) -> Vec<u8> {
        let mut s = ScanList::new();
        if self.connection().is_none() {
            add_wired(&mut s);
        }
        s.add(&bss(7), &[]);
        s.payload().to_vec()
    }
    fn start_scan(&mut self) -> ScanStart {
        *self.scans_started.lock().unwrap() += 1;
        self.scan
    }
}

fn frame(s: &TcpStream) -> (Type, Vec<u8>) {
    let mut h = [0u8; Header::SIZE];
    assert!(read_exact(s, &mut h));
    let h = Header::decode(&h).unwrap();
    let mut p = vec![0u8; h.length as usize];
    assert!(read_exact(s, &mut p));
    (h.kind().unwrap(), p)
}

#[test]
fn session_sends_connection_scan_and_answers_requests() {
    let fake = FakeWifi {
        connection: Mutex::new(None),
        scan: ScanStart::NoInterface,
        scans_started: Mutex::new(0),
    };
    let signals = new_signals();
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &mut &fake, &signals));
        // At once: the connection (VirtWifi without Wi-Fi), then the list.
        let (t, p) = frame(&android);
        assert_eq!(t, Type::Connection);
        assert_eq!(Connection::decode(&p).unwrap().ssid(), b"VirtWifi");
        let (t, p) = frame(&android);
        assert_eq!(t, Type::Scan);
        assert_eq!(wsa_proto::wifi::decode_scan(&p).unwrap().count(), 2);

        // A small signal change is not sent; a real one is.
        let mut home = wired_connection();
        home.ssid[..4].copy_from_slice(b"home");
        home.ssid_length = 4;
        *fake.connection.lock().unwrap() = Some(home);
        signals.set(CHANGED);
        let (t, p) = frame(&android);
        assert_eq!(
            (t, Connection::decode(&p).unwrap().ssid()),
            (Type::Connection, &b"home"[..])
        );
        *fake.connection.lock().unwrap() = Some(Connection { rssi: -51, ..home });
        signals.set(CHANGED);

        // A scan request without an interface: the list is the answer.
        let request = Header::new(Type::ScanRequest, 0).encode();
        assert!(write_all(&android, &request));
        let (t, p) = frame(&android);
        assert_eq!(t, Type::Scan, "no Connection frame for the 1 dB move");
        assert_eq!(
            wsa_proto::wifi::decode_scan(&p).unwrap().count(),
            1,
            "connected: no VirtWifi"
        );
        signals.set(SCAN_FAILED);
        assert_eq!(frame(&android).0, Type::ScanFailed);

        // A request with a payload is not one: the session ends.
        assert!(write_all(&android, &Header::new(Type::ScanRequest, 1).encode()));
        worker.join().unwrap();
        assert_eq!(*fake.scans_started.lock().unwrap(), 1);
    });
}

#[test]
fn refused_scans_fail_and_the_session_ends_when_android_goes() {
    let fake = FakeWifi {
        connection: Mutex::new(None),
        scan: ScanStart::Refused,
        scans_started: Mutex::new(0),
    };
    let signals = new_signals();
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &mut &fake, &signals));
        let _ = frame(&android);
        let _ = frame(&android);
        assert!(write_all(&android, &Header::new(Type::ScanRequest, 0).encode()));
        assert_eq!(frame(&android).0, Type::ScanFailed);
        android.shutdown_send();
        worker.join().unwrap();
    });
}

#[test]
#[ignore = "reads this PC's real Wi-Fi through WlanApi (may need the location permission)"]
fn reads_real_wifi() {
    let mut wlan = Wlan::open(new_signals());
    println!("{:?}", wlan.connection());
    println!("{} bytes of access points", wlan.scan_payload().len());
}
