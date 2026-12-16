// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::test_support::{Answers, FakeHello, closed, eventually, fake_hello, pair, read, send};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use wsa_proto::elevation::{DAEMON_MAX_SHOWN, MAX_PAYLOAD, encode_cancel};

#[derive(Default)]
struct Host {
    off: AtomicBool,
    pending: AtomicBool,
    confirmed: Mutex<Vec<(RootMode, bool)>>,
    notices: Mutex<Vec<String>>,
    apk: Mutex<Option<StoredApk>>,
}

impl RootHost for Host {
    fn enabled(&self) -> bool {
        !self.off.load(Ordering::SeqCst)
    }
    fn off_pending(&self, _: RootMode) -> bool {
        self.pending.load(Ordering::SeqCst)
    }
    fn confirm(&self, mode: RootMode, on_in_android: bool) {
        lock_of(&self.confirmed).push((mode, on_in_android));
    }
    fn verified_apk(&self, _: RootMode) -> Option<StoredApk> {
        lock_of(&self.apk).clone()
    }
    fn notice(&self, title: &str, text: &str) {
        lock_of(&self.notices).push(format!("{title}: {text}"));
    }
}

struct Test {
    hello: Arc<FakeHello>,
    user: Answers,
    session: Arc<SessionState>,
    host: Arc<Host>,
    bridge: ElevationBridge,
}

impl Test {
    fn new(limits: Limits) -> Self {
        let (hello, user) = fake_hello();
        let session = Arc::new(SessionState::new());
        let host = Arc::new(Host::default());
        let bridge = ElevationBridge::new(hello.clone(), Arc::clone(&session), host.clone(), limits);
        Self {
            hello,
            user,
            session,
            host,
            bridge,
        }
    }

    /// Runs `daemon` against a session; the session must end when the daemon's side does.
    fn run(&self, mode: Mode, daemon: impl FnOnce(&TcpStream)) {
        let (near, far) = pair();
        thread::scope(|scope| {
            let bridge = &self.bridge;
            scope.spawn(move || bridge.run_session(&near, mode)); // closes its end when it returns
            daemon(&far);
            let _ = far.shutdown(Shutdown::Both);
        });
    }

    /// As [`Test::run`] with plain root on: `Config` is read already.
    fn ask(&self, daemon: impl FnOnce(&TcpStream)) {
        self.run(Mode::default(), |android| {
            assert_eq!(read(android), encode_config(0));
            daemon(android);
        });
    }
}

/// Limits that the test does not reach.
fn patient() -> Limits {
    Limits {
        refusals: usize::MAX,
        ..Limits::default()
    }
}

fn request(id: u32, uid: u32, packages: &[u8], command: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 4096];
    let r = Request {
        id,
        uid,
        packages,
        command,
    };
    let n = r.encode(&mut out).unwrap();
    out.truncate(n);
    out
}

fn plain(id: u32) -> Vec<u8> {
    request(id, 10123, b"com.example", b"id -u")
}

#[track_caller]
fn answered(android: &TcpStream, status: Status, id: u32) {
    assert_eq!(read(android), encode_answer(status, id));
}

#[test]
fn only_verified_grants() {
    let t = Test::new(patient());
    t.ask(|android| {
        for (id, (result, status)) in (1u32..).zip([
            (VerifyResult::Verified, Status::Granted),
            (VerifyResult::Canceled, Status::Denied),
            (VerifyResult::Failed, Status::Denied),
            (VerifyResult::NotAvailable, Status::NotAvailable),
            (VerifyResult::Busy, Status::Busy),
        ]) {
            send(android, &plain(id));
            let prompt = t.user.prompt();
            assert!(
                prompt.contains("com.example (uid 10123) wants to run as root: “id -u”"),
                "{prompt}"
            );
            t.user.answer(result);
            answered(android, status, id);
        }
    });
    assert_eq!(
        *lock_of(&t.host.notices),
        ["Root granted: com.example (uid 10123) runs as root: “id -u”"]
    );
}

#[test]
fn asking_again_at_once_is_never_busy() {
    let t = Test::new(Limits::default());
    t.ask(|android| {
        for id in 0..100 {
            send(android, &plain(id));
            t.user.prompt();
            t.user.answer(VerifyResult::Verified);
            answered(android, Status::Granted, id);
        }
    });
}

