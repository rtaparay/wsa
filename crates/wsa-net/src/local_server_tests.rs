// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WinHTTP against a local HTTP server on 127.0.0.1 (plain HTTP is allowed there): full downloads,
//! Range resumes after a dropped connection and at the next start, 5xx retries, SHA-256 mismatch,
//! size limits, servers that ignore the range, fetch retries and cancellation.
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use wsa_hyperv::{StopSource, StopToken};

use crate::download::{TEST_TUNING, Tuning, download_tuned};
use crate::{LogEvent, NetError, fetch_text};

/// What the server does with one connection.
#[derive(Debug, Clone, Copy)]
enum Plan {
    /// 200, or 206 for `Range: bytes=N-`.
    Normal,
    /// Like `Normal`, but the connection closes after this many body bytes.
    DropAfter(usize),
    /// This status with an empty body.
    Status(u16),
    /// Always 200 with the whole body.
    IgnoreRange,
    /// Closes the connection without answering.
    Close,
    /// Reads the request and never answers.
    Hang,
}

struct Server {
    url: String,
    /// The `Range` header of each request (empty when none).
    ranges: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// Serves `body` at `/file`; connection `i` follows `plans[i]` (the last plan repeats).
    fn start(body: Vec<u8>, plans: Vec<Plan>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/file", listener.local_addr().unwrap().port());
        let ranges: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = Arc::clone(&ranges);
        std::thread::spawn(move || {
            for (i, stream) in listener.incoming().enumerate() {
                let Ok(stream) = stream else { continue };
                let plan = plans[i.min(plans.len() - 1)];
                let body = body.clone();
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || handle(stream, &body, plan, &seen));
            }
        });
        Self { url, ranges }
    }

    fn ranges(&self) -> Vec<String> {
        self.ranges.lock().unwrap().clone()
    }
}

fn handle(mut stream: TcpStream, body: &[u8], plan: Plan, seen: &Mutex<Vec<String>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut range = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            range = value.trim().to_owned();
        }
    }
    seen.lock().unwrap().push(range.clone());
    let from = range
        .strip_prefix("bytes=")
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|n| n.parse::<usize>().ok());
    let mut send = |status: &str, extra: String, part: &[u8], limit: usize| {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
            part.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&part[..limit.min(part.len())]);
        let _ = stream.flush();
    };
    match plan {
        Plan::Close => {}
        Plan::Hang => std::thread::sleep(Duration::from_secs(60)),
        Plan::Status(code) => send(&format!("{code} Status"), String::new(), &[], 0),
        Plan::IgnoreRange => send("200 OK", String::new(), body, usize::MAX),
        Plan::Normal | Plan::DropAfter(_) => {
            let limit = if let Plan::DropAfter(n) = plan { n } else { usize::MAX };
            match from {
                Some(n) if n >= body.len() => send("416 Range Not Satisfiable", String::new(), &[], 0),
                Some(n) => send(
                    "206 Partial Content",
                    format!("Content-Range: bytes {n}-{}/{}\r\n", body.len() - 1, body.len()),
                    &body[n..],
                    limit,
                ),
                None => send("200 OK", String::new(), body, limit),
            }
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 % 253) as u8).collect()
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A fresh folder for one test's files.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wsa-net-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Run {
    result: Result<(), NetError>,
    logs: Vec<LogEvent>,
    last_progress: Option<(u64, u64)>,
}

fn run(
    url: &str,
    part: &std::path::Path,
    size: u64,
    digest: &str,
    attempts: u32,
    stop: &StopToken,
    tuning: Tuning,
) -> Run {
    let mut logs = Vec::new();
    let mut last_progress = None;
    let result = download_tuned(
        url,
        part,
        size,
        digest,
        attempts,
        &mut |done, total| {
            assert!(done <= total);
            last_progress = Some((done, total));
        },
        &mut |event| logs.push(event.clone()),
        stop,
        tuning,
    );
    Run {
        result,
        logs,
        last_progress,
    }
}

#[test]
fn downloads_a_whole_file() {
    let body = data(2_500_000);
    let server = Server::start(body.clone(), vec![Plan::Normal]);
    let part = folder("whole").join("sub").join("file.part");
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        5,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    assert_eq!(std::fs::read(&part).unwrap(), body);
    assert_eq!(r.last_progress, Some((body.len() as u64, body.len() as u64)));
    assert!(r.logs.is_empty());
    assert_eq!(server.ranges(), [""]);
    std::fs::remove_dir_all(part.parent().unwrap().parent().unwrap()).unwrap();
}

