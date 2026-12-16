// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::{read_exact, write_all};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[test]
fn disconnect_requests() {
    assert_eq!(
        disconnect_request("127.0.0.1:58526"),
        "001fhost:disconnect:127.0.0.1:58526"
    );
    assert_eq!(
        disconnect_request("localhost:58526"),
        "001fhost:disconnect:localhost:58526"
    );
}

#[test]
fn forgets_in_a_fake_adb_server() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let seen = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for answer in [&b"OKAY"[..], b"FAIL0000"] {
            let (s, _) = server.accept().unwrap();
            let mut len = [0u8; 4];
            assert!(read_exact(&s, &mut len));
            let len = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
            let mut body = vec![0u8; len];
            assert!(read_exact(&s, &mut body));
            requests.push(String::from_utf8(body).unwrap());
            assert!(write_all(&s, answer));
        }
        requests
    });
    forget_in_adb_server_at(port);
    assert_eq!(
        seen.join().unwrap(),
        ["host:disconnect:127.0.0.1:58526", "host:disconnect:localhost:58526"]
    );
}

#[test]
fn without_an_adb_server_it_returns_at_once() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let t = Instant::now();
    forget_in_adb_server_at(port);
    assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
}

struct FakeAdb {
    adbd: TcpListener,
    developer: AtomicBool,
    running: bool,
    started: AtomicUsize,
    limits: Mutex<Vec<u32>>,
}

impl AdbEnv for FakeAdb {
    type Stream = TcpStream;
    fn developer_mode(&self) -> bool {
        self.developer.load(Ordering::SeqCst)
    }
    fn vm_running(&self) -> bool {
        self.running
    }
    fn start_android(&self) {
        self.started.fetch_add(1, Ordering::SeqCst);
    }
    fn connect_adbd(&self, stop: &StopToken, limit_ms: u32, start: &dyn Fn()) -> Option<TcpStream> {
        self.limits.lock().unwrap().push(limit_ms);
        if !self.running {
            start();
        }
        if stop.is_stopped() {
            return None;
        }
        TcpStream::connect(self.adbd.local_addr().unwrap()).ok()
    }
}

fn fake(running: bool) -> FakeAdb {
    FakeAdb {
        adbd: TcpListener::bind("127.0.0.1:0").unwrap(),
        developer: AtomicBool::new(true),
        running,
        started: AtomicUsize::new(0),
        limits: Mutex::new(Vec::new()),
    }
}

#[test]
fn relays_adb_both_ways_and_stops() {
    let env = fake(false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = StopSource::new();
    std::thread::scope(|s| {
        let token = source.token();
        let env = &env;
        let worker = s.spawn(move || run_on(listener, &token, env));
        let client = TcpStream::connect(address).unwrap();
        let (adbd, _) = env.adbd.accept().unwrap();
        assert!(write_all(&client, b"CNXN"));
        let mut buf = [0u8; 4];
        assert!(read_exact(&adbd, &mut buf));
        assert_eq!(&buf, b"CNXN");
        assert!(write_all(&adbd, b"OKAY"));
        assert!(read_exact(&client, &mut buf));
        assert_eq!(&buf, b"OKAY");
        source.request_stop();
        worker.join().unwrap();
        assert!(!read_exact(&client, &mut buf[..1]), "the stop ended the session");
    });
    assert_eq!(*env.limits.lock().unwrap(), [BOOT_LIMIT_MS]);
    assert_eq!(
        env.started.load(Ordering::SeqCst),
        1,
        "Android started for the connection"
    );
}

#[test]
fn a_running_android_is_started_too_and_waited_for_less() {
    let env = fake(true);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = StopSource::new();
    std::thread::scope(|s| {
        let token = source.token();
        let env = &env;
        let worker = s.spawn(move || run_on(listener, &token, env));
        let client = TcpStream::connect(address).unwrap();
        let (adbd, _) = env.adbd.accept().unwrap();
        drop(adbd); // adbd closes: the client sees the end
        let mut buf = [0u8; 1];
        assert!(!read_exact(&client, &mut buf));
        source.request_stop();
        worker.join().unwrap();
    });
    assert_eq!(*env.limits.lock().unwrap(), [RUNNING_LIMIT_MS]);
    assert_eq!(env.started.load(Ordering::SeqCst), 1);
}

#[test]
fn developer_mode_turned_off_ends_the_relay() {
    let env = fake(true);
    env.developer.store(false, Ordering::SeqCst);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::scope(|s| {
        let env = &env;
        let worker = s.spawn(move || run_on(listener, &StopToken::never(), env));
        let client = TcpStream::connect(address).unwrap();
        worker.join().unwrap();
        let mut buf = [0u8; 1];
        assert!(!read_exact(&client, &mut buf));
    });
    assert!(env.limits.lock().unwrap().is_empty());
}
