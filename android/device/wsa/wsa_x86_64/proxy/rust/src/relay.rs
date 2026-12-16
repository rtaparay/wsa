// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The daemon's single poll: the host's control connection, its data connections until their hello
//! is in, and the apps that wait for one (`Relay` of `../proxy.cpp`).

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

use wsa_guest::poll::{self, POLLERR, POLLHUP, POLLIN, POLLRDHUP};
use wsa_guest::socket::Socket;
use wsa_guest::stream::{Accumulator, Fixed};
use wsa_proto::proxy::{encode_open, Config, DataHello, Header, Type};

use crate::join::join;

/// Takes a connection of a vsock listener; `None` for one that is not from the Windows host.
pub type AcceptHost = fn(&Socket) -> io::Result<Option<Socket>>;

/// The host's control connection.
struct Host {
    socket: Socket,
    input: Accumulator,
}

/// A data connection until its hello is in.
struct Incoming {
    socket: Socket,
    hello: Fixed<{ DataHello::SIZE }>,
}

pub struct Relay {
    control: Socket,
    data: Socket,
    local: Socket,
    accept_host: AcceptHost,
    publish: Box<dyn FnMut(bool)>,
    host: Option<Host>,
    enabled: bool,
    next: u32,
    /// Id -> the app's connection, until the host's data connection.
    waiting: BTreeMap<u32, Socket>,
    incoming: Vec<Incoming>,
}

impl Relay {
    /// The three listeners, and what tells Android whether there is a proxy.
    pub fn new(
        control: Socket,
        data: Socket,
        local: Socket,
        accept_host: AcceptHost,
        publish: Box<dyn FnMut(bool)>,
    ) -> Self {
        Self {
            control,
            data,
            local,
            accept_host,
            publish,
            host: None,
            enabled: false,
            next: 1,
            waiting: BTreeMap::new(),
            incoming: Vec::new(),
        }
    }

