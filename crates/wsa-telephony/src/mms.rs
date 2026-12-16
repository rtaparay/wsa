// WSA-Next © 2026 Marek Wesołowski - wesmar
//! MMS for Android through the PC's modem (vsock port `WSMM`). Port of
//! `legacy/src/telephony/MmsRelay.{h,cpp}`; the part that needs the modem is `apn`'s.
//!
//! Android has no cellular network: its MmsService (`android/patches/packages/services/Mms`) hands
//! each HTTP exchange to the wsa-mms daemon (`device/wsa/wsa_x86_64/telephony`), which the host
//! reaches on this port. The first line names the APN and the server; the host opens that APN on
//! the modem as a connection of its own (a second packet context, the PC's internet stays as it
//! is), connects to the server through it, answers `OK` and passes the bytes through. The APN is
//! open only while an exchange runs. One exchange per connection.
//!
//! Fixes against the C++:
//!
//! - The reason in `ERR\t<reason>` is cut so that the line fits the [`MMS_MAX_ANSWER`] bytes
//!   Android reads: an APN name may be about twice that long.
//! - The host's stop ends the opening of the APN, the look-up and the connection too.
use std::sync::atomic::{AtomicU64, Ordering};

use wsa_bridges::io::{Duplex, write_all};
use wsa_hyperv::{StopToken, serve};
use wsa_proto::telephony::{MMS_ERR, MMS_MAX_ANSWER, MMS_MAX_REQUEST, MMS_PORT, MmsAnswer, MmsRequest};
use wsa_win::com::ComApartment;

use crate::apn::CellularNetwork;

const BUFFER: usize = 16 * 1024;

/// How an exchange reaches its server: the modem's APN, or a fake in the tests. Both log why they
/// failed.
pub trait Network {
    /// The APN, open until dropped.
    type Link;
    /// A connection to the server.
    type Server: Duplex;
    /// Opens the request's APN (`OpenApn`).
    fn open(&self, request: &MmsRequest<'_>, stop: &StopToken) -> Option<Self::Link>;
    /// Connects to the request's server through the APN only (`Resolve` and `ConnectThrough`).
    fn connect(&self, link: &Self::Link, request: &MmsRequest<'_>, stop: &StopToken) -> Option<Self::Server>;
}

/// `reason`, cut at a character boundary so that `"ERR\t<reason>"` fits Android's limit.
fn fitting(reason: &str) -> &str {
    let mut end = reason.len().min(MMS_MAX_ANSWER - MMS_ERR.len() - 1);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

fn answer<D: Duplex + ?Sized>(android: &D, answer: MmsAnswer<'_>) -> bool {
    let answer = match answer {
        MmsAnswer::Err(reason) => MmsAnswer::Err(fitting(reason)),
        ok @ MmsAnswer::Ok => ok,
    };
    let mut line = [0u8; MMS_MAX_ANSWER + 1];
    answer
        .encode(&mut line)
        .is_ok_and(|size| write_all(android, &line[..size]))
}

/// The request line. The connection stays idle until Android has an MMS to move; one byte at a
/// time, so nothing after the line is taken.
fn read_line<D: Duplex + ?Sized>(android: &D) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    while line.len() < MMS_MAX_REQUEST {
        let mut c = [0u8];
        if !matches!(android.recv(&mut c), Ok(1..)) {
            return None;
        }
        if c[0] == b'\n' {
            return Some(line);
        }
        line.push(c[0]);
    }
    None
}

/// Bytes both ways: (to the server, to Android). The server's end of data goes to Android as a
/// half-close; Android's end ends the exchange (MmsService closes the tunnel once it has the
/// answer), which also ends the server's direction.
fn pipe<A: Duplex + ?Sized, S: Duplex + ?Sized>(android: &A, server: &S) -> (u64, u64) {
    let (out, back) = (AtomicU64::new(0), AtomicU64::new(0));
    let copy = |from: &dyn Duplex, to: &dyn Duplex, count: &AtomicU64| {
        let mut buffer = vec![0u8; BUFFER];
        while let Ok(n @ 1..) = from.recv(&mut buffer) {
            if !write_all(to, &buffer[..n]) {
                break;
            }
            count.fetch_add(n as u64, Ordering::Relaxed);
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            copy(&server, &android, &back);
            android.shutdown_send();
        });
        copy(&android, &server, &out);
        server.abort(); // a receive still waiting returns
    });
    (out.into_inner(), back.into_inner())
}

/// One exchange on a connection from the daemon (`RunSession`): the request line, the APN, the
/// server, the answer line, the bytes.
pub fn run_exchange<N: Network, D: Duplex + ?Sized>(network: &N, android: &D, stop: &StopToken) {
    let Some(line) = read_line(android) else {
        return; // WSA ends, or the daemon restarted
    };
    let line = String::from_utf8_lossy(&line);
    let Ok(request) = MmsRequest::parse(&line) else {
        log!("mms: Android sent a request the host does not understand");
        answer(android, MmsAnswer::Err("bad request"));
        return;
    };
    let MmsRequest { apn, host, port, .. } = request;
    let Some(link) = network.open(&request, stop) else {
        answer(android, MmsAnswer::Err(&format!("APN {apn} not opened")));
        return;
    };
    let Some(server) = network.connect(&link, &request, stop) else {
        log!("mms: {host}:{port} did not answer through APN {apn}");
        answer(android, MmsAnswer::Err("server unreachable"));
        return;
    };
    log!("mms: Android's MMS exchange with {host}:{port} through APN {apn}");
    let (out, back) = if answer(android, MmsAnswer::Ok) {
        pipe(android, &server)
    } else {
        (0, 0)
    };
    drop(server);
    drop(link);
    log!("mms: exchange done ({out} bytes out, {back} bytes in)");
}

