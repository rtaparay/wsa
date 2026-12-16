// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The daemon's single poll: the host's connection and the Wi-Fi service's requests (`Bridge` of
//! `../wifi.cpp`).

use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

use wsa_guest::poll::{self, POLLIN};
use wsa_guest::socket::Socket;
use wsa_guest::stream::{Accumulator, Fixed};
use wsa_proto::wifi::{self, Connection, Header, Type};

/// 1 while the host is connected.
const BRIDGE_PROPERTY: &str = "sys.wsa.wifi.bridge";
/// The SSID's bytes in hexadecimal.
const SSID_PROPERTY: &str = "sys.wsa.wifi.ssid";
/// BSSID, RSSI, frequency, link speed and standard.
const INFO_PROPERTY: &str = "sys.wsa.wifi.info";

/// Takes a connection of the vsock listener; `None` for one that is not from the Windows host.
pub type AcceptHost = fn(&Socket) -> io::Result<Option<Socket>>;
/// Sets a system property and logs a failure.
pub type SetProperty = Box<dyn FnMut(&str, &str)>;

/// The Windows host.
struct Host {
    socket: Socket,
    input: Accumulator,
}

/// A connection of the Wi-Fi service.
struct Client {
    socket: Socket,
    request: Fixed<{ Header::SIZE }>,
    /// For the scan in progress.
    waiting: bool,
}

pub struct Bridge {
    listener: Socket,
    local: Socket,
    accept_host: AcceptHost,
    set_property: SetProperty,
    host: Option<Host>,
    scanning: bool,
    scan: Vec<u8>,
    clients: Vec<Client>,
}

fn send_frame(to: &Socket, kind: Type, payload: &[u8]) -> io::Result<()> {
    // The payload came in a frame, so its length fits.
    to.send_all(&Header::new(kind, payload.len() as u32).encode())?;
    to.send_all(payload)
}

/// `sys.wsa.wifi.info`: the access point, dBm, MHz, Mbit/s and the standard.
fn info(c: &Connection) -> String {
    let bssid = c.bssid.map(|b| format!("{b:02x}")).join(":");
    format!("{bssid},{},{},{},{}", c.rssi, c.frequency, c.link_mbps, c.standard)
}

impl Bridge {
    /// The listeners, for the host and for the Wi-Fi service, and what sets system properties.
    pub fn new(listener: Socket, local: Socket, accept_host: AcceptHost, set_property: SetProperty) -> Self {
        Self {
            listener,
            local,
            accept_host,
            set_property,
            host: None,
            scanning: false,
            scan: Vec::new(),
            clients: Vec::new(),
        }
    }

    /// Waits for the next events and handles them.
    pub fn step(&mut self) {
        let host = self.host.as_ref().map_or(-1, |h| h.socket.as_raw_fd());
        let mut fds = vec![
            poll::entry(self.listener.as_raw_fd(), POLLIN),
            poll::entry(self.local.as_raw_fd(), POLLIN),
            poll::entry(host, POLLIN),
        ];
        fds.extend(self.clients.iter().map(|c| poll::entry(c.socket.as_raw_fd(), POLLIN)));
        if poll::poll(&mut fds, -1).is_err() {
            return;
        }
        // Clients first: the host's frames below can answer and remove them.
        for i in (3..fds.len()).rev() {
            if fds[i].revents != 0 && !self.on_client(i - 3) {
                self.clients.remove(i - 3);
            }
        }
        if self.host.is_some() && fds[2].revents != 0 && !self.on_host_input() {
            self.drop_host();
        }
        if fds[0].revents & POLLIN != 0 {
            if let Ok(Some(socket)) = (self.accept_host)(&self.listener) {
                if self.host.is_some() {
                    self.drop_host(); // a restarted host: the new connection wins
                }
                self.host = Some(Host {
                    socket,
                    input: Accumulator::new(),
                });
                log::info!("host connected");
            }
        }
        if fds[1].revents & POLLIN != 0 {
            if let Ok(socket) = self.local.accept() {
                self.clients.push(Client {
                    socket,
                    request: Fixed::new(),
                    waiting: false,
                });
            }
        }
    }