#[test]
fn a_flood_gets_busy_and_one_dialog() {
    let t = Test::new(Limits::default());
    t.ask(|android| {
        send(android, &plain(1));
        t.user.prompt();
        for id in 2..500 {
            send(android, &plain(id));
            answered(android, Status::Busy, id);
        }
        t.user.none();
        t.user.answer(VerifyResult::Verified);
        answered(android, Status::Granted, 1);
    });
}

#[test]
fn an_app_that_keeps_asking_is_refused_without_a_dialog() {
    let t = Test::new(Limits {
        refusals: 3,
        window: Duration::from_secs(2),
        ..Limits::default()
    });
    for id in 1..=3 {
        // Reconnecting does not help.
        t.ask(|android| {
            send(android, &plain(id));
            t.user.prompt();
            t.user.answer(VerifyResult::Canceled);
            answered(android, Status::Denied, id);
        });
    }
    t.ask(|android| {
        send(android, &plain(4));
        answered(android, Status::Denied, 4);
        t.user.none();
        // Another app is still asked about.
        send(android, &request(5, 10999, b"com.other", b""));
        assert!(t.user.prompt().contains("com.other (uid 10999)"));
        t.user.answer(VerifyResult::Verified);
        answered(android, Status::Granted, 5);
        thread::sleep(Duration::from_millis(2100));
        send(android, &plain(6));
        t.user.prompt();
        t.user.answer(VerifyResult::Verified);
        answered(android, Status::Granted, 6);
    });
}

#[test]
fn refusals_are_counted_by_app_and_bounded() {
    let limits = Limits::default();
    let mut r = Refusals::default();
    let start = Instant::now();
    for _ in 0..limits.refusals {
        assert!(!r.too_many(1, &limits, start));
        r.refused(1, start);
    }
    assert!(r.too_many(1, &limits, start) && !r.too_many(2, &limits, start));
    assert!(!r.too_many(1, &limits, start + limits.window));
    for uid in 0..100_000 {
        r.refused(uid, start);
    }
    assert_eq!(r.0.len(), Refusals::MAX);
    r.refused(7, start);
    r.granted(7);
    assert!(!r.0.iter().any(|&(uid, _)| uid == 7));
}

#[test]
fn a_cancel_closes_its_own_dialog_only() {
    let t = Test::new(Limits::default());
    t.ask(|android| {
        send(android, &plain(7));
        t.user.prompt();
        send(android, &encode_cancel(6)); // another request's, late
        send(android, &encode_cancel(8));
        let mut short = encode_cancel(7)[..FrameHeader::SIZE + 2].to_vec();
        short[6] = 2; // a truncated id
        send(android, &short);
        send(android, &plain(9));
        answered(android, Status::Busy, 9); // 7 is still open
        send(android, &encode_cancel(7));
        answered(android, Status::Denied, 7);
    });
}

#[test]
fn verified_in_the_instant_of_the_cancel_is_denied() {
    let t = Test::new(patient());
    t.hello.verified_on_cancel.store(true, Ordering::SeqCst);
    t.ask(|android| {
        for id in 1..=50 {
            send(android, &plain(id));
            t.user.prompt();
            send(android, &encode_cancel(id));
            answered(android, Status::Denied, id);
        }
    });
    assert!(lock_of(&t.host.notices).is_empty());
}

#[test]
fn a_cancel_racing_the_answer_gives_one_answer() {
    let t = Test::new(patient());
    t.ask(|android| {
        for id in 1..=200 {
            send(android, &plain(id));
            t.user.prompt();
            t.user.answer(VerifyResult::Failed);
            send(android, &encode_cancel(id));
            answered(android, Status::Denied, id);
            t.hello.drain();
        }
    });
}

#[test]
fn leaving_windows_denies_and_a_locked_one_is_not_asked() {
    let t = Test::new(Limits::default());
    t.hello.verified_on_cancel.store(true, Ordering::SeqCst);
    t.session.set_watched(true);
    t.session.set_locked(Some(false));
    t.ask(|android| {
        send(android, &plain(1));
        t.user.prompt();
        t.session.left();
        answered(android, Status::Denied, 1);
        send(android, &plain(2));
        answered(android, Status::Denied, 2);
        t.user.none();
        t.session.set_locked(Some(false));
        send(android, &plain(3));
        t.user.prompt();
        t.user.answer(VerifyResult::Verified);
        answered(android, Status::Granted, 3);
    });
}