/// Serves Android's MMS exchanges until `stop` (`RunMmsRelay`). [`crate::run`] runs it beside the
/// RIL's bridge.
pub fn run_relay(stop: &StopToken) {
    let _com = ComApartment::mta();
    serve(
        MMS_PORT,
        "Android MMS relay",
        |socket, session| run_exchange(&CellularNetwork, socket, session),
        stop,
    );
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use super::*;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        near.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        (near, listener.accept().unwrap().0)
    }

    /// An APN of loopback: `port` of the request is the server's, 1 is refused.
    #[derive(Default)]
    struct Loopback {
        open: Arc<AtomicBool>,
    }
    struct Link(Arc<AtomicBool>);
    impl Drop for Link {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    impl Network for Loopback {
        type Link = Link;
        type Server = TcpStream;
        fn open(&self, request: &MmsRequest<'_>, _: &StopToken) -> Option<Link> {
            if request.apn.starts_with("bad") {
                return None;
            }
            assert_eq!((request.auth_type, request.user, request.password), (1, "u", "p"));
            self.open.store(true, Ordering::SeqCst);
            Some(Link(Arc::clone(&self.open)))
        }
        fn connect(&self, _: &Link, request: &MmsRequest<'_>, _: &StopToken) -> Option<TcpStream> {
            if request.port == 1 {
                return None;
            }
            TcpStream::connect((request.host, request.port)).ok()
        }
    }

    fn exchange(request: &str) -> (TcpStream, JoinHandle<()>, Arc<AtomicBool>) {
        let (mut android, host) = pair();
        let network = Loopback::default();
        let open = Arc::clone(&network.open);
        let session = std::thread::spawn(move || run_exchange(&network, &host, &StopToken::never()));
        android.write_all(request.as_bytes()).unwrap();
        (android, session, open)
    }

    fn answer_of(request: &str) -> String {
        let (mut android, session, open) = exchange(request);
        let mut text = String::new();
        android.read_to_string(&mut text).unwrap();
        session.join().unwrap();
        assert!(!open.load(Ordering::SeqCst), "the APN is closed");
        text
    }

    #[test]
    fn an_exchange_through_the_apn() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        // Bytes right after the line belong to the server.
        let (mut android, session, open) = exchange(&format!("MMS\tmms\t1\tu\tp\t127.0.0.1\t{port}\nPOST"));
        let (mut peer, _) = server.accept().unwrap();
        let mut buffer = [0u8; 4];
        android.read_exact(&mut buffer[..3]).unwrap();
        assert_eq!(&buffer[..3], b"OK\n");
        peer.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"POST");
        let answer = vec![0x5A; 100_000];
        let writer = std::thread::spawn({
            let answer = answer.clone();
            move || {
                peer.write_all(&answer).unwrap();
                peer.shutdown(Shutdown::Write).unwrap();
                let mut rest = Vec::new();
                let _ = peer.read_to_end(&mut rest);
            }
        });
        let mut got = Vec::new();
        android.read_to_end(&mut got).unwrap(); // the server's end came as a half-close
        assert_eq!(got, answer);
        assert!(open.load(Ordering::SeqCst), "open until Android closes");
        drop(android);
        session.join().unwrap();
        writer.join().unwrap();
        assert!(!open.load(Ordering::SeqCst));
    }

    #[test]
    fn android_s_end_ends_a_silent_server() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (mut android, session, _) = exchange(&format!("MMS\tmms\t1\tu\tp\t127.0.0.1\t{port}\n"));
        let (_peer, _) = server.accept().unwrap();
        let mut ok = [0u8; 3];
        android.read_exact(&mut ok).unwrap();
        drop(android);
        session.join().unwrap();
    }

    #[test]
    fn refusals() {
        assert_eq!(answer_of("SMS\tx\n"), "ERR\tbad request\n");
        assert_eq!(
            answer_of("MMS\tbad.apn\t1\tu\tp\th\t80\n"),
            "ERR\tAPN bad.apn not opened\n"
        );
        assert_eq!(answer_of("MMS\tmms\t1\tu\tp\th\t1\n"), "ERR\tserver unreachable\n");
    }

    #[test]
    fn a_long_reason_fits_android_s_line() {
        // "bad" and 2-byte letters: the limit falls inside one of them.
        let apn = format!("bad{}", "é".repeat(800));
        let text = answer_of(&format!("MMS\t{apn}\t1\tu\tp\th\t80\n"));
        let line = text.strip_suffix('\n').unwrap();
        assert!(
            line.len() <= MMS_MAX_ANSWER && line.len() >= MMS_MAX_ANSWER - 1,
            "{}",
            line.len()
        );
        assert!(line.starts_with("ERR\tAPN badéé") && line.ends_with('é'));
        assert_eq!(fitting("short"), "short");
        assert_eq!(fitting(&"x".repeat(5000)).len(), MMS_MAX_ANSWER - 4);
    }

    #[test]
    fn an_endless_request_line_and_an_early_end() {
        assert_eq!(answer_of(&"x".repeat(MMS_MAX_REQUEST)), "");
        let (android, session, _) = exchange("MMS\t");
        drop(android);
        session.join().unwrap();
    }
}
