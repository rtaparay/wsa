// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The HAL between a stack and a bridge, over local sockets.

use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use super::*;

const SOON: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Told {
    Complete(Status),
    Packet(PacketType, Vec<u8>),
}

struct Stack {
    told: Sender<Told>,
    died: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    alive: bool,
}

impl Callbacks for Stack {
    fn watch(&self, died: Box<dyn Fn() + Send + Sync>) -> bool {
        *self.died.lock().unwrap() = Some(died);
        self.alive
    }
    fn initialization_complete(&self, status: Status) -> bool {
        self.told.send(Told::Complete(status)).is_ok()
    }
    fn received(&self, kind: PacketType, packet: &[u8]) {
        let _ = self.told.send(Told::Packet(kind, packet.to_vec()));
    }
}

fn stack(alive: bool) -> (Arc<Stack>, Receiver<Told>) {
    let (told, heard) = channel();
    let stack = Stack {
        told,
        died: Mutex::new(None),
        alive,
    };
    (Arc::new(stack), heard)
}

// The tests run one after the other: the properties are the process's.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
static PROPERTIES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn set(name: &str, value: &str) {
    let mut properties = PROPERTIES.lock().unwrap();
    properties
        .get_or_insert_with(HashMap::new)
        .insert(name.to_owned(), value.to_owned());
}

fn property(name: &str) -> String {
    let properties = PROPERTIES.lock().unwrap();
    properties
        .as_ref()
        .and_then(|p| p.get(name).cloned())
        .unwrap_or_default()
}

