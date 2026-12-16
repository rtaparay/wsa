// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::test_support::{eventually, pair, read, send};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

/// A window that types `tries`, one after each answer, and records what Android said.
struct Window {
    keys: HoldKeys,
    tries: Vec<&'static str>,
    outcome: Option<Outcome>,
    events: Mutex<Vec<LockEvent>>,
    kinds: Mutex<Vec<CredentialKind>>,
    shut_down: AtomicUsize,
}

fn stores(name: &str) -> [Store; 2] {
    ["client", "own"].map(|part| {
        let path = format!(r"Software\KVC\WSA-Test-Lock-{name}-{part}-{}", std::process::id());
        Store::new(RegRoot::CurrentUser, &path)
    })
}

impl Window {
    fn new(name: &str, tries: &[&'static str], outcome: Option<Outcome>) -> Self {
        let [client, own] = stores(name);
        Self {
            keys: HoldKeys::new(client, own),
            tries: tries.to_vec(),
            outcome,
            events: Mutex::default(),
            kinds: Mutex::default(),
            shut_down: AtomicUsize::new(0),
        }
    }
}

impl LockEnv for Window {
    fn hold(&self) -> HeartbeatHold {
        HeartbeatHold::new(self.keys.clone())
    }
    fn ask(&self, kind: CredentialKind, link: &LockLink<'_>) -> Outcome {
        lock_of(&self.kinds).push(kind);
        if let Some(outcome) = self.outcome {
            return outcome;
        }
        let (sender, events) = mpsc::channel();
        link.listen(move |event| {
            let _ = sender.send(event);
        });
        let mut tries = self.tries.iter();
        let mut type_next = || {
            if let Some(text) = tries.next() {
                let wide: Vec<u16> = text.encode_utf16().collect();
                assert!(link.verify(&Secret::from_utf16(&wide)));
            }
        };
        type_next();
        loop {
            let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
            lock_of(&self.events).push(event);
            match event {
                LockEvent::Unlocked => return Outcome::Unlocked,
                LockEvent::Ended => return Outcome::Ended,
                _ => type_next(),
            }
        }
    }
    fn shut_down(&self) {
        self.shut_down.fetch_add(1, Ordering::SeqCst);
    }
}

fn run(window: &Window, name: &str, android: impl FnOnce(&TcpStream)) {
    let (near, far) = pair();
    thread::scope(|scope| {
        scope.spawn(|| run_session(&near, window));
        android(&far);
        let _ = far.shutdown(Shutdown::Both);
    });
    for store in stores(name) {
        assert!(!store.exists("KGDBEnabled") && !store.exists("HeartbeatHold"));
        store.remove_key();
    }
}

#[test]
fn asks_until_android_is_unlocked() {
    let window = Window::new("unlock", &["1111", "2222", "3333", "żółw"], None);
    run(&window, "unlock", |android| {
        send(android, &[LOCKED, CredentialKind::Password as u8]);
        for answer in [WRONG, THROTTLED, b'?'] {
            assert_eq!(read::<3>(android), [b'V', 4, 0]);
            let _: [u8; 4] = read(android);
            send(android, &[answer]);
        }
        assert_eq!(read::<3>(android), [b'V', 7, 0]);
        assert_eq!(&read::<7>(android), "żółw".as_bytes());
        assert!(stores("unlock")[0].exists("KGDBEnabled"), "held while locked");
        send(android, &[VERIFIED, UNLOCKED, BOOTED]);
        eventually("WsaClient's check comes back", || {
            !stores("unlock")[0].exists("KGDBEnabled")
        });
    });
    assert_eq!(
        *lock_of(&window.events),
        [
            LockEvent::Wrong,
            LockEvent::Throttled,
            LockEvent::Error,
            LockEvent::Unlocked
        ]
    );
    assert_eq!(*lock_of(&window.kinds), [CredentialKind::Password], "one window");
}

#[test]
fn an_unlocked_start_asks_nothing() {
    let window = Window::new("unlocked", &[], None);
    run(&window, "unlocked", |android| {
        // A lock that does not come at the start is not a question.
        send(android, &[UNLOCKED, LOCKED, b'P']);
        thread::sleep(Duration::from_millis(20));
    });
    assert!(lock_of(&window.kinds).is_empty());
}

#[test]
fn wsa_ending_closes_the_window() {
    let window = Window::new("ended", &[], None);
    run(&window, "ended", |android| send(android, &[LOCKED, b'P']));
    assert_eq!(*lock_of(&window.events), [LockEvent::Ended]);
}

#[test]
fn shutting_down_and_a_window_that_fails_do_not_ask_again() {
    for (name, outcome, times) in [
        ("shutdown", Outcome::ShutDown, 1),
        ("nowindow", Outcome::NoWindow(5), 0),
    ] {
        let window = Window::new(name, &[], Some(outcome));
        run(&window, name, |android| {
            send(android, &[LOCKED, b'T']);
            eventually("asked", || lock_of(&window.kinds).len() == 1);
            // The connection stays open until Android ends it, whatever it sends.
            send(android, &[WRONG; 5000]);
            android.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            let error = std::io::Read::read(&mut &*android, &mut [0]).unwrap_err();
            assert!(matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ));
        });
        assert_eq!(window.shut_down.load(Ordering::SeqCst), times);
        assert_eq!(*lock_of(&window.kinds), [CredentialKind::Pattern]);
    }
}