    fn drop_host(&mut self) {
        self.host = None;
        self.scan = Vec::new();
        self.answer_waiting(Type::ScanFailed);
        (self.set_property)(BRIDGE_PROPERTY, "0");
        log::info!("host disconnected");
    }

    /// What the host sent. False when the stream is out of step or closed.
    fn on_host_input(&mut self) -> bool {
        let Some(host) = &mut self.host else { return true };
        let mut bytes = [0; 16 * 1024];
        match host.socket.recv(&mut bytes, true) {
            Ok(0) => return false,
            Ok(n) => host.input.extend(&bytes[..n]),
            Err(e) => return e.kind() == ErrorKind::WouldBlock,
        }
        loop {
            let Some(host) = &mut self.host else { return true };
            let frame = host.input.take(Header::SIZE, |h| match Header::decode(h) {
                Ok(header) => Ok(Header::SIZE + header.length as usize),
                Err(_) => Err(u16::from_le_bytes([h[6], h[7]])),
            });
            match frame {
                Ok(Some(mut frame)) => {
                    let payload = frame.split_off(Header::SIZE);
                    let kind = Header::decode(&frame).and_then(|h| h.kind());
                    if !self.on_host_frame(kind.ok(), payload) {
                        return false;
                    }
                }
                Ok(None) => return true,
                Err(version) => {
                    log::warn!("The host speaks another protocol (version {version})");
                    return false;
                }
            }
        }
    }

    fn on_host_frame(&mut self, kind: Option<Type>, payload: Vec<u8>) -> bool {
        match kind {
            Some(Type::Connection) => {
                if payload.len() != Connection::SIZE {
                    return false;
                }
                match Connection::decode(&payload) {
                    Ok(connection) => self.publish(&connection),
                    Err(_) => log::warn!("Bad connection from the host, ignored"),
                }
            }
            Some(Type::Scan) if wifi::decode_scan(&payload).is_err() => {
                log::warn!("Bad scan from the host, ignored");
                self.answer_waiting(Type::ScanFailed);
            }
            Some(Type::Scan) => {
                self.scan = payload;
                self.answer_waiting(Type::Scan);
            }
            Some(Type::ScanFailed) => self.answer_waiting(Type::ScanFailed),
            Some(Type::ScanRequest) | None => {} // a newer host's frame
        }
        true
    }

    /// The connection, then the bridge flag, so that a reader that sees the flag finds the values.
    fn publish(&mut self, connection: &Connection) {
        let ssid: String = connection.ssid().iter().map(|b| format!("{b:02x}")).collect();
        (self.set_property)(INFO_PROPERTY, &info(connection));
        (self.set_property)(SSID_PROPERTY, &ssid);
        (self.set_property)(BRIDGE_PROPERTY, "1");
    }

    fn answer_waiting(&mut self, answer: Type) {
        self.scanning = false;
        self.clients.retain(|client| {
            if client.waiting {
                let _ = send_frame(&client.socket, answer, &[]);
            }
            !client.waiting
        });
    }

