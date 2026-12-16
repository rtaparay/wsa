// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's connection (`Serve` and `Run` of `../touch.cpp`).

use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

use wsa_guest::errno;
use wsa_guest::input::InputEvent;
use wsa_guest::poll::{self, POLLIN};
use wsa_guest::socket::Socket;
use wsa_guest::stream::Accumulator;
use wsa_proto::touch::{decode_contacts, encode_hello_answer, Contact, Frame, HelloAnswer, Op, MAX_PACKAGE, SLOTS};

use crate::fingers::Fingers;

/// The app in front on Windows, for system_server (org.wsanext.server.TouchDisplay).
const TARGET_PROPERTY: &str = "sys.wsa.touch.package";

/// Takes a connection of the vsock listener; `None` for one that is not from the Windows host.
pub type AcceptHost = fn(&Socket) -> io::Result<Option<Socket>>;
/// Writes one input frame to the touchscreen, with one time.
pub type WriteEvents = Box<dyn FnMut(&[InputEvent]) -> io::Result<()>>;
/// Sets a system property.
pub type SetProperty = Box<dyn FnMut(&str, &str) -> io::Result<()>>;

struct Host {
    socket: Socket,
    input: Accumulator,
}

pub struct Server {
    listener: Socket,
    accept_host: AcceptHost,
    write: WriteEvents,
    set_property: SetProperty,
    fingers: Fingers,
    host: Option<Host>,
}

/// A package name as Android allows it: letters, digits, '_' and '.'.
fn package_name(name: &[u8]) -> Option<&str> {
    let allowed = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.');
    if name.is_empty() || name.len() > usize::from(MAX_PACKAGE) || !name.iter().all(allowed) {
        return None;
    }
    std::str::from_utf8(name).ok()
}

impl Server {
    /// The listener, the touchscreen and what sets system properties.
    pub fn new(listener: Socket, accept_host: AcceptHost, write: WriteEvents, set_property: SetProperty) -> Self {
        Self {
            listener,
            accept_host,
            write,
            set_property,
            fingers: Fingers::default(),
            host: None,
        }
    }

    /// Waits for the next events and handles them.
    pub fn step(&mut self) {
        let host = self.host.as_ref().map_or(-1, |h| h.socket.as_raw_fd());
        let mut fds = [
            poll::entry(self.listener.as_raw_fd(), POLLIN),
            poll::entry(host, POLLIN),
        ];
        if poll::poll(&mut fds, -1).is_err() {
            return;
        }
        if fds[0].revents & POLLIN != 0 {
            if let Ok(Some(socket)) = (self.accept_host)(&self.listener) {
                if self.host.take().is_some() {
                    self.release_all(); // a restarted host: the new connection wins
                }
                self.host = Some(Host {
                    socket,
                    input: Accumulator::new(),
                });
                log::info!("host connected");
                return; // fds[1] belonged to the previous host
            }
        }
        if self.host.is_some() && fds[1].revents != 0 && !self.on_host_input() {
            self.host = None;
            self.release_all();
            log::info!("host disconnected");
        }
    }

    /// Writes a frame to the touchscreen; a failure is logged and the connection goes on.
    fn play(&mut self, events: &[InputEvent]) {
        if events.is_empty() {
            return;
        }
        if let Err(e) = (self.write)(events) {
            log::error!("Cannot write {} input events: {}", events.len(), errno::text(&e));
        }
    }

    fn release_all(&mut self) {
        let events = self.fingers.release_all();
        self.play(&events);
    }

    /// What the host sent. False ends the connection.
    fn on_host_input(&mut self) -> bool {
        let Some(host) = &mut self.host else { return true };
        let mut bytes = [0; 4096];
        match host.socket.recv(&mut bytes, true) {
            Ok(0) => return false,
            Ok(n) => host.input.extend(&bytes[..n]),
            Err(e) => return e.kind() == ErrorKind::WouldBlock,
        }
        loop {
            let Some(host) = &mut self.host else { return true };
            let message = host.input.take(Frame::SIZE, |h| match Frame::decode(h) {
                Ok(frame) => Ok(Frame::SIZE + usize::from(frame.length)),
                Err(_) => Err((h[4], u16::from_le_bytes([h[6], h[7]]))),
            });
            match message {
                Ok(Some(message)) => {
                    let (header, payload) = message.split_at(Frame::SIZE);
                    let Ok(frame) = Frame::decode(header) else { return false };
                    if !self.on_message(&frame, payload) {
                        return false;
                    }
                }
                Ok(None) => return true,
                Err((op, length)) => {
                    log::warn!("Bad frame from the host (op {op}, {length} bytes)");
                    return false;
                }
            }
        }
    }

    /// One message from the host. False ends the connection.
    fn on_message(&mut self, frame: &Frame, payload: &[u8]) -> bool {
        match frame.op() {
            Ok(Op::Hello) => {
                let version = payload.first_chunk().map_or(0, |v| u32::from_le_bytes(*v));
                log::info!("host speaks protocol {version}");
                let Some(host) = &self.host else { return false };
                return host
                    .socket
                    .send_all(&encode_hello_answer(&HelloAnswer::default()))
                    .is_ok();
            }
            Ok(Op::Contacts) => {
                let mut contacts = [Contact::default(); SLOTS as usize];
                let Ok(count) = decode_contacts(frame, payload, &mut contacts) else {
                    log::warn!("Bad contacts from the host ({}, {} bytes)", frame.count, frame.length);
                    return false;
                };
                let events = self.fingers.apply(&contacts[..count]);
                self.play(&events);
            }
            Ok(Op::Release) => self.release_all(),
            Ok(Op::Target) => self.set_target(payload),
            Err(_) => log::warn!("Unknown op {} from the host, ignored", frame.op),
        }
        true
    }