#[test]
fn resumes_after_a_dropped_connection() {
    let body = data(1_000_000);
    let server = Server::start(body.clone(), vec![Plan::DropAfter(300_000), Plan::Normal]);
    let part = folder("drop").join("file.part");
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        3,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    assert_eq!(std::fs::read(&part).unwrap(), body);
    let ranges = server.ranges();
    assert_eq!(ranges.len(), 2, "{ranges:?}");
    assert_eq!(ranges[0], "");
    let resumed_from: u64 = ranges[1]
        .trim_start_matches("bytes=")
        .trim_end_matches('-')
        .parse()
        .unwrap();
    assert!(resumed_from > 0 && resumed_from <= 300_000, "{ranges:?}");
    assert!(
        matches!(
            r.logs.as_slice(),
            [
                ..,
                LogEvent::Retry {
                    attempt: 1,
                    attempts: 3,
                    ..
                }
            ] | [LogEvent::NetworkChanged, ..]
        ),
        "{:?}",
        r.logs
    );
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn resumes_a_partial_file_at_the_next_start() {
    let body = data(800_000);
    let server = Server::start(body.clone(), vec![Plan::Normal]);
    let part = folder("next-start").join("file.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &body[..123_456]).unwrap();
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        5,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    assert_eq!(std::fs::read(&part).unwrap(), body);
    assert_eq!(server.ranges(), ["bytes=123456-"]);
    assert_eq!(
        r.logs.first(),
        Some(&LogEvent::Resume {
            done: 123_456,
            total: 800_000
        })
    );
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn a_finished_partial_file_needs_no_request() {
    let body = data(10_000);
    let server = Server::start(body.clone(), vec![Plan::Status(500)]);
    let part = folder("finished").join("file.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &body).unwrap();
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        1,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    assert!(server.ranges().is_empty());
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn retries_server_errors() {
    let body = data(50_000);
    let server = Server::start(body.clone(), vec![Plan::Status(503), Plan::Status(500), Plan::Normal]);
    let part = folder("5xx").join("file.part");
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        5,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    let retries: Vec<_> = r.logs.iter().filter(|e| matches!(e, LogEvent::Retry { .. })).collect();
    assert!(retries.len() >= 2, "{:?}", r.logs);
    assert!(matches!(
        retries[0],
        LogEvent::Retry {
            attempt: 1,
            attempts: 5,
            error: NetError::Status { status: 503 }
        }
    ));
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn gives_up_after_the_last_attempt() {
    let body = data(1000);
    let server = Server::start(body.clone(), vec![Plan::Status(502)]);
    let part = folder("give-up").join("file.part");
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        2,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Err(NetError::Status { status: 502 }));
    assert!(server.ranges().len() >= 2);
    let _ = std::fs::remove_dir_all(part.parent().unwrap());
}

#[test]
fn detects_a_sha256_mismatch_and_deletes_the_file() {
    let body = data(70_000);
    let server = Server::start(body.clone(), vec![Plan::Normal]);
    let part = folder("sha").join("file.part");
    let wrong = sha(b"something else");
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &wrong,
        5,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(
        r.result,
        Err(NetError::ShaMismatch {
            expected: wrong,
            actual: sha(&body)
        })
    );
    assert!(!part.exists(), "a damaged file must not be resumed");
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn refuses_more_bytes_than_expected() {
    let body = data(40_000);
    let server = Server::start(body.clone(), vec![Plan::Normal]);
    let part = folder("too-large").join("file.part");
    let r = run(
        &server.url,
        &part,
        30_000,
        &sha(&body[..30_000]),
        1,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Err(NetError::TooLarge));
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn starts_over_when_the_server_ignores_the_range() {
    let body = data(300_000);
    let server = Server::start(body.clone(), vec![Plan::IgnoreRange]);
    let part = folder("ignore-range").join("file.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, vec![0xEE; 1000]).unwrap(); // not even the right bytes: replaced
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        1,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Ok(()));
    assert_eq!(std::fs::read(&part).unwrap(), body);
    assert_eq!(server.ranges(), ["bytes=1000-"]);
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn status_416_leaves_the_download_incomplete() {
    let body = data(5000);
    let server = Server::start(body.clone(), vec![Plan::Status(416)]);
    let part = folder("416").join("file.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &body[..100]).unwrap();
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        1,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Err(NetError::Incomplete));
    std::fs::remove_dir_all(part.parent().unwrap()).unwrap();
}

#[test]
fn https_only_without_a_request() {
    let part = folder("https-only").join("file.part");
    let r = run(
        "http://example.com/file",
        &part,
        10,
        &sha(b""),
        5,
        &StopToken::never(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Err(NetError::HttpsOnly));
    assert_eq!(
        fetch_text(
            "http://example.com/manifest.json",
            1 << 20,
            &StopToken::never(),
            1000,
            1000
        ),
        Err(NetError::HttpsOnly)
    );
    let _ = std::fs::remove_dir_all(part.parent().unwrap());
}

#[test]
fn cancel_before_and_during_a_download() {
    let body = data(1000);
    let server = Server::start(body.clone(), vec![Plan::Hang]);
    let part = folder("cancel").join("file.part");
    let stopped = StopSource::new();
    stopped.request_stop();
    let r = run(
        &server.url,
        &part,
        body.len() as u64,
        &sha(&body),
        5,
        &stopped.token(),
        TEST_TUNING,
    );
    assert_eq!(r.result, Err(NetError::Canceled));

    let source = StopSource::new();
    let token = source.token();
    let slow = Tuning {
        connect_ms: 30_000,
        io_ms: 30_000,
        pause_divisor: 1,
    };
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        source.request_stop();
    });
    let t = Instant::now();
    let r = run(&server.url, &part, body.len() as u64, &sha(&body), 5, &token, slow);
    assert_eq!(r.result, Err(NetError::Canceled));
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "a stop closes the blocked request at once"
    );
    stopper.join().unwrap();
    let _ = std::fs::remove_dir_all(part.parent().unwrap());
}

#[test]
fn fetches_a_small_file() {
    let body = br#"{"version":"0.4.3"}"#.to_vec();
    let server = Server::start(body.clone(), vec![Plan::Normal]);
    assert_eq!(
        fetch_text(&server.url, 1 << 20, &StopToken::never(), 5000, 5000),
        Ok(body)
    );
    assert_eq!(server.ranges(), [""]);
}

#[test]
fn fetch_enforces_the_size_cap_without_retrying() {
    let body = data(2000);
    let server = Server::start(body, vec![Plan::Normal]);
    assert_eq!(
        fetch_text(&server.url, 1999, &StopToken::never(), 5000, 5000),
        Err(NetError::TooLarge)
    );
    assert_eq!(server.ranges().len(), 1, "the server answered: no second try");
    let exact = Server::start(data(2000), vec![Plan::Normal]);
    assert_eq!(
        fetch_text(&exact.url, 2000, &StopToken::never(), 5000, 5000).map(|b| b.len()),
        Ok(2000)
    );
}

#[test]
fn fetch_status_is_not_retried() {
    let server = Server::start(Vec::new(), vec![Plan::Status(404)]);
    assert_eq!(
        fetch_text(&server.url, 1 << 20, &StopToken::never(), 5000, 5000),
        Err(NetError::StatusUrl {
            status: 404,
            url: server.url.clone()
        })
    );
    assert_eq!(server.ranges().len(), 1);
}

#[test]
fn fetch_retries_once_after_a_network_error() {
    let body = b"manifest".to_vec();
    let server = Server::start(body.clone(), vec![Plan::Close, Plan::Normal]);
    assert_eq!(
        fetch_text(&server.url, 1 << 20, &StopToken::never(), 5000, 5000),
        Ok(body)
    );
    assert_eq!(server.ranges().len(), 2);

    let broken = Server::start(Vec::new(), vec![Plan::Close]);
    let r = fetch_text(&broken.url, 1 << 20, &StopToken::never(), 5000, 5000);
    assert!(matches!(r, Err(NetError::Http { .. })), "{r:?}");
    assert_eq!(broken.ranges().len(), 2, "one retry over HTTP/1.1, no more");
}

#[test]
#[ignore = "needs internet access (GitHub over HTTPS and HTTP/2)"]
fn fetches_over_the_internet() {
    let body = fetch_text(
        "https://api.github.com/repos/rtaparay/wsa/releases/latest",
        1 << 20,
        &StopToken::never(),
        crate::FETCH_CONNECT_MS,
        crate::FETCH_IO_MS,
    )
    .unwrap();
    assert!(!body.is_empty());
}
