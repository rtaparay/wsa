// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::test_support::pair;
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn parse_server_like_the_cpp() {
    let t = |h: &str, p: u16| {
        Some(Target {
            host: h.into(),
            port: p,
        })
    };
    assert_eq!(parse_server("proxy.corp:8080"), t("proxy.corp", 8080));
    assert_eq!(parse_server("proxy.corp"), t("proxy.corp", 80));
    assert_eq!(parse_server("http://proxy.corp:3128/"), t("proxy.corp", 3128));
    assert_eq!(parse_server("http://proxy.corp/path"), t("proxy.corp", 80));
    assert_eq!(parse_server("[::1]:7890"), t("::1", 7890));
    assert_eq!(parse_server("[fe80::1]"), t("fe80::1", 80));
    assert_eq!(parse_server("127.0.0.1:7890"), t("127.0.0.1", 7890));
    assert_eq!(parse_server("socks://127.0.0.1:1080"), None);
    assert_eq!(parse_server("https://proxy:443"), None);
    assert_eq!(parse_server("proxy:0"), None);
    assert_eq!(parse_server("proxy:65536"), None);
    assert_eq!(parse_server("proxy:80a"), None);
    assert_eq!(parse_server(":8080"), None);
    assert_eq!(parse_server("[::1"), None);
    assert_eq!(
        parse_server("proxy:"),
        t("proxy", 80),
        "an empty port is 80, as in the C++"
    );
    assert_eq!(parse_server(""), None);
}

#[test]
fn pick_from_list_prefers_every_scheme_then_https_then_http() {
    let host = |list: &str| pick_from_list(list).map(|t| t.host);
    assert_eq!(host("a:1"), Some("a".into()));
    assert_eq!(host("http=h:1;https=s:2"), Some("s".into()));
    assert_eq!(host("http=h:1"), Some("h".into()));
    assert_eq!(host("socks=k:1"), None);
    assert_eq!(host("http=h:1;all:3"), Some("all".into()));
    assert_eq!(host("a:80;b:80"), Some("a".into()), "a script's list: the first");
    assert_eq!(host(" ;\tx:1"), Some("x".into()));
    assert_eq!(host("socks://k:1 b:2"), Some("b".into()), "a SOCKS entry is skipped");
    assert_eq!(host("https=bad:0;http=h:1"), Some("h".into()));
    assert_eq!(host(""), None);
}

#[test]
fn describe_brackets_ipv6() {
    assert_eq!(describe(None), "");
    assert_eq!(
        describe(Some(&Target {
            host: "p".into(),
            port: 1
        })),
        "p:1"
    );
    assert_eq!(
        describe(Some(&Target {
            host: "::1".into(),
            port: 2
        })),
        "[::1]:2"
    );
}

/// A watch woken by the test through a channel; `false` from the channel or a stop ends it.
struct TestWatch {
    changes: mpsc::Receiver<bool>,
    stop: StopToken,
}

impl ChangeWatch for TestWatch {
    fn arm(&mut self) {}
    fn wait(&mut self) -> bool {
        loop {
            if self.stop.is_stopped() {
                return false;
            }
            match self.changes.recv_timeout(Duration::from_millis(20)) {
                Ok(go) => return go,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return false,
            }
        }
    }
}

struct TestEnv {
    target: Mutex<Option<Target>>,
    changes: Mutex<Option<mpsc::Receiver<bool>>>,
    data: TcpListener,
}

impl ProxyEnv for TestEnv {
    type Data = TcpStream;
    fn windows_proxy(&self) -> Option<Target> {
        self.target.lock().unwrap().clone()
    }
    fn watch(&self, stop: &StopToken) -> Box<dyn ChangeWatch + '_> {
        let changes = self.changes.lock().unwrap().take().unwrap();
        Box::new(TestWatch {
            changes,
            stop: stop.clone(),
        })
    }
    fn connect_proxy(&self, target: &Target, ending: &StopToken) -> io::Result<TcpStream> {
        connect_tcp(target, ending)
    }
    fn connect_data(&self) -> Option<TcpStream> {
        TcpStream::connect(self.data.local_addr().unwrap()).ok()
    }
}

fn read_frame(s: &TcpStream) -> (Header, Vec<u8>) {
    let mut h = [0u8; Header::SIZE];
    assert!(read_exact(s, &mut h));
    let h = Header::decode(&h).unwrap();
    let mut p = vec![0u8; h.length as usize];
    assert!(read_exact(s, &mut p));
    (h, p)
}