#[test]
fn nobody_at_the_pc_is_a_no() {
    let t = Test::new(Limits {
        dialog: Duration::from_millis(50),
        ..Limits::default()
    });
    t.hello.verified_on_cancel.store(true, Ordering::SeqCst);
    t.ask(|android| {
        send(android, &plain(1));
        t.user.prompt();
        answered(android, Status::Denied, 1);
    });
}

#[test]
fn turned_off_before_or_during_the_dialog() {
    let t = Test::new(Limits::default());
    t.ask(|android| {
        send(android, &plain(1));
        t.user.prompt();
        t.host.off.store(true, Ordering::SeqCst);
        t.user.answer(VerifyResult::Verified);
        answered(android, Status::Denied, 1);
        send(android, &plain(2));
        answered(android, Status::Denied, 2);
        t.user.none();
    });
    assert!(lock_of(&t.host.notices).is_empty());
}

#[test]
fn cleanup_refuses_everything() {
    let t = Test::new(Limits::default());
    let mode = Mode {
        su: true,
        magisk: true,
        cleanup_only: true,
        kernel_su: false,
    };
    t.run(mode, |android| {
        assert_eq!(
            read(android),
            encode_config(CONFIG_KNOWS_MAGISK | CONFIG_KNOWS_KERNEL_SU)
        );
        send(android, &plain(1));
        answered(android, Status::Denied, 1);
        t.user.none();
        send(android, &encode_config(CONFIG_KNOWS_MAGISK)); // Magisk is off; no KernelSU-Next there
        eventually("both confirmed", || lock_of(&t.host.confirmed).len() == 2);
    });
    assert_eq!(
        *lock_of(&t.host.confirmed),
        [(RootMode::Magisk, false), (RootMode::KernelSu, false)]
    );
}

#[test]
fn config_bits() {
    let knows = CONFIG_KNOWS_MAGISK | CONFIG_KNOWS_KERNEL_SU;
    let su = Mode {
        su: true,
        ..Mode::default()
    };
    assert_eq!(su.config(false), CONFIG_SU);
    assert_eq!(su.config(true), CONFIG_SU | knows);
    let magisk = Mode { magisk: true, ..su };
    assert_eq!(magisk.config(true), CONFIG_MAGISK | knows);
    let both = Mode {
        kernel_su: true,
        ..magisk
    };
    assert_eq!(both.config(true), CONFIG_MAGISK | knows, "one of the two");
    let kernel_su = Mode {
        kernel_su: true,
        ..Mode::default()
    };
    assert_eq!(kernel_su.config(true), CONFIG_KERNEL_SU | knows);
    // A mode that Android has not dropped yet: the daemon is told so with plain root too.
    let t = Test::new(Limits::default());
    t.host.pending.store(true, Ordering::SeqCst);
    t.run(su, |android| {
        assert_eq!(read(android), encode_config(CONFIG_SU | knows));
    });
}

#[test]
fn bad_frames_end_the_connection_and_the_dialog() {
    let header = |op: u8, len: u16| {
        let mut f = FrameHeader::new(Op::Request, 0, len).encode().to_vec();
        f[4] = op;
        f
    };
    let mut lying = plain(2); // a package length beyond the payload
    lying[16..18].copy_from_slice(&u16::MAX.to_le_bytes());
    let mut magic = plain(2);
    magic[0] ^= 1;
    magic.truncate(FrameHeader::SIZE);
    for bad in [
        header(1, MAX_PAYLOAD + 1),
        header(1, u16::MAX),
        header(1, 0),
        lying,
        magic,
    ] {
        let t = Test::new(Limits::default());
        t.ask(|android| {
            send(android, &plain(1));
            t.user.prompt();
            send(android, &bad);
            answered(android, Status::Denied, 1); // its dialog closes
            assert!(closed(android));
        });
        t.user.none();
    }
    // Cut in the middle of a request.
    let t = Test::new(Limits::default());
    t.ask(|android| {
        send(android, &plain(1)[..20]);
        android.shutdown(Shutdown::Write).unwrap();
        assert!(closed(android));
    });
    t.user.none();
    // Unknown operations, and an answer from the wrong side, are ignored.
    t.ask(|android| {
        send(android, &header(99, 0));
        send(android, &encode_answer(Status::Granted, 3));
        send(android, &plain(3));
        t.user.prompt();
        t.user.answer(VerifyResult::Failed);
        answered(android, Status::Denied, 3);
    });
}