#[test]
fn an_unknown_kind_is_a_password_and_truncated_starts_are_nothing() {
    let window = Window::new("kind", &[], Some(Outcome::Ended));
    run(&window, "kind", |android| {
        send(android, &[LOCKED, 0xEE]);
        eventually("asked", || !lock_of(&window.kinds).is_empty());
    });
    assert_eq!(*lock_of(&window.kinds), [CredentialKind::Password]);
    let window = Window::new("cut", &[], None);
    run(&window, "cut", |android| send(android, &[LOCKED]));
    assert!(lock_of(&window.kinds).is_empty());
}

#[test]
fn only_possible_credentials_are_tried() {
    use CredentialKind::{Password, Pattern, Pin};
    assert!(acceptable(Pin, b"0000") && !acceptable(Pin, b"12a4") && !acceptable(Pin, "１２".as_bytes()));
    assert!(acceptable(Pattern, b"1236") && !acceptable(Pattern, b"123") && !acceptable(Pattern, b"1123"));
    assert!(acceptable(Password, "ż x".as_bytes()));
    for kind in [Pin, Password, Pattern] {
        assert!(!acceptable(kind, b""));
        assert!(!acceptable(kind, &[b'1'; MAX_CREDENTIAL + 1]));
    }
}

#[test]
fn secrets_do_not_print_and_take_any_text() {
    let secret = Secret::from_utf16(&[0x41, 0xD800, 0x42, 0xD83D, 0xDE00]);
    assert_eq!(secret.bytes(), "A\u{FFFD}B😀".as_bytes());
    assert_eq!(format!("{secret:?}"), "Secret");
    let mut data = [1u16, 2, 3];
    wipe(&mut data);
    assert_eq!(data, [0; 3]);
}

#[test]
fn early_events_wait_for_the_window_but_not_without_end() {
    let link = LockLink::new(|_| false);
    for _ in 0..1000 {
        link.deliver(LockEvent::Wrong);
    }
    link.deliver(LockEvent::Ended);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    link.listen(move |event| lock_of(&sink).push(event));
    assert_eq!(lock_of(&seen).len(), LockLink::MAX_EARLY);
    assert_eq!(lock_of(&seen).last(), Some(&LockEvent::Ended));
    link.stop_listening();
    link.deliver(LockEvent::Wrong);
    assert_eq!(lock_of(&seen).len(), LockLink::MAX_EARLY);
    assert!(!link.verify(&Secret::from(vec![])));
}

#[test]
fn the_pause_counts_every_second_down() {
    let start = Instant::now();
    let pause = RetryPause::new(start);
    let at = |ms: u64| pause.seconds_left(start + Duration::from_millis(ms));
    assert_eq!(at(0), Some(30));
    assert_eq!(at(999), Some(30));
    assert_eq!(at(1000), Some(29));
    assert_eq!(at(29_999), Some(1));
    assert_eq!(at(30_000), None);
    assert!(RetryPause::message(12).ends_with(" (12)"));
}
