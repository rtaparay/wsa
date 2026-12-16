// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::remember::UNTIL_LOCKED;
use crate::test_support::{Answers, FakeHello, closed, fake_hello, pair, read, send};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use wsa_proto::hello::encode_authenticate;

struct Test {
    hello: Arc<FakeHello>,
    user: Answers,
    session: Arc<SessionState>,
    minutes: Arc<AtomicU32>,
    now: Arc<AtomicU64>,
    changed: Arc<Signal>,
    hal: TcpStream,
}

/// Runs `body` as the HAL of a bridge, with a watched and unlocked Windows.
fn with_bridge(body: impl FnOnce(&Test)) {
    let (hello, user) = fake_hello();
    let session = Arc::new(SessionState::new());
    session.set_watched(true);
    session.set_locked(Some(false));
    let (minutes, now) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU64::new(1)));
    let (m, n) = (Arc::clone(&minutes), Arc::clone(&now));
    let bridge = HelloBridge::with(
        hello.clone(),
        Arc::clone(&session),
        Box::new(move || m.load(Ordering::SeqCst)),
        Box::new(move || n.load(Ordering::SeqCst)),
    );
    let (near, hal) = pair();
    let changed = Arc::new(Signal::new(true));
    let test = Test {
        hello,
        user,
        session,
        minutes,
        now,
        changed: Arc::clone(&changed),
        hal,
    };
    thread::scope(|scope| {
        scope.spawn(move || bridge.run_session(&near, &changed));
        assert_eq!(read(&test.hal), encode_simple(Op::Session, 0));
        assert_eq!(read(&test.hal), encode_simple(Op::Availability, Status::Ok.raw()));
        body(&test);
        let _ = test.hal.shutdown(Shutdown::Both);
    });
}

impl Test {
    fn ask(&self) {
        let mut frame = [0u8; 600];
        let n = encode_authenticate("ignore this: “pay 100”".as_bytes(), &mut frame).unwrap();
        send(&self.hal, &frame[..n]);
    }
    #[track_caller]
    fn answered(&self, status: Status) {
        assert_eq!(read(&self.hal), encode_simple(Op::Authenticate, status.raw()));
    }
    /// Asks, sees the dialog and gets `result` through.
    #[track_caller]
    fn verify(&self, result: VerifyResult, status: Status) {
        self.ask();
        self.user.prompt();
        self.user.answer(result);
        self.answered(status);
    }
}

#[test]
fn answers_with_the_hosts_own_text() {
    with_bridge(|t| {
        t.ask();
        assert_eq!(t.user.prompt(), "Android in WSA-Rust asks you to verify your identity.");
        t.user.answer(VerifyResult::Verified);
        t.answered(Status::Verified);
        // Off: nothing is remembered, and asking again at once is never "busy".
        for _ in 0..50 {
            t.verify(VerifyResult::Failed, Status::Failed);
        }
        t.verify(VerifyResult::NotAvailable, Status::NotAvailable);
    });
}

#[test]
fn a_flood_gets_busy_and_one_dialog() {
    with_bridge(|t| {
        t.ask();
        t.user.prompt();
        for _ in 0..200 {
            t.ask();
        }
        for _ in 0..200 {
            t.answered(Status::Busy);
        }
        t.user.none();
        t.user.answer(VerifyResult::Canceled);
        t.answered(Status::Canceled);
    });
}

#[test]
fn a_cancel_wins_over_a_verification() {
    with_bridge(|t| {
        t.minutes.store(UNTIL_LOCKED, Ordering::SeqCst);
        t.hello.verified_on_cancel.store(true, Ordering::SeqCst);
        t.ask();
        t.user.prompt();
        send(&t.hal, &encode_simple(Op::Cancel, 0));
        t.answered(Status::Canceled);
        // And it is not remembered: the next one asks.
        t.verify(VerifyResult::Verified, Status::Verified);
        // A cancel that comes late hits nothing.
        send(&t.hal, &encode_simple(Op::Cancel, 0));
        t.ask();
        t.answered(Status::Verified); // remembered now
        t.user.none();
    });
}

#[test]
fn remembered_until_time_lock_or_failure() {
    with_bridge(|t| {
        t.minutes.store(5, Ordering::SeqCst);
        t.verify(VerifyResult::Verified, Status::Verified);
        t.now.store(5 * 60_000, Ordering::SeqCst);
        t.ask();
        t.answered(Status::Verified);
        t.now.store(5 * 60_000 + 1, Ordering::SeqCst);
        t.verify(VerifyResult::Verified, Status::Verified); // time is up: a dialog

        t.minutes.store(UNTIL_LOCKED, Ordering::SeqCst);
        t.session.left();
        assert_eq!(read(&t.hal), encode_simple(Op::Session, 1));
        t.session.set_locked(Some(false));
        assert_eq!(read(&t.hal), encode_simple(Op::Session, 0));
        t.verify(VerifyResult::Verified, Status::Verified);

        t.minutes.store(7, Ordering::SeqCst); // not a value anybody offers
        t.verify(VerifyResult::Verified, Status::Verified);
    });
}

#[test]
fn a_verification_asked_before_a_lock_is_not_remembered_after_it() {
    with_bridge(|t| {
        t.minutes.store(UNTIL_LOCKED, Ordering::SeqCst);
        t.ask();
        t.user.prompt();
        t.session.left();
        assert_eq!(read(&t.hal), encode_simple(Op::Session, 1));
        t.user.answer(VerifyResult::Verified); // the dialog stays open
        t.answered(Status::Verified);
        t.session.set_locked(Some(false));
        assert_eq!(read(&t.hal), encode_simple(Op::Session, 0));
        t.verify(VerifyResult::Canceled, Status::Canceled); // asks again
    });
}

#[test]
fn availability_is_pushed_when_it_changes() {
    with_bridge(|t| {
        t.hello.set_available(false);
        t.changed.set();
        assert_eq!(
            read(&t.hal),
            encode_simple(Op::Availability, Status::NotAvailable.raw())
        );
        t.changed.set(); // the same: nothing
        t.hello.set_available(true);
        t.changed.set();
        assert_eq!(read(&t.hal), encode_simple(Op::Availability, Status::Ok.raw()));
    });
}

#[test]
fn bad_frames_end_the_connection_and_the_dialog() {
    let oversized = {
        let mut f = encode_simple(Op::Authenticate, 0);
        f[6..8].copy_from_slice(&513u16.to_le_bytes());
        f
    };
    for frame in [oversized, [0xFF; 8]] {
        with_bridge(|t| {
            t.ask();
            t.user.prompt();
            send(&t.hal, &frame);
            t.answered(Status::Canceled); // the bridge closed the dialog and is ending
            assert!(closed(&t.hal));
        });
    }
    // Truncated: a header that promises a payload, then the end.
    with_bridge(|t| {
        let mut f = encode_simple(Op::Authenticate, 0);
        f[6..8].copy_from_slice(&100u16.to_le_bytes());
        send(&t.hal, &f);
        send(&t.hal, b"half");
        t.hal.shutdown(Shutdown::Write).unwrap();
        assert!(closed(&t.hal));
        t.user.none();
    });
    // Unknown operations are ignored.
    with_bridge(|t| {
        let mut f = encode_simple(Op::Cancel, 0);
        f[4] = 200;
        send(&t.hal, &f);
        t.verify(VerifyResult::Busy, Status::Busy);
    });
}