    /// What a client sent. False when its connection is over: gone, refused or answered.
    fn on_client(&mut self, index: usize) -> bool {
        let client = &mut self.clients[index];
        if client.waiting {
            return false; // gone, or more than one request
        }
        match client.socket.recv(client.request.spare(), true) {
            Ok(n) if n > 0 => client.request.advance(n),
            Err(e) => return e.kind() == ErrorKind::WouldBlock,
            Ok(_) => return false,
        }
        let Some(bytes) = client.request.complete() else {
            return true;
        };
        let Ok(request) = Header::decode(bytes) else {
            return false;
        };
        if request.length != 0 {
            return false;
        }
        match (request.kind(), &self.host) {
            (Ok(Type::Scan), _) => {
                let _ = send_frame(&client.socket, Type::Scan, &self.scan);
                false
            }
            (Ok(Type::ScanRequest), Some(host)) => {
                if !self.scanning {
                    self.scanning = send_frame(&host.socket, Type::ScanRequest, &[]).is_ok();
                }
                client.waiting = self.scanning;
                if !self.scanning {
                    // The host went: drop_host follows when poll sees it.
                    let _ = send_frame(&client.socket, Type::ScanFailed, &[]);
                }
                client.waiting
            }
            _ => {
                let _ = send_frame(&client.socket, Type::ScanFailed, &[]);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::Duration;
    use wsa_proto::wifi::{push_bss, Bss};

    struct Bench {
        bridge: Bridge,
        dir: PathBuf,
        properties: Rc<RefCell<Vec<String>>>,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("wsa-wifi-{}-{name}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let listen = |name: &str| Socket::from(UnixListener::bind(dir.join(name)).unwrap());
            let properties = Rc::new(RefCell::new(Vec::new()));
            let log = Rc::clone(&properties);
            let bridge = Bridge::new(
                listen("host"),
                listen("service"),
                |l| l.accept().map(Some),
                Box::new(move |name, value| log.borrow_mut().push(format!("{name}={value}"))),
            );
            Self {
                bridge,
                dir,
                properties,
            }
        }

        fn connect(&mut self, name: &str) -> UnixStream {
            let stream = UnixStream::connect(self.dir.join(name)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            self.bridge.step();
            stream
        }

        fn say(&mut self, stream: &mut UnixStream, bytes: &[u8]) {
            stream.write_all(bytes).unwrap();
            self.bridge.step();
        }

        /// A request of the Wi-Fi service.
        fn ask(&mut self, kind: Type) -> UnixStream {
            let mut client = self.connect("service");
            self.say(&mut client, &Header::new(kind, 0).encode());
            client
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn frame(kind: Type, payload: &[u8]) -> Vec<u8> {
        [&Header::new(kind, payload.len() as u32).encode()[..], payload].concat()
    }

    /// Everything until the daemon closes.
    fn answer(client: &mut UnixStream) -> Vec<u8> {
        let mut all = Vec::new();
        client.read_to_end(&mut all).unwrap();
        all
    }

    fn connection() -> Connection {
        let mut ssid = [0; 32];
        ssid[..4].copy_from_slice(&[b'C', b'a', b's', 0xE1]);
        Connection {
            rssi: -55,
            frequency: 5180,
            link_mbps: 866,
            standard: 5,
            ssid_length: 4,
            ssid,
            bssid: [0, 0x1A, 0x2B, 0x3C, 0x4D, 0xFF],
            reserved: 0,
        }
    }

    fn scan() -> Vec<u8> {
        let bss = Bss {
            rssi: -40,
            frequency: 2412,
            age_ms: 5,
            capability: 0x11,
            ie_length: 0,
            bssid: [1; 6],
            ssid_length: 0,
            reserved: 0,
            ssid: [0; 32],
        };
        let mut out = vec![0; 2 * Bss::SIZE + 3];
        let at = push_bss(&bss, &[0, 1, b'x'], &mut out, 0).unwrap();
        push_bss(&bss, &[], &mut out, at).unwrap();
        out
    }

    #[test]
    fn publishes_the_connection() {
        let mut b = Bench::new("publish");
        let mut host = b.connect("host");
        let good = frame(Type::Connection, &connection().encode());
        b.say(&mut host, &good[..20]);
        assert!(b.properties.borrow().is_empty());
        b.say(&mut host, &good[20..]);
        // Values that make no sense are ignored, the connection goes on.
        let bad = Connection {
            rssi: 1,
            ..connection()
        };
        b.say(&mut host, &frame(Type::Connection, &bad.encode()));
        assert_eq!(
            *b.properties.borrow(),
            [
                "sys.wsa.wifi.info=00:1a:2b:3c:4d:ff,-55,5180,866,5",
                "sys.wsa.wifi.ssid=436173e1",
                "sys.wsa.wifi.bridge=1"
            ]
        );
        // Another size is another protocol.
        b.say(&mut host, &frame(Type::Connection, &[0; 55]));
        assert!(b.bridge.host.is_none());
        assert_eq!(b.properties.borrow().last().unwrap(), "sys.wsa.wifi.bridge=0");
    }

    #[test]
    fn scans_are_kept_and_waited_for() {
        let mut b = Bench::new("scan");
        // No host: an empty list, and no scan.
        assert_eq!(answer(&mut b.ask(Type::Scan)), frame(Type::Scan, &[]));
        assert_eq!(answer(&mut b.ask(Type::ScanRequest)), frame(Type::ScanFailed, &[]));
        let mut host = b.connect("host");
        let (mut first, mut second) = (b.ask(Type::ScanRequest), b.ask(Type::ScanRequest));
        let mut request = [0; Header::SIZE];
        host.read_exact(&mut request).unwrap();
        assert_eq!(request, Header::new(Type::ScanRequest, 0).encode());
        host.set_nonblocking(true).unwrap();
        assert_eq!(host.read(&mut request).unwrap_err().kind(), ErrorKind::WouldBlock); // one request
        b.say(&mut host, &frame(Type::Scan, &scan()));
        for client in [&mut first, &mut second] {
            assert_eq!(answer(client), frame(Type::Scan, &[]));
        }
        assert_eq!(answer(&mut b.ask(Type::Scan)), frame(Type::Scan, &scan()));
        // A bad list ends the wait and the last good one stays.
        let mut third = b.ask(Type::ScanRequest);
        b.say(&mut host, &frame(Type::Scan, &scan()[1..]));
        assert_eq!(answer(&mut third), frame(Type::ScanFailed, &[]));
        assert_eq!(answer(&mut b.ask(Type::Scan)), frame(Type::Scan, &scan()));
        // The host's end ends the wait too, and the list goes with it.
        let mut fourth = b.ask(Type::ScanRequest);
        drop(host);
        b.bridge.step();
        assert_eq!(answer(&mut fourth), frame(Type::ScanFailed, &[]));
        assert_eq!(answer(&mut b.ask(Type::Scan)), frame(Type::Scan, &[]));
    }

    #[test]
    fn a_large_scan_comes_in_pieces() {
        let mut b = Bench::new("large");
        let mut host = b.connect("host");
        let bss = Bss::decode(&scan()).unwrap();
        let mut payload = vec![0; 250 * (Bss::SIZE + 4096)];
        let mut at = 0;
        for _ in 0..250 {
            at = push_bss(&bss, &[7; 4096], &mut payload, at).unwrap();
        }
        let sent = frame(Type::Scan, &payload);
        let writer = std::thread::spawn(move || {
            host.write_all(&sent).unwrap();
            host
        });
        while b.bridge.scan.is_empty() {
            b.bridge.step();
        }
        assert!(b.bridge.scan == payload);
        writer.join().unwrap();
    }

    #[test]
    fn bad_clients_and_hosts_are_dropped() {
        let mut b = Bench::new("bad");
        for request in [
            Header {
                magic: 0,
                ..Header::new(Type::Scan, 0)
            },
            Header {
                version: 1,
                ..Header::new(Type::Scan, 0)
            },
            Header::new(Type::Scan, 1),
        ] {
            let mut client = b.connect("service");
            b.say(&mut client, &request.encode());
            assert!(answer(&mut client).is_empty());
        }
        let mut host = b.connect("host");
        let mut client = b.ask(Type::ScanRequest);
        b.say(&mut client, b"more"); // one request per connection
        assert!(b.bridge.clients.is_empty());
        b.say(
            &mut host,
            &Header {
                version: 1,
                ..Header::new(Type::Scan, 0)
            }
            .encode(),
        );
        assert!(b.bridge.host.is_none());
        // A frame of a newer host is skipped; a newer connection replaces the older one.
        let mut host = b.connect("host");
        b.say(
            &mut host,
            &Header {
                kind: 77,
                ..Header::new(Type::Scan, 0)
            }
            .encode(),
        );
        assert!(b.bridge.host.is_some());
        let _newer = b.connect("host");
        let _ = answer(&mut host);
        assert!(b.bridge.host.is_some());
    }
}
