// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Sessions and the Windows Hello bridge, over local sockets.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use wsa_guest::socket::Socket;
use wsa_proto::hello::{FrameHeader, Op, Status};

use super::*;

const SOON: Duration = Duration::from_secs(5);
const HELLO: &str = "sys.wsa.fingerprint.hello";
const WINDOWS: &str = "sys.wsa.fingerprint.session";

// The tests run one after the other: the properties are the process's.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
static PROPERTIES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn set(name: &str, value: &str) -> bool {
    let mut properties = PROPERTIES.lock().unwrap();
    let properties = properties.get_or_insert_with(HashMap::new);
    properties.insert(name.to_owned(), value.to_owned());
    true
}

fn get(name: &str) -> Option<String> {
    PROPERTIES.lock().unwrap().as_ref()?.get(name).cloned()
}

const SYSTEM: System = System { get, set, now: || 1234 };

struct Setup {
    link: Arc<HelloLink>,
    path: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Setup {
    /// No bridge, and user 0 has the authenticator ID 77 and the given enrollments.
    fn new(enrollments: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        *PROPERTIES.lock().unwrap() = None;
        set("persist.wsa.fingerprint.u0", &format!("77:{enrollments}"));
        let link = HelloLink::new(set);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wsa-fp-{}-{next}", std::process::id()));
        let listener = Socket::from(UnixListener::bind(&path).unwrap());
        let serving = link.clone();
        thread::spawn(move || serving.serve(&listener, |l| l.accept().map(Some)));
        Self {
            link,
            path,
            _turn: turn,
        }
    }

    fn session(&self) -> (Session, Receiver<Told>) {
        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let tell = Box::new(move |t| {
            let _ = tell.lock().unwrap().send(t);
        });
        (Session::new(0, tell, self.link.clone(), SYSTEM), told)
    }

    /// Windows Hello is there.
    fn bridge(&self) -> Bridge {
        let socket = UnixStream::connect(&self.path).unwrap();
        socket.set_read_timeout(Some(SOON)).unwrap();
        let mut bridge = Bridge(socket);
        bridge.says(Op::Availability, Status::Ok as u8);
        wait_for(HELLO, "1");
        bridge
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn wait_for(name: &str, value: &str) {
    let start = Instant::now();
    while get(name).as_deref() != Some(value) {
        assert!(start.elapsed() < SOON, "{name} is {:?}, not {value}", get(name));
        thread::sleep(Duration::from_millis(1));
    }
}

struct Bridge(UnixStream);

impl Bridge {
    fn says(&mut self, op: Op, status: u8) {
        self.0.write_all(&FrameHeader::new(op, status, 0).encode()).unwrap();
    }

    /// The next request and its prompt.
    fn asked(&mut self) -> (Op, String) {
        let mut header = [0; FrameHeader::SIZE];
        self.0.read_exact(&mut header).unwrap();
        let header = FrameHeader::decode(&header).unwrap();
        let mut prompt = vec![0; usize::from(header.payload_len)];
        self.0.read_exact(&mut prompt).unwrap();
        (header.op().unwrap(), String::from_utf8(prompt).unwrap())
    }

    fn asked_to_verify(&mut self) {
        assert_eq!(self.asked(), (Op::Authenticate, PROMPT.to_owned()));
    }

    fn asks_nothing(&mut self) {
        self.0.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        assert!(self.0.read_exact(&mut [0]).is_err());
        self.0.set_read_timeout(Some(SOON)).unwrap();
    }
}

fn hears(told: &Receiver<Told>, expected: &Told) {
    assert_eq!(told.recv_timeout(SOON).as_ref(), Ok(expected));
}

const CANCELED: Told = Told::Error(Error::Canceled);
const UNAVAILABLE: Told = Told::Error(Error::Unavailable);

#[test]
fn only_a_verified_answer_authenticates() {
    let setup = Setup::new("1");
    let (session, told) = setup.session();
    session.authenticate(5, false);
    hears(&told, &UNAVAILABLE); // no bridge

    let mut bridge = setup.bridge();
    let token = Token {
        challenge: 6,
        user: 0,
        authenticator: 77,
        timestamp: 1234,
    };
    for (status, expected) in [
        (Status::Verified as u8, Told::Authenticated(TEMPLATE, token)),
        (Status::Canceled as u8, CANCELED),
        (Status::NotAvailable as u8, UNAVAILABLE),
        (Status::Busy as u8, UNAVAILABLE),
        (Status::Failed as u8, Told::NotAuthenticated),
        (Status::Ok as u8, Told::NotAuthenticated),
        (200, Told::NotAuthenticated),
    ] {
        session.authenticate(6, false);
        bridge.asked_to_verify();
        bridge.says(Op::Authenticate, status);
        hears(&told, &expected);
    }
    // An answer nobody waits for is not kept for the next question.
    bridge.says(Op::Authenticate, Status::Verified as u8);
    thread::sleep(Duration::from_millis(50));
    session.authenticate(6, false);
    bridge.asked_to_verify();
    assert!(told.recv_timeout(Duration::from_millis(50)).is_err());
    drop(bridge); // in the middle of it
    hears(&told, &UNAVAILABLE);
}

#[test]
fn canceling_closes_the_dialog() {
    let setup = Setup::new("1");
    let mut bridge = setup.bridge();
    let (session, told) = setup.session();
    let cancellation = session.authenticate(1, false);
    bridge.asked_to_verify();
    cancellation.cancel();
    cancellation.cancel();
    assert_eq!(bridge.asked().0, Op::Cancel);
    bridge.says(Op::Authenticate, Status::Verified as u8); // too late: canceled is canceled
    hears(&told, &CANCELED);
    bridge.asks_nothing();

    // A new operation ends the one before, and so do close and the end of the session.
    session.authenticate(2, false);
    bridge.asked_to_verify();
    let canceled = |bridge: &mut Bridge| {
        assert_eq!(bridge.asked().0, Op::Cancel);
        bridge.says(Op::Authenticate, Status::Canceled as u8);
        hears(&told, &CANCELED);
    };
    thread::scope(|scope| {
        scope.spawn(|| session.authenticate(3, false));
        canceled(&mut bridge);
        bridge.asked_to_verify();
    });
    thread::scope(|scope| {
        scope.spawn(|| session.close());
        canceled(&mut bridge);
        hears(&told, &Told::Closed);
    });
    session.authenticate(4, false);
    bridge.asked_to_verify();
    let end = thread::spawn(move || drop(session));
    canceled(&mut bridge);
    end.join().unwrap();
}

#[test]
fn the_lock_screen_waits_until_it_is_shown() {
    let setup = Setup::new("1");
    let mut bridge = setup.bridge();
    let (session, told) = setup.session();
    session.authenticate(1, true);
    bridge.asks_nothing();
    assert!(!session.context_changed(true));
    assert!(session.context_changed(false));
    bridge.asked_to_verify();
    bridge.says(Op::Authenticate, Status::Failed as u8);
    hears(&told, &Told::NotAuthenticated);

    session.authenticate(1, true).cancel();
    hears(&told, &CANCELED);
    bridge.asks_nothing();
}

#[test]
fn enrollments_are_kept() {
    let setup = Setup::new("");
    let (session, told) = setup.session();
    session.authenticate(1, false);
    hears(&told, &Told::Error(Error::UnableToProcess));
    session.enroll();
    hears(&told, &UNAVAILABLE);
    let _bridge = setup.bridge();
    for _ in 0..2 {
        session.enroll();
        hears(&told, &Told::Enrolled(TEMPLATE));
    }
    assert_eq!(get("persist.wsa.fingerprint.u0").as_deref(), Some("77:1"));
    session.enumerate_enrollments();
    hears(&told, &Told::Enrollments(vec![1]));

    let (session, told) = setup.session(); // after a restart
    session.get_authenticator_id();
    hears(&told, &Told::Authenticator(77));
    session.invalidate_authenticator_id();
    let Ok(Told::Invalidated(id)) = told.recv_timeout(SOON) else {
        panic!("not invalidated");
    };
    session.remove_enrollments(&[1, 2]);
    hears(&told, &Told::Removed(vec![1, 2]));
    session.enumerate_enrollments();
    hears(&told, &Told::Enrollments(vec![]));
    assert_eq!(get("persist.wsa.fingerprint.u0"), Some(format!("{id}:")));
    session.detect_interaction();
    hears(&told, &Told::Error(Error::UnableToProcess));
    session.reset_lockout();
    hears(&told, &Told::LockoutCleared);
    session.generate_challenge();
    assert!(matches!(told.recv_timeout(SOON), Ok(Told::ChallengeGenerated(c)) if c != 0));
}

#[test]
fn what_the_bridge_says() {
    let setup = Setup::new("1");
    assert_eq!(get(HELLO).as_deref(), Some("0"));
    assert_eq!(get(WINDOWS).as_deref(), Some("unknown"));
    let mut bridge = setup.bridge();
    // In pieces, with a payload nobody expects, and an operation nobody knows.
    let mut frame = FrameHeader::new(Op::Session, 1, 3).encode().to_vec();
    frame.extend(b"abc");
    frame.extend(b"WSFP\x09\x00\x00\x00");
    for byte in frame {
        bridge.0.write_all(&[byte]).unwrap();
    }
    wait_for(WINDOWS, "locked");
    bridge.says(Op::Session, 0);
    wait_for(WINDOWS, "unlocked");
    bridge.says(Op::Availability, Status::NotAvailable as u8);
    wait_for(HELLO, "0");
    bridge.says(Op::Availability, Status::Ok as u8);
    wait_for(HELLO, "1");

    // Another bridge takes its place; nonsense ends it.
    let mut next = setup.bridge();
    assert_eq!(bridge.0.read(&mut [0; 8]).unwrap(), 0);
    next.says(Op::Session, 1);
    wait_for(WINDOWS, "locked");
    next.0.write_all(b"WSFQ\x06\x00\x00\x00").unwrap();
    wait_for(WINDOWS, "unknown");
    wait_for(HELLO, "0");
    assert_eq!(next.0.read(&mut [0; 8]).unwrap(), 0);

    // A last word that comes with the end counts.
    let mut last = setup.bridge();
    last.says(Op::Session, 1);
    drop(last);
    wait_for(WINDOWS, "unknown");
}

#[test]
fn reads_what_it_saved() {
    let state = UserState::parse("-5:1,3");
    assert_eq!((state.authenticator, state.enrollments.as_slice()), (-5, &[1, 3][..]));
    assert_eq!(UserState::parse(&state.text()), state);
    for text in ["", "5", "0:", "x:", "1:2:3", ":"] {
        let state = UserState::parse(text);
        assert!(state.enrollments.is_empty(), "{text}");
        assert_ne!(state.authenticator, 0, "{text}");
    }
    assert_eq!(UserState::parse("7:0,-1,x,2").enrollments, [2]);
}
