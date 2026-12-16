// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::read_exact;
use crate::io::test_support::pair;
use wsa_hyperv::StopSource;

fn reader(name: &str) -> Reader {
    Reader {
        name: name.into(),
        kind: wsa_nci::reader_kind(name),
    }
}

#[test]
fn watched_readers_follow_the_selection() {
    let readers = [
        reader("ACS ACR122U PICC Interface 0"),
        reader("Alcorlink USB Smart Card Reader 0"),
        reader("Microsoft Virtual Smart Card 0"),
        reader("Identiv CL Reader 1"),
    ];
    assert_eq!(
        watched_readers(&readers, ""),
        ["ACS ACR122U PICC Interface 0", "Identiv CL Reader 1"]
    );
    assert_eq!(
        watched_readers(&readers, "Alcorlink USB Smart Card Reader 0"),
        ["Alcorlink USB Smart Card Reader 0"]
    );
    assert!(
        watched_readers(&readers, "Microsoft Virtual Smart Card 0").is_empty(),
        "never an excluded one"
    );
    assert!(watched_readers(&readers, "missing").is_empty());
}

#[test]
fn observe_keeps_the_previous_reader() {
    let present = STATE_PRESENT | (3 << 16);
    let none = Observation::default();
    assert_eq!(observe([("a", 0x10), ("b", 0x10)], &none), none);
    let first = observe([("a", present), ("b", STATE_PRESENT | (5 << 16))], &none);
    assert_eq!(
        first,
        Observation {
            reader: "a".into(),
            insertions: 3
        }
    );
    let b = Observation {
        reader: "b".into(),
        insertions: 5,
    };
    assert_eq!(observe([("a", present), ("b", STATE_PRESENT | (5 << 16))], &b), b);
    // Present but mute, exclusive or unavailable: not usable.
    for bad in [0x200, 0x80, 0x08, 0x04, 0x10] {
        assert_eq!(observe([("a", STATE_PRESENT | bad)], &none), none, "{bad:#x}");
    }
    // Present with "in use" (0x100) or "changed" still counts.
    assert_eq!(observe([("a", STATE_PRESENT | 0x100 | 0x2)], &none).reader, "a");
}

/// A card reader with one ISO-DEP card in "R1" that answers every APDU with 90 00.
#[derive(Default)]
struct FakeReader {
    connected: Option<String>,
    log: Arc<Mutex<Vec<String>>>,
}

impl CardReader for FakeReader {
    fn connect(&mut self, reader: &str) -> Option<Vec<u8>> {
        self.log.lock().unwrap().push(format!("connect {reader}"));
        (reader == "R1 PICC").then(|| {
            self.connected = Some(reader.into());
            vec![0x3b, 0x80, 0x80, 0x01, 0x01]
        })
    }
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        self.log.lock().unwrap().push(format!("apdu {:02x?}", apdu));
        self.connected.as_ref().map(|_| {
            if apdu == wsa_nci::card::GET_UID {
                vec![1, 2, 3, 4, 0x90, 0]
            } else {
                vec![0x90, 0]
            }
        })
    }
    fn disconnect(&mut self) {
        self.connected = None;
        self.log.lock().unwrap().push("disconnect".into());
    }
}

fn packet(s: &std::net::TcpStream) -> Vec<u8> {
    let mut h = [0u8; 3];
    assert!(read_exact(s, &mut h));
    let mut p = vec![0u8; usize::from(h[2])];
    assert!(read_exact(s, &mut p));
    [h.to_vec(), p].concat()
}

#[test]
fn session_answers_nci_and_reports_card_arrivals() {
    let shared = Arc::new(SessionShared::new());
    let log = Arc::new(Mutex::new(Vec::new()));
    let source = StopSource::new();
    let (host, android) = pair();
    std::thread::scope(|s| {
        let fake = FakeReader {
            connected: None,
            log: Arc::clone(&log),
        };
        let token = source.token();
        let (host, shared2) = (&host, &shared);
        let worker = s.spawn(move || session(host, fake, shared2, &token));
        // CORE_RESET_CMD (keep config), split across two writes: one response, one notification.
        assert!(write_all(&android, &[0x20, 0x00]));
        assert!(write_all(&android, &[0x01, 0x01]));
        let rsp = packet(&android);
        assert_eq!(&rsp[..3], &[0x40, 0x00, rsp[2]]);
        assert_eq!(rsp[3], 0, "STATUS_OK");
        let ntf = packet(&android);
        assert_eq!(ntf[0] & 0xe0, 0x60, "CORE_RESET_NTF");
        // A card arrives: the controller opens it through the fake reader (UID read: contactless).
        shared.publish(Observation {
            reader: "R1 PICC".into(),
            insertions: 1,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !log.lock().unwrap().iter().any(|l| l.starts_with("apdu")) {
            assert!(std::time::Instant::now() < deadline, "the card was not opened");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(log.lock().unwrap()[0], "connect R1 PICC");
        // The same observation again changes nothing; the stop ends the session.
        shared.publish(Observation {
            reader: "R1 PICC".into(),
            insertions: 1,
        });
        source.request_stop();
        worker.join().unwrap();
    });
    assert_eq!(
        log.lock().unwrap().last().unwrap(),
        "disconnect",
        "the card is left when the session ends"
    );
}

#[test]
fn session_ends_when_the_guest_goes() {
    let shared = Arc::new(SessionShared::new());
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, FakeReader::default(), &shared, &StopToken::never()));
        android.shutdown_send();
        worker.join().unwrap();
    });
}

#[test]
fn session_drops_a_guest_that_stops_reading() {
    let shared = Arc::new(SessionShared::new());
    let (host, android) = pair();
    // Many commands, none of the answers read: the session ends once MAX_QUEUE answers wait (the
    // TCP buffers take some first, so many more are sent than the cap).
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, FakeReader::default(), &shared, &StopToken::never()));
        let reset = [0x20u8, 0x00, 0x01, 0x01];
        let mut burst = Vec::new();
        for _ in 0..2000 {
            burst.extend_from_slice(&reset);
        }
        let mut sent = 0;
        while !worker.is_finished() && sent < 200 {
            if !write_all(&android, &burst) {
                break;
            }
            sent += 1;
        }
        worker.join().unwrap();
    });
}

#[test]
#[ignore = "lists this PC's real PC/SC readers (opens no card)"]
fn lists_real_readers() {
    println!("{:?}", list_readers());
}