#[test]
fn session_sends_config_and_relays_connections_to_the_proxy() {
    // The "proxy": echoes what it gets, upper-cased.
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in proxy.incoming().flatten() {
            std::thread::spawn(move || {
                let mut b = [0u8; 64];
                while let Ok(n) = s.recv(&mut b) {
                    if n == 0 {
                        s.shutdown_send();
                        return;
                    }
                    b[..n].make_ascii_uppercase();
                    if !write_all(&s, &b[..n]) {
                        return;
                    }
                }
            });
        }
    });
    let (tx, rx) = mpsc::channel();
    let env = TestEnv {
        target: Mutex::new(Some(Target {
            host: "127.0.0.1".into(),
            port: proxy_port,
        })),
        changes: Mutex::new(Some(rx)),
        data: TcpListener::bind("127.0.0.1:0").unwrap(),
    };
    let (host_end, android) = pair();
    std::thread::scope(|s| {
        s.spawn(|| session(&host_end, &env));
        let (h, p) = read_frame(&android);
        assert_eq!((h.kind(), p.as_slice()), (Ok(Type::Config), &[1u8, 0, 0, 0][..]));

        // An app connection: Open, then the data connection says hello and carries bytes.
        assert!(write_all(&android, &wsa_proto::proxy::encode_open(7)));
        let (data, _) = env.data.accept().unwrap();
        let mut hello = [0u8; DataHello::SIZE];
        assert!(read_exact(&data, &mut hello));
        assert_eq!(DataHello::decode(&hello).unwrap().id, 7);
        assert!(write_all(&data, b"get /"));
        let mut answer = [0u8; 5];
        assert!(read_exact(&data, &mut answer));
        assert_eq!(&answer, b"GET /");
        data.shutdown_send();
        let mut end = [0u8; 1];
        assert!(!read_exact(&data, &mut end), "the half close comes back from the proxy");

        // The proxy goes away: Config 0, and an Open gets the hello alone.
        *env.target.lock().unwrap() = None;
        tx.send(true).unwrap();
        let (h, p) = read_frame(&android);
        assert_eq!((h.kind(), p[0]), (Ok(Type::Config), 0));
        tx.send(true).unwrap(); // no change: nothing is sent
        assert!(write_all(&android, &wsa_proto::proxy::encode_open(8)));
        let (data, _) = env.data.accept().unwrap();
        assert!(read_exact(&data, &mut hello));
        assert_eq!(DataHello::decode(&hello).unwrap().id, 8);
        assert!(!read_exact(&data, &mut end), "closed after the hello");

        // Another protocol ends the session.
        let mut bad = wsa_proto::proxy::Header::new(Type::Open, 4);
        bad.version = 9;
        assert!(write_all(&android, &bad.encode()));
    });
}

#[test]
fn session_ends_when_android_closes_and_joined_connections_end() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = proxy.local_addr().unwrap().port();
    let (_tx, rx) = mpsc::channel();
    let env = TestEnv {
        target: Mutex::new(Some(Target {
            host: "127.0.0.1".into(),
            port,
        })),
        changes: Mutex::new(Some(rx)),
        data: TcpListener::bind("127.0.0.1:0").unwrap(),
    };
    let (host_end, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host_end, &env));
        let _ = read_frame(&android);
        assert!(write_all(&android, &wsa_proto::proxy::encode_open(1)));
        let (data, _) = env.data.accept().unwrap();
        let (_held, _) = proxy.accept().unwrap(); // a proxy that never answers
        let mut hello = [0u8; DataHello::SIZE];
        assert!(read_exact(&data, &mut hello));
        android.shutdown_send(); // Android goes
        worker.join().unwrap();
        let mut end = [0u8; 1];
        assert!(!read_exact(&data, &mut end), "the joined connection was ended");
    });
}

#[test]
fn connect_tcp_gives_up_when_the_session_ends() {
    // 10.255.255.1 is not routed here: the connect would wait ~20 s.
    let source = StopSource::new();
    let token = source.token();
    let t = std::time::Instant::now();
    let worker = std::thread::spawn(move || {
        connect_tcp(
            &Target {
                host: "10.255.255.1".into(),
                port: 9,
            },
            &token,
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    source.request_stop();
    let r = worker.join().unwrap();
    assert!(r.is_err());
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[test]
fn connect_tcp_reaches_a_local_proxy_and_reports_refusals() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = connect_tcp(
        &Target {
            host: "127.0.0.1".into(),
            port,
        },
        &StopToken::never(),
    )
    .unwrap();
    assert!(s.nodelay().unwrap());
    assert!(write_all(&s, b"x"));
    drop(listener);
    let e = connect_tcp(
        &Target {
            host: "127.0.0.1".into(),
            port,
        },
        &StopToken::never(),
    )
    .unwrap_err();
    assert!(e.raw_os_error().is_some());
}

#[test]
#[ignore = "reads this user's real proxy configuration (may run WPAD for several seconds)"]
fn reads_windows_proxy() {
    println!("{:?}", describe(windows_proxy().as_ref()));
}