fn wait_for(what: &str, mut now: impl FnMut() -> bool) {
    let start = Instant::now();
    while !now() {
        assert!(start.elapsed() < SOON, "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

struct Setup {
    hal: Arc<Hal>,
    path: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Setup {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let hal = Hal::new(set).unwrap();
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wsa-bt-{}-{next}", std::process::id()));
        let listener = Socket::from(UnixListener::bind(&path).unwrap());
        let serving = hal.clone();
        thread::spawn(move || serving.serve(&listener, |l| l.accept().map(Some)));
        assert_eq!(property(BRIDGE_PROPERTY), "0");
        Self { hal, path, _turn: turn }
    }

    fn bridge(&self) -> UnixStream {
        let bridge = UnixStream::connect(&self.path).unwrap();
        bridge.set_read_timeout(Some(SOON)).unwrap();
        bridge
    }

    fn connected(&self) -> UnixStream {
        let bridge = self.bridge();
        wait_for("connected", || property(BRIDGE_PROPERTY) == "1");
        bridge
    }

    fn open(&self) -> (Arc<Stack>, Receiver<Told>) {
        let (stack, heard) = stack(true);
        self.hal.initialize(stack.clone()).unwrap();
        assert_eq!(heard.recv_timeout(SOON), Ok(Told::Complete(Status::Success)));
        (stack, heard)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn expect(bridge: &mut UnixStream, bytes: &[u8]) {
    let mut got = vec![0; bytes.len()];
    bridge.read_exact(&mut got).unwrap();
    assert_eq!(got, bytes);
}

const EVENT: [u8; 7] = [4, 0x0e, 4, 1, 3, 0x0c, 0];

fn the_event() -> Told {
    Told::Packet(PacketType::Event, EVENT[1..].to_vec())
}

#[test]
fn packets_both_ways_and_a_reset_at_the_end() {
    let setup = Setup::new();
    let mut bridge = setup.connected();
    let (_stack, heard) = setup.open();
    setup.hal.send(PacketType::Command, &[3, 0x0c, 0]).unwrap();
    setup.hal.send(PacketType::Acl, &[1, 0, 1, 0, 9]).unwrap();
    expect(&mut bridge, &[1, 3, 0x0c, 0, 2, 1, 0, 1, 0, 9]);
    assert_eq!(setup.hal.send(PacketType::Acl, &[]), Err(Refused::Empty));

    bridge.write_all(&[1, 3, 0x0c, 0]).unwrap(); // a command: dropped
    bridge.write_all(&EVENT).unwrap();
    assert_eq!(heard.recv_timeout(SOON), Ok(the_event()));
    bridge
        .write_all(b"\x04\xff\x0cWSAC\x01\x01\x06\x05\x04\x03\x02\x01")
        .unwrap();
    wait_for("the list", || property(CONNECTED_PROPERTY) == "01:02:03:04:05:06");

    setup.hal.close();
    expect(&mut bridge, &RESET);
    assert_eq!(property(CONNECTED_PROPERTY), "");
    assert_eq!(property(BRIDGE_PROPERTY), "1");
    assert_eq!(setup.hal.send(PacketType::Acl, &[1]), Err(Refused::NotOpen));
    setup.hal.close(); // twice

    // Idle, the answer to the reset is passed over, and the connection can be used again.
    bridge.write_all(&EVENT).unwrap();
    thread::sleep(Duration::from_millis(50));
    let (_stack, heard) = setup.open();
    assert!(heard.try_recv().is_err());
}

#[test]
fn no_bridge_and_a_second_client() {
    let setup = Setup::new();
    let (nobody, heard) = stack(true);
    setup.hal.initialize(nobody).unwrap();
    assert_eq!(
        heard.recv_timeout(SOON),
        Ok(Told::Complete(Status::UnableToOpenInterface))
    );

    let mut bridge = setup.connected();
    let _first = setup.open();
    let (second, heard) = stack(true);
    setup.hal.initialize(second.clone()).unwrap();
    assert_eq!(heard.recv_timeout(SOON), Ok(Told::Complete(Status::AlreadyInitialized)));
    expect(&mut bridge, &RESET); // the first one was closed
    setup.hal.initialize(second).unwrap();
    assert_eq!(heard.recv_timeout(SOON), Ok(Told::Complete(Status::Success)));
}

#[test]
fn a_lost_bridge() {
    let setup = Setup::new();
    let mut bridge = setup.connected();
    let (_stack, heard) = setup.open();
    bridge.write_all(&EVENT).unwrap();
    drop(bridge);
    assert_eq!(heard.recv_timeout(SOON), Ok(the_event())); // the last data comes before the end
    wait_for("lost", || property(BRIDGE_PROPERTY) == "0");
    assert_eq!(setup.hal.send(PacketType::Command, &[3, 0x0c, 0]), Ok(()), "no harm");
    // A new one waits until the stack lets go.
    let mut next = setup.bridge();
    thread::sleep(Duration::from_millis(50));
    assert_eq!(property(BRIDGE_PROPERTY), "0");
    setup.hal.close();
    assert_eq!(property(BRIDGE_PROPERTY), "1");
    let _stack = setup.open();
    setup.hal.send(PacketType::Command, &[3, 0x0c, 0]).unwrap();
    expect(&mut next, &[1, 3, 0x0c, 0]);
}

#[test]
fn a_bridge_that_is_out_of_step_is_lost() {
    let setup = Setup::new();
    let mut bridge = setup.connected();
    let _stack = setup.open();
    bridge.write_all(&[9]).unwrap();
    wait_for("lost", || property(BRIDGE_PROPERTY) == "0");
    setup.hal.close();
    assert_eq!(bridge.read(&mut [0; 8]).unwrap(), 0); // closed, without a reset
}

#[test]
fn idle_bridges_come_and_go() {
    let setup = Setup::new();
    let mut old = setup.connected();
    let new = setup.bridge();
    assert_eq!(old.read(&mut [0; 8]).unwrap(), 0); // replaced
    assert_eq!(property(BRIDGE_PROPERTY), "1");
    drop(new);
    wait_for("gone", || property(BRIDGE_PROPERTY) == "0");
}

#[test]
fn the_stack_dies() {
    let setup = Setup::new();
    let mut bridge = setup.connected();
    let (client, _heard) = setup.open();
    (client.died.lock().unwrap().as_ref().unwrap())();
    expect(&mut bridge, &RESET);

    // Dead before the HAL could watch it, or before it was told.
    let (dead, _heard) = stack(false);
    assert_eq!(setup.hal.initialize(dead), Err(Refused::ClientGone));
    let (deaf, heard) = stack(true);
    drop(heard);
    assert_eq!(setup.hal.initialize(deaf), Err(Refused::ClientGone));
    expect(&mut bridge, &RESET);
    let _stack = setup.open();
}
