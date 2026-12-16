// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A Windows Hello that the tests answer, and Android's end of a connection over TCP loopback.
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use wsa_bridges::io::{read_exact, write_all};
use wsa_hyperv::StopToken;

use crate::lock_of;
use crate::verify::{HelloStatus, Verifier, VerifyResult};

/// Shows nothing: every `verify` waits for [`Answers::answer`] or its cancel.
pub struct FakeHello {
    available: AtomicBool,
    asked: Mutex<mpsc::Sender<String>>,
    answers: Mutex<mpsc::Receiver<VerifyResult>>,
    /// Answer `Verified` to a cancel: the user's finger in the same instant.
    pub verified_on_cancel: AtomicBool,
}

/// The test's side of a [`FakeHello`].
pub struct Answers {
    asked: mpsc::Receiver<String>,
    answers: mpsc::Sender<VerifyResult>,
}

pub fn fake_hello() -> (Arc<FakeHello>, Answers) {
    let (ask, asked) = mpsc::channel();
    let (answer, answers) = mpsc::channel();
    let fake = FakeHello {
        available: AtomicBool::new(true),
        asked: Mutex::new(ask),
        answers: Mutex::new(answers),
        verified_on_cancel: AtomicBool::new(false),
    };
    (Arc::new(fake), Answers { asked, answers: answer })
}

impl FakeHello {
    pub fn set_available(&self, available: bool) {
        self.available.store(available, Ordering::SeqCst);
    }
    /// Drops an answer that came after its dialog had closed.
    pub fn drain(&self) {
        let answers = lock_of(&self.answers);
        while answers.try_recv().is_ok() {}
    }
}

impl Verifier for FakeHello {
    fn availability(&self) -> HelloStatus {
        if self.available.load(Ordering::SeqCst) {
            HelloStatus::Available
        } else {
            HelloStatus::NotConfigured
        }
    }
    fn verify(&self, prompt: &str, cancel: &StopToken) -> VerifyResult {
        let answers = lock_of(&self.answers);
        lock_of(&self.asked).send(prompt.to_owned()).unwrap();
        loop {
            if cancel.is_stopped() {
                return if self.verified_on_cancel.load(Ordering::SeqCst) {
                    VerifyResult::Verified
                } else {
                    VerifyResult::Canceled
                };
            }
            if let Ok(result) = answers.recv_timeout(Duration::from_millis(2)) {
                return result;
            }
        }
    }
}

impl Answers {
    /// Waits for a dialog: its prompt.
    pub fn prompt(&self) -> String {
        self.asked.recv_timeout(Duration::from_secs(10)).expect("a dialog")
    }
    /// No dialog was shown since the last [`Answers::prompt`].
    pub fn none(&self) {
        assert!(self.asked.try_recv().is_err(), "a dialog was shown");
    }
    pub fn answer(&self, result: VerifyResult) {
        self.answers.send(result).unwrap();
    }
}

/// Two connected streams: the bridge's end and Android's.
pub fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (far, _) = listener.accept().unwrap();
    far.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    (near, far)
}

pub fn read<const N: usize>(stream: &TcpStream) -> [u8; N] {
    let mut buf = [0u8; N];
    assert!(read_exact(stream, &mut buf), "the bridge sent nothing");
    buf
}

pub fn send(stream: &TcpStream, bytes: &[u8]) {
    assert!(write_all(stream, bytes));
}

/// The bridge closed the connection.
pub fn closed(stream: &TcpStream) -> bool {
    let mut rest = [0u8; 1];
    !read_exact(stream, &mut rest)
}

pub fn eventually(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