    /// Publishes the app in front; system_server waits for the property to change.
    fn set_target(&mut self, name: &[u8]) {
        let Some(package) = package_name(name) else {
            log::warn!("Bad package name from the host ({} bytes), ignored", name.len());
            return;
        };
        if (self.set_property)(TARGET_PROPERTY, package).is_err() {
            log::error!("Cannot set {TARGET_PROPERTY} to {package}");
            return;
        }
        log::info!("{package} in front");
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
    use wsa_guest::input::{EV_KEY, EV_SYN};
    use wsa_proto::touch::{encode_contacts, encode_hello, encode_release, encode_target, DOWN};

    struct Bench {
        server: Server,
        path: PathBuf,
        frames: Rc<RefCell<Vec<Vec<InputEvent>>>>,
        targets: Rc<RefCell<Vec<String>>>,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("wsa-touch-{}-{name}", std::process::id()));
            let listener = Socket::from(UnixListener::bind(&path).unwrap());
            let (frames, targets) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
            let (played, set) = (Rc::clone(&frames), Rc::clone(&targets));
            let server = Server::new(
                listener,
                |l| l.accept().map(Some),
                Box::new(move |events| {
                    played.borrow_mut().push(events.to_vec());
                    Ok(())
                }),
                Box::new(move |name, value| {
                    set.borrow_mut().push(format!("{name}={value}"));
                    Ok(())
                }),
            );
            Self {
                server,
                path,
                frames,
                targets,
            }
        }

        fn connect(&mut self) -> UnixStream {
            let stream = UnixStream::connect(&self.path).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            self.server.step();
            stream
        }

        fn say(&mut self, host: &mut UnixStream, bytes: &[u8]) {
            host.write_all(bytes).unwrap();
            self.server.step();
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn down(slot: u8) -> Vec<u8> {
        let mut out = vec![0; 64];
        let n = encode_contacts(
            &[Contact {
                slot,
                flags: DOWN,
                ..Contact::default()
            }],
            &mut out,
        )
        .unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn plays_what_the_host_sends() {
        let mut b = Bench::new("plays");
        let mut host = b.connect();
        b.say(&mut host, &encode_hello());
        let mut answer = [0; Frame::SIZE + HelloAnswer::SIZE];
        host.read_exact(&mut answer).unwrap();
        assert_eq!(answer, encode_hello_answer(&HelloAnswer::default()));
        // A message in two pieces, then three at once: one input frame each.
        b.say(&mut host, &down(0)[..11]);
        assert!(b.frames.borrow().is_empty());
        b.say(&mut host, &down(0)[11..]);
        b.say(&mut host, &[down(0), down(1), encode_release().to_vec()].concat());
        let frames = b.frames.borrow();
        assert_eq!(frames.len(), 4);
        assert!(frames
            .iter()
            .all(|f| f.iter().filter(|e| e.kind == EV_SYN).count() == 1));
    }

    #[test]
    fn the_hosts_end_lifts_every_finger() {
        let mut b = Bench::new("end");
        let mut host = b.connect();
        b.say(&mut host, &down(2));
        let mut newer = b.connect();
        assert_eq!(b.frames.borrow().len(), 2); // the older host's finger went up
        assert_eq!(host.read(&mut [0]).unwrap(), 0);
        b.say(&mut newer, &down(2));
        drop(newer);
        b.server.step();
        assert!(b.server.host.is_none());
        let frames = b.frames.borrow();
        assert!(frames[3].iter().any(|e| e.kind == EV_KEY && e.value == 0));
    }

    #[test]
    fn names_the_app_in_front() {
        let mut b = Bench::new("target");
        let mut host = b.connect();
        let mut out = [0; 128];
        for name in ["org.example.Game_2", "bad name", "x/y"] {
            let n = encode_target(name.as_bytes(), &mut out).unwrap();
            b.say(&mut host, &out[..n]);
        }
        b.say(&mut host, &Frame::new(Op::Target, 0, 0).encode());
        b.say(
            &mut host,
            &[&Frame::new(Op::Target, 0, 92).encode()[..], &[b'a'; 92]].concat(),
        );
        b.say(
            &mut host,
            &Frame {
                op: 9,
                ..Frame::new(Op::Release, 0, 0)
            }
            .encode(),
        ); // unknown: ignored
        assert_eq!(*b.targets.borrow(), ["sys.wsa.touch.package=org.example.Game_2"]);
        assert!(b.server.host.is_some());
    }

    #[test]
    fn bad_messages_end_the_connection() {
        let contacts = |count, length| Frame::new(Op::Contacts, count, length).encode().to_vec();
        for (i, message) in [
            Frame {
                magic: 0,
                ..Frame::new(Op::Release, 0, 0)
            }
            .encode()
            .to_vec(),
            Frame::new(Op::Release, 0, 97).encode().to_vec(),
            [contacts(1, 7), vec![0; 7]].concat(),
            [contacts(11, 88), vec![0; 88]].concat(),
        ]
        .into_iter()
        .enumerate()
        {
            let mut b = Bench::new(&format!("bad{i}"));
            let mut host = b.connect();
            b.say(&mut host, &message);
            assert!(b.server.host.is_none());
            assert_eq!(host.read(&mut [0]).unwrap(), 0);
        }
    }
}