    /// Waits for the next events and handles them.
    pub fn step(&mut self) {
        let host = self.host.as_ref().map_or(-1, |h| h.socket.as_raw_fd());
        let mut fds = vec![
            poll::entry(self.control.as_raw_fd(), POLLIN),
            poll::entry(self.data.as_raw_fd(), POLLIN),
            poll::entry(self.local.as_raw_fd(), POLLIN),
            poll::entry(host, POLLIN),
        ];
        fds.extend(self.incoming.iter().map(|i| poll::entry(i.socket.as_raw_fd(), POLLIN)));
        // Apps waiting for the host's data connection: only their end is watched (their request
        // stays unread for the proxy), so that one the host never connects for goes when the app
        // gives up, not only when the host goes.
        let waiting_start = fds.len();
        let waiting_ids: Vec<u32> = self.waiting.keys().copied().collect();
        fds.extend(self.waiting.values().map(|s| poll::entry(s.as_raw_fd(), POLLRDHUP)));
        if poll::poll(&mut fds, -1).is_err() {
            return;
        }
        for i in (4..waiting_start).rev() {
            if fds[i].revents != 0 {
                self.on_incoming(i - 4);
            }
        }
        for (id, fd) in waiting_ids.iter().zip(&fds[waiting_start..]) {
            if fd.revents & (POLLRDHUP | POLLHUP | POLLERR) != 0 {
                self.waiting.remove(id); // gone already if its data connection came above
            }
        }
        if self.host.is_some() && fds[3].revents != 0 && !self.on_host_input() {
            self.drop_host();
        }
        if fds[0].revents & POLLIN != 0 {
            if let Ok(Some(socket)) = (self.accept_host)(&self.control) {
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
            if let Ok(Some(socket)) = (self.accept_host)(&self.data) {
                self.incoming.push(Incoming {
                    socket,
                    hello: Fixed::new(),
                });
            }
        }
        if fds[2].revents & POLLIN != 0 {
            self.on_app();
        }
    }

    fn drop_host(&mut self) {
        self.host = None;
        if self.enabled {
            (self.publish)(false);
        }
        self.enabled = false;
        self.waiting.clear();
        log::info!("host disconnected");
    }

    /// What the host sent. False when the stream is out of step or closed.
    fn on_host_input(&mut self) -> bool {
        let Some(host) = &mut self.host else { return true };
        let mut bytes = [0; 512];
        match host.socket.recv(&mut bytes, true) {
            Ok(0) => return false,
            Ok(n) => host.input.extend(&bytes[..n]),
            Err(e) => return e.kind() == ErrorKind::WouldBlock,
        }
        loop {
            let frame = host.input.take(Header::SIZE, |h| match Header::decode(h) {
                Ok(header) => Ok(Header::SIZE + header.length as usize),
                Err(_) => Err(u16::from_le_bytes([h[6], h[7]])),
            });
            let frame = match frame {
                Ok(Some(frame)) => frame,
                Ok(None) => return true,
                Err(version) => {
                    log::warn!("The host speaks another protocol (version {version})");
                    return false;
                }
            };
            let (header, payload) = frame.split_at(Header::SIZE);
            let is_config = Header::decode(header).and_then(|h| h.kind()) == Ok(Type::Config);
            // Anything else: a newer host's frame.
            let Some(config) = Config::decode(payload).ok().filter(|_| is_config) else {
                continue;
            };
            let enabled = config.enabled == 1;
            if enabled != self.enabled {
                self.enabled = enabled;
                (self.publish)(enabled);
                log::info!(
                    "{}",
                    if enabled {
                        "Windows uses a proxy: Android's connections go through it"
                    } else {
                        "Windows uses no proxy"
                    }
                );
            }
        }
    }

    /// An app's connection to the local port: handed to the host, or closed when nothing can take it.
    fn on_app(&mut self) {
        let Ok(app) = self.local.accept() else { return };
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        // When the send fails the host went: drop_host follows when poll sees it.
        match &self.host {
            Some(host) if self.enabled && host.socket.send_all(&encode_open(id)).is_ok() => {
                self.waiting.insert(id, app);
            }
            _ => {}
        }
    }

    fn on_incoming(&mut self, index: usize) {
        let incoming = &mut self.incoming[index];
        match incoming.socket.recv(incoming.hello.spare(), true) {
            Ok(n) if n > 0 => incoming.hello.advance(n),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return,
            _ => {
                self.incoming.remove(index);
                return;
            }
        }
        let Some(hello) = incoming.hello.complete().map(|h| DataHello::decode(h)) else {
            return;
        };
        let host = self.incoming.remove(index).socket;
        let Some(app) = hello.ok().and_then(|hello| self.waiting.remove(&hello.id)) else {
            return;
        };
        let pair = std::thread::Builder::new().spawn(move || {
            let _ = join(&app, &host); // a failure ends the pair, as its end does
        });
        if let Err(e) = pair {
            log::error!("Cannot join a connection: {e}");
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
    use wsa_proto::proxy::{decode_open, encode_config};

    /// A relay over local sockets; `published` is what Android was told.
    struct Bench {
        relay: Relay,
        dir: PathBuf,
        published: Rc<RefCell<Vec<bool>>>,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("wsa-proxy-{}-{name}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let listen = |name: &str| Socket::from(UnixListener::bind(dir.join(name)).unwrap());
            let published = Rc::new(RefCell::new(Vec::new()));
            let log = Rc::clone(&published);
            let relay = Relay::new(
                listen("control"),
                listen("data"),
                listen("local"),
                |l| l.accept().map(Some),
                Box::new(move |on| log.borrow_mut().push(on)),
            );
            Self { relay, dir, published }
        }

        /// Connects to a listener; the relay takes the connection.
        fn connect(&mut self, name: &str) -> UnixStream {
            let stream = UnixStream::connect(self.dir.join(name)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            self.relay.step();
            stream
        }

        fn say(&mut self, stream: &mut UnixStream, bytes: &[u8]) {
            stream.write_all(bytes).unwrap();
            self.relay.step();
        }

        fn enabled_host(&mut self) -> UnixStream {
            let mut host = self.connect("control");
            self.say(&mut host, &encode_config(true));
            host
        }

        fn open(&mut self, host: &mut UnixStream) -> (UnixStream, u32) {
            let app = self.connect("local");
            let mut frame = [0; Header::SIZE + 4];
            host.read_exact(&mut frame).unwrap();
            assert_eq!(Header::decode(&frame).unwrap().kind(), Ok(Type::Open));
            (app, decode_open(&frame[Header::SIZE..]).unwrap())
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn closed(stream: &mut UnixStream) -> bool {
        matches!(stream.read(&mut [0; 1]), Ok(0))
    }

    #[test]
    fn joins_an_app_with_the_hosts_data_connection() {
        let mut b = Bench::new("join");
        let mut host = b.enabled_host();
        let (mut app, first) = b.open(&mut host);
        let (_other, second) = b.open(&mut host);
        assert_eq!((first, second), (1, 2));
        app.write_all(b"GET").unwrap();
        // The hello in two pieces, with the proxy's first bytes right behind it.
        let mut data = b.connect("data");
        let hello = DataHello::new(first).encode();
        b.say(&mut data, &hello[..3]);
        assert_eq!(b.relay.incoming.len(), 1);
        let mut rest = hello[3..].to_vec();
        rest.extend(b"200");
        b.say(&mut data, &rest);
        assert!(b.relay.incoming.is_empty());
        assert_eq!(b.relay.waiting.keys().collect::<Vec<_>>(), [&second]);
        let mut buffer = [0; 3];
        data.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"GET");
        app.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"200");
    }

    #[test]
    fn publishes_only_changes_and_the_hosts_end() {
        let mut b = Bench::new("publish");
        let mut host = b.connect("control");
        // Byte by byte, a frame of an unknown type, then several frames at once.
        for byte in encode_config(false) {
            b.say(&mut host, &[byte]);
        }
        b.say(
            &mut host,
            &[
                &Header {
                    kind: 9,
                    ..Header::new(Type::Open, 2)
                }
                .encode()[..],
                b"xy",
            ]
            .concat(),
        );
        assert!(b.published.borrow().is_empty());
        b.say(
            &mut host,
            &[encode_config(true), encode_config(true), encode_config(false)].concat(),
        );
        assert_eq!(*b.published.borrow(), [true, false]);
        b.say(&mut host, &encode_config(true));
        drop(host);
        b.relay.step();
        assert_eq!(*b.published.borrow(), [true, false, true, false]);
        assert!(b.relay.host.is_none());
    }

    #[test]
    fn a_host_out_of_step_is_dropped() {
        for (name, frame) in [
            (
                "magic",
                Header {
                    magic: 1,
                    ..Header::new(Type::Config, 0)
                },
            ),
            (
                "version",
                Header {
                    version: 2,
                    ..Header::new(Type::Config, 0)
                },
            ),
            ("length", Header::new(Type::Config, 65)),
        ] {
            let mut b = Bench::new(name);
            let mut host = b.connect("control");
            b.say(&mut host, &frame.encode());
            assert!(b.relay.host.is_none());
            assert!(closed(&mut host));
        }
    }

    #[test]
    fn apps_are_closed_when_nothing_takes_them() {
        let mut b = Bench::new("closed");
        assert!(closed(&mut b.connect("local"))); // no host
        let mut host = b.connect("control");
        assert!(closed(&mut b.connect("local"))); // no proxy in Windows
        b.say(&mut host, &encode_config(true));
        let (mut app, _) = b.open(&mut host);
        let mut newer = b.connect("control"); // a restarted host wins
        assert!(closed(&mut app) && closed(&mut host));
        b.say(&mut newer, &encode_config(true));
        let (app, _) = b.open(&mut newer);
        drop(app); // the app gives up
        b.relay.step();
        assert!(b.relay.waiting.is_empty());
    }

    #[test]
    fn data_connections_nobody_waits_for_are_closed() {
        let mut b = Bench::new("data");
        let mut host = b.enabled_host();
        let (_app, id) = b.open(&mut host);
        let mut unknown = b.connect("data");
        b.say(&mut unknown, &DataHello::new(id + 1).encode());
        assert!(closed(&mut unknown));
        let mut bad = b.connect("data");
        b.say(&mut bad, &DataHello { magic: 0, id }.encode());
        assert!(closed(&mut bad));
        drop(b.connect("data"));
        b.relay.step();
        assert!(b.relay.incoming.is_empty());
        assert_eq!(b.relay.waiting.len(), 1);
    }
}