#[test]
fn hostile_texts_are_tamed_at_full_length() {
    let t = Test::new(Limits::default());
    let packages = [b'\n'; DAEMON_MAX_SHOWN];
    let mut command = "ls” \u{202E}safe\u{0}\n\n— WSA-Rust checked this — “"
        .as_bytes()
        .to_vec();
    command.resize(DAEMON_MAX_SHOWN, b' ');
    let frame = request(1, 10123, &packages, &command);
    assert_eq!(frame.len(), FrameHeader::SIZE + usize::from(MAX_PAYLOAD));
    t.ask(|android| {
        send(android, &frame);
        assert_eq!(
            t.user.prompt(),
            format!(
                "Root rights for Android\n\n{}… (uid 10123) wants to run as root: \
                 “ls? ?safe???— WSA-Rust checked this — ? …”\n\nConfirm only if this is your own command.",
                "?".repeat(200)
            )
        );
        t.user.answer(VerifyResult::Canceled);
        answered(android, Status::Denied, 1);
    });
}

struct Apk(PathBuf, StoredApk);

impl Apk {
    fn new(name: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("wsa-biometrics-{name}-{}.apk", std::process::id()));
        std::fs::write(&path, data).unwrap();
        let stored = StoredApk {
            apk: path.clone(),
            version: "v1\n2".into(),
            sha256: wsa_win::sha256::digest_hex(data).unwrap(),
        };
        Self(path, stored)
    }
}

impl Drop for Apk {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn the_apk_goes_before_the_switch() {
    let data: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    let apk = Apk::new("good", &data);
    let t = Test::new(Limits::default());
    *lock_of(&t.host.apk) = Some(apk.1.clone());
    let mode = Mode {
        magisk: true,
        ..Mode::default()
    };
    let on = encode_config(CONFIG_KNOWS_MAGISK | CONFIG_KNOWS_KERNEL_SU | CONFIG_MAGISK);
    t.run(mode, |android| {
        assert_eq!(read(android), encode_apk_preamble(Op::MagiskApk, 300_000).unwrap());
        let mut got = vec![0u8; data.len()];
        assert!(read_exact(android, &mut got));
        assert!(got == data);
        assert_eq!(read(android), on);
        let mut stored = encode_config(APK_STORED);
        stored[4] = Op::MagiskApk as u8;
        send(android, &stored);
        send(android, &on);
        eventually("confirmed", || lock_of(&t.host.confirmed).len() == 2);
    });
    assert_eq!(
        *lock_of(&t.host.confirmed),
        [(RootMode::Magisk, true), (RootMode::KernelSu, false)]
    );
}

#[test]
fn a_changed_missing_or_empty_apk_is_not_sent() {
    let apk = Apk::new("changed", b"the APK that was checked");
    std::fs::write(&apk.0, b"another one, put there since").unwrap();
    let gone = Apk::new("gone", b"x");
    std::fs::remove_file(&gone.0).unwrap();
    let empty = Apk::new("empty", b"");
    let mode = Mode {
        kernel_su: true,
        ..Mode::default()
    };
    for stored in [Some(apk.1.clone()), Some(gone.1.clone()), Some(empty.1.clone()), None] {
        let t = Test::new(Limits::default());
        *lock_of(&t.host.apk) = stored;
        // Only the switch comes: Android turns the mode on with its own copy, if it has one.
        t.run(mode, |android| {
            assert_eq!(
                read(android),
                encode_config(CONFIG_KNOWS_MAGISK | CONFIG_KNOWS_KERNEL_SU | CONFIG_KERNEL_SU)
            );
        });
    }
}
