// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The HAL between an NFC stack and Windows, over local sockets.

use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::Duration;

use wsa_nci::{Protocol, Tag};

use super::*;

const SOON: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Told {
    Event(Event),
    Data(Vec<u8>),
}

type Died = Box<dyn Fn() + Send + Sync>;

struct Stack {
    told: Sender<Told>,
    died: Sender<Died>,
}

impl Callbacks for Stack {
    fn watch(&self, died: Died) {
        let _ = self.died.send(died);
    }
    fn send_data(&self, packet: &[u8]) -> bool {
        self.told.send(Told::Data(packet.to_vec())).is_ok()
    }
    fn send_event(&self, event: Event) -> bool {
        self.told.send(Told::Event(event)).is_ok()
    }
}

struct Setup {
    nfc: Arc<Nfc>,
    path: PathBuf,
}

/// An open HAL: what the stack hears, and how it dies.
struct Open {
    heard: Receiver<Told>,
    died: Receiver<Died>,
}

impl Setup {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wsa-nfc-{}-{next}", std::process::id()));
        let at = path.clone();
        let listen = move || Some(Socket::from(UnixListener::bind(&at).ok()?));
        let (nfc, worker) = Worker::new(Box::new(listen), |l| l.accept().map(Some)).unwrap();
        thread::spawn(move || worker.run());
        Self { nfc, path }
    }

    fn open(&self) -> Open {
        let ((told, heard), (died_at, died)) = (channel(), channel());
        self.nfc.open(Box::new(Stack { told, died: died_at })).unwrap();
        let open = Open { heard, died };
        open.hears(Told::Event(Event::Opened));
        open
    }

    fn windows(&self) -> Windows {
        let mut socket = None;
        for _ in 0..1000 {
            socket = UnixStream::connect(&self.path).ok();
            if socket.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let socket = socket.unwrap();
        socket.set_read_timeout(Some(SOON)).unwrap();
        Windows {
            socket,
            controller: Controller::default(),
        }
    }

    fn write(&self, packet: &[u8]) {
        assert_eq!(self.nfc.write(packet), Ok(packet.len()));
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Open {
    fn hears(&self, told: Told) {
        assert_eq!(self.heard.recv_timeout(SOON), Ok(told));
    }
    fn data(&self, packet: &[u8]) {
        self.hears(Told::Data(packet.to_vec()));
    }
    fn nothing_more(&self) {
        assert!(self.heard.recv_timeout(Duration::from_millis(50)).is_err());
    }
}

/// The controller on Windows.
struct Windows {
    socket: UnixStream,
    controller: Controller,
}

impl Windows {
    fn read(&mut self) -> Vec<u8> {
        let mut packet = vec![0; 3];
        self.socket.read_exact(&mut packet).unwrap();
        packet.resize(3 + usize::from(packet[2]), 0);
        self.socket.read_exact(&mut packet[3..]).unwrap();
        packet
    }

    fn answer(&mut self) {
        for packet in self.controller.take_packets() {
            self.socket.write_all(&packet).unwrap();
        }
    }

    /// Reads and answers `count` packets, the way the bridge does.
    fn serve(&mut self, count: usize) {
        for _ in 0..count {
            let packet = self.read();
            self.controller.packet(&packet);
            self.answer();
        }
    }
}

const RESET: [u8; 4] = [0x20, 0, 1, 1];
const INIT: [u8; 5] = [0x20, 1, 2, 0, 0];
const MAP: [u8; 7] = [0x21, 0, 4, 1, 4, 1, 2];
const DISCOVER: [u8; 6] = [0x21, 3, 3, 1, 0, 1];

/// Resets and starts discovery; the answers are checked, whoever gives them.
fn discover(setup: &Setup, open: &Open) {
    setup.write(&RESET);
    open.data(&[0x40, 0, 1, 0]);
    open.data(&[0x60, 0, 5, 2, 1, 0x20, 0, 0]);
    setup.write(&INIT);
    let Told::Data(init) = open.heard.recv_timeout(SOON).unwrap() else {
        panic!()
    };
    assert_eq!(init[..4], [0x40, 1, 18, 0]);
    setup.write(&MAP);
    open.data(&[0x41, 0, 1, 0]);
    setup.write(&DISCOVER);
    open.data(&[0x41, 3, 1, 0]);
}

#[test]
fn idle_without_windows() {
    let setup = Setup::new();
    assert_eq!(setup.nfc.write(&RESET), Err(Failed)); // not open
    let open = setup.open();
    discover(&setup, &open);
    setup.nfc.core_initialized().unwrap();
    open.hears(Told::Event(Event::PostInit));
    setup.nfc.pre_discover().unwrap();
    open.hears(Told::Event(Event::PreDiscover));
    assert_eq!(setup.nfc.write(&[0x20, 0, 1]), Err(Failed)); // not a whole packet
    setup.nfc.power_cycle().unwrap();
    open.hears(Told::Event(Event::Opened));
    setup.write(&MAP); // as after power on: not initialized
    open.data(&[0x41, 0, 1, 4]);
    setup.nfc.close().unwrap();
    open.hears(Told::Event(Event::Closed));
    assert_eq!(setup.nfc.close(), Err(Failed));
    assert!(open.heard.recv_timeout(SOON).is_err()); // let go
}

#[test]
fn windows_takes_over_and_leaves() {
    let setup = Setup::new();
    let open = setup.open();
    discover(&setup, &open);

    // Windows gets the state, and its answers to that are not for the stack.
    let mut windows = setup.windows();
    windows.serve(4); // reset, init, map, discover
    open.nothing_more();
    windows.controller.card(Some(Tag {
        protocol: Protocol::IsoDep,
        uid: vec![1, 2, 3, 4],
    }));
    windows.answer();
    let Told::Data(activated) = open.heard.recv_timeout(SOON).unwrap() else {
        panic!()
    };
    assert_eq!(activated[..2], [0x61, 5]);

    // A command is answered by Windows, an APDU goes there only.
    setup.write(&[0x20, 3, 2, 1, 0]);
    windows.serve(1);
    open.data(&[0x40, 3, 6, 0, 1, 0, 2, 0xf4, 1]);
    setup.write(&[0, 0, 2, 0xaa, 0xbb]);
    assert_eq!(windows.read(), [0, 0, 2, 0xaa, 0xbb]);
    open.nothing_more();

    // Windows goes in the middle of a command: the local controller answers it, and the tag is lost.
    setup.write(&[0x20, 3, 2, 1, 0]);
    windows.read();
    drop(windows);
    open.data(&[0x40, 3, 6, 0, 1, 0, 2, 0xf4, 1]);
    open.data(&[0x61, 6, 2, 3, 2]);
    open.nothing_more();

    // And back, with the discovery that still runs.
    let mut windows = setup.windows();
    windows.serve(4);
    open.nothing_more();
}

#[test]
fn a_last_answer_with_the_end() {
    let setup = Setup::new();
    let open = setup.open();
    let mut windows = setup.windows();
    setup.write(&RESET);
    windows.serve(1);
    drop(windows);
    open.data(&[0x40, 0, 1, 0]);
    open.data(&[0x60, 0, 5, 2, 1, 0x20, 0, 0]);
    open.nothing_more();
}

#[test]
fn only_one_windows_and_only_what_was_asked() {
    let setup = Setup::new();
    let open = setup.open();
    discover(&setup, &open);
    let mut windows = setup.windows();
    windows.serve(1);
    let mut second = setup.windows();
    assert_eq!(second.socket.read(&mut [0; 4]).unwrap(), 0, "closed");
    // The answer to the next replayed command is a refusal: the connection ends.
    windows.read();
    windows.socket.write_all(&[0x40, 1, 1, 1]).unwrap();
    let mut rest = Vec::new();
    let _ = windows.socket.read_to_end(&mut rest);
    open.nothing_more();
    setup.write(&[0x20, 3, 2, 1, 0]); // the local controller goes on
    open.data(&[0x40, 3, 6, 0, 1, 0, 2, 0xf4, 1]);
}

#[test]
fn a_stack_that_dies_or_opens_again() {
    let setup = Setup::new();
    let first = setup.open();
    let second = setup.open(); // without a close
    assert!(first.heard.recv_timeout(SOON).is_err());
    (first.died.recv_timeout(SOON).unwrap())(); // the one before: nothing happens
    second.nothing_more();
    setup.write(&RESET);
    second.data(&[0x40, 0, 1, 0]);
    second.data(&[0x60, 0, 5, 2, 1, 0x20, 0, 0]);

    (second.died.recv_timeout(SOON).unwrap())();
    assert_eq!(setup.nfc.write(&RESET), Err(Failed));
    assert!(second.heard.recv_timeout(SOON).is_err());

    // One that cannot be told is dead.
    let third = setup.open();
    drop(third.heard);
    setup.write(&RESET);
    let mut closed = false;
    for _ in 0..1000 {
        closed = setup.nfc.core_initialized().is_err();
        if closed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(closed);
    setup.open();
}

#[test]
fn a_full_queue_is_refused() {
    let (nfc, _worker) = Worker::new(Box::new(|| None), |l| l.accept().map(Some)).unwrap(); // not running
    let ((told, _heard), (died, _died)) = (channel(), channel());
    nfc.open(Box::new(Stack { told, died })).unwrap();
    for _ in 1..MAX_QUEUE {
        assert_eq!(nfc.write(&RESET), Ok(4));
    }
    assert_eq!(nfc.write(&RESET), Err(Failed));
    assert_eq!(nfc.close(), Err(Failed));
}
