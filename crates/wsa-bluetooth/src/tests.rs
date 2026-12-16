// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Whole sessions: Android's end of the HCI connection over TCP loopback, a fake Windows
//! ([`Fake`]) and TCP loopback in place of RFCOMM sockets. Nothing here touches the PC's
//! Bluetooth or a running WSA.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wsa_bridges::io::Duplex as _;
use wsa_bt_stack::classic::{PairingKind, RfcommService, WindowsAnswer};
use wsa_bt_stack::gatt::{CharacteristicInfo, HID_SERVICE, ServiceInfo, Uuid};
use wsa_bt_stack::h4::{self, H4Reader};
use wsa_bt_stack::hci::{self, PacketType};
use wsa_bt_stack::inquiry::DiscoveredDevice;
use wsa_bt_stack::l2cap::{AclReassembler, acl_packets};
use wsa_bt_stack::le_link::{Cccd, GattError, LeDevice, LinkAddresses};
use wsa_bt_stack::rfcomm::{self, DISC, SABM, UA, UIH, build_frame};
use wsa_bt_stack::scanner::Advertisement;
use wsa_bt_stack::sdp;
use wsa_hyperv::StopToken;

use crate::platform::{
    Callback, ClassicPeer, DlcSocket, LeConnection, LeEvents, PairingEvent, Platform, Question, Radio, RadioEvents,
};
use crate::session;

const ADAPTER: u64 = 0x0011_2233_4455;
const PEER: u64 = 0x24D3_3765_60A3;
const TIMEOUT: Duration = Duration::from_secs(20);

// --- Windows -------------------------------------------------------------------------------------

/// What the fake Windows was asked for, as text.
type Calls = Sender<String>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connecting {
    Works,
    Fails,
    /// Only a stop ends it.
    Hangs,
}

struct Fake {
    calls: Mutex<Calls>,
    radio: Arc<Mutex<Option<RadioEvents>>>,
    le: Arc<Mutex<Option<LeEvents>>>,
    pairing: Arc<Mutex<Option<Callback<PairingEvent>>>>,
    connecting: Connecting,
    /// Where RFCOMM sockets lead, and how long each write takes.
    rfcomm: Option<(SocketAddr, Duration)>,
    can_start_pairing: bool,
}

struct Traced(Calls);

impl Traced {
    fn call(&self, text: impl Into<String>) {
        let _ = self.0.send(text.into());
    }
}

impl Radio for Traced {
    fn start_scan(&mut self, active: bool) {
        self.call(format!("start scan {active}"));
    }
    fn stop_scan(&mut self) {
        self.call("stop scan");
    }
    fn start_inquiry(&mut self) {
        self.call("start inquiry");
    }
    fn stop_inquiry(&mut self) {
        self.call("stop inquiry");
    }
}

struct FakeLe(Traced);

impl LeDevice for FakeLe {
    fn read_value(&mut self, value_handle: u16) -> Result<Vec<u8>, GattError> {
        self.0.call(format!("read {value_handle}"));
        Ok(vec![85])
    }
    fn read_descriptor(&mut self, _: u16) -> Result<Vec<u8>, GattError> {
        Err(GattError::AccessDenied)
    }
    fn read_cccd(&mut self, _: u16) -> Result<u16, GattError> {
        Ok(0)
    }
    fn write_value(&mut self, _: u16, _: &[u8], _: bool) -> Result<(), GattError> {
        Ok(())
    }
    fn write_descriptor(&mut self, _: u16, _: &[u8]) -> Result<(), GattError> {
        Ok(())
    }
    fn write_cccd(&mut self, value_handle: u16, config: Cccd) -> Result<(), GattError> {
        self.0.call(format!("cccd {value_handle} {config:?}"));
        Ok(())
    }
    fn watch(&mut self, value_handle: u16, on: bool) {
        self.0.call(format!("watch {value_handle} {on}"));
    }
    fn pair_with_windows(&mut self) -> bool {
        true
    }
}

impl Drop for FakeLe {
    fn drop(&mut self) {
        self.0.call("LE released");
    }
}

struct FakePeer {
    calls: Traced,
    rfcomm: Option<(SocketAddr, Duration)>,
    events: Callback<PairingEvent>,
    can_start_pairing: bool,
}

impl ClassicPeer for FakePeer {
    fn services(&mut self) -> Vec<RfcommService> {
        vec![RfcommService {
            uuid: sdp::from_short(0x1101),
            attributes: None, // the record gets channel 30
        }]
    }
    fn socket(&mut self, index: usize) -> Arc<dyn DlcSocket> {
        assert_eq!(index, 0);
        let (target, delay) = self.rfcomm.expect("a target");
        Arc::new(FakeSocket {
            target,
            delay,
            stream: OnceLock::new(),
        })
    }
    fn paired(&mut self) -> bool {
        false
    }
    fn can_pair(&mut self) -> bool {
        true
    }
    fn start_pairing(&mut self) {
        self.calls.call("start pairing");
        if !self.can_start_pairing {
            (self.events)(PairingEvent::Done(false));
        }
    }
    fn end_pairing(&mut self, cancel: bool) {
        self.calls.call(format!("end pairing {cancel}"));
    }
}

impl Drop for FakePeer {
    fn drop(&mut self) {
        self.calls.call("classic released");
    }
}

struct FakeSocket {
    target: SocketAddr,
    delay: Duration,
    stream: OnceLock<TcpStream>,
}

impl DlcSocket for FakeSocket {
    fn connect(&self, _: &StopToken) -> Result<(), String> {
        let stream = TcpStream::connect(self.target).map_err(|e| e.to_string())?;
        self.stream.set(stream).map_err(|_| "connected twice".to_owned())
    }
    fn read(&self, stop: &StopToken) -> Result<Vec<u8>, String> {
        let mut stream = self.stream.get().ok_or("not connected")?;
        stream.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        let mut data = vec![0u8; 4096];
        while !stop.is_stopped() {
            match stream.read(&mut data) {
                Ok(count) => {
                    data.truncate(count);
                    return Ok(data);
                }
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("stopped".to_owned())
    }
    fn write(&self, data: &[u8], stop: &StopToken) -> Result<(), String> {
        if stop.wait_timeout(self.delay) {
            return Err("stopped".to_owned());
        }
        let mut stream = self.stream.get().ok_or("not connected")?;
        stream.write_all(data).map_err(|e| e.to_string())
    }
    fn close(&self) {
        if let Some(stream) = self.stream.get() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

struct FakeQuestion {
    calls: Traced,
    answered: bool,
}

impl Question for FakeQuestion {
    fn answer(mut self: Box<Self>, answer: WindowsAnswer) {
        self.answered = true;
        self.calls.call(format!("answer {answer:?}"));
    }
}

impl Drop for FakeQuestion {
    fn drop(&mut self) {
        if !self.answered {
            self.calls.call("question unanswered");
        }
    }
}

impl Fake {
    fn traced(&self) -> Traced {
        Traced(self.calls.lock().unwrap().clone())
    }

    fn connect(&self, stop: &StopToken, status: u8) -> Result<(), u8> {
        match self.connecting {
            Connecting::Works => Ok(()),
            Connecting::Fails => Err(status),
            Connecting::Hangs => {
                assert!(stop.wait_timeout(TIMEOUT), "nobody stopped the connection");
                Err(status)
            }
        }
    }
}

impl Platform for Fake {
    fn radio(&self, events: RadioEvents) -> Box<dyn Radio> {
        *self.radio.lock().unwrap() = Some(events);
        let radio = self.traced();
        radio.call("radio");
        Box::new(radio)
    }

    fn connect_le(&self, addresses: &LinkAddresses, events: LeEvents, stop: &StopToken) -> Result<LeConnection, u8> {
        let calls = self.traced();
        calls.call(format!("LE {:012X} {}", addresses.peer, addresses.peer_random));
        self.connect(stop, 0x3E)?;
        *self.le.lock().unwrap() = Some(events);
        let service = |handle, uuid, characteristics| ServiceInfo {
            handle,
            uuid,
            characteristics,
        };
        Ok(LeConnection {
            services: vec![
                service(0x20, HID_SERVICE, Vec::new()),
                service(
                    0x10,
                    Uuid::from16(0x180F),
                    vec![CharacteristicInfo {
                        handle: 0x11,
                        properties: 0x12, // read, notify
                        uuid: Uuid::from16(0x2A19),
                        descriptors: Vec::new(), // Windows hides the CCCD, 0x13
                    }],
                ),
            ],
            device: Box::new(FakeLe(calls)),
        })
    }

    fn connect_classic(
        &self,
        address: u64,
        pairing: Callback<PairingEvent>,
        stop: &StopToken,
    ) -> Result<Box<dyn ClassicPeer>, u8> {
        let calls = self.traced();
        calls.call(format!("classic {address:012X}"));
        self.connect(stop, 0x04)?;
        *self.pairing.lock().unwrap() = Some(Arc::clone(&pairing));
        Ok(Box::new(FakePeer {
            calls,
            rfcomm: self.rfcomm,
            events: pairing,
            can_start_pairing: self.can_start_pairing,
        }))
    }

    fn windows_name(&self, address: u64, _: &StopToken) -> String {
        if address == PEER {
            "Scale".to_owned()
        } else {
            String::new()
        }
    }
}

// --- Android -------------------------------------------------------------------------------------

struct Android {
    stream: TcpStream,
    reader: H4Reader,
    /// Received and not expected yet.
    packets: Vec<(PacketType, Vec<u8>)>,
    acl: AclReassembler,
    calls: Receiver<String>,
    radio: Arc<Mutex<Option<RadioEvents>>>,
    le: Arc<Mutex<Option<LeEvents>>>,
    pairing: Arc<Mutex<Option<Callback<PairingEvent>>>>,
    to_calls: Calls,
    session: Option<JoinHandle<()>>,
}

impl Android {
    fn start(change: impl FnOnce(&mut Fake)) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream.set_nodelay(true).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        theirs.set_nodelay(true).unwrap();
        let (to_calls, calls) = channel();
        let mut fake = Fake {
            calls: Mutex::new(to_calls.clone()),
            radio: Arc::default(),
            le: Arc::default(),
            pairing: Arc::default(),
            connecting: Connecting::Works,
            rfcomm: None,
            can_start_pairing: true,
        };
        change(&mut fake);
        let (radio, le, pairing) = (Arc::clone(&fake.radio), Arc::clone(&fake.le), Arc::clone(&fake.pairing));
        let session = std::thread::spawn(move || {
            let aborting = theirs.try_clone().unwrap();
            session::run(&theirs, Box::new(move || aborting.abort()), ADAPTER, Arc::new(fake));
        });
        let mut this = Self {
            stream,
            reader: H4Reader::new(),
            packets: Vec::new(),
            acl: AclReassembler::new(),
            calls,
            radio,
            le,
            pairing,
            to_calls,
            session: Some(session),
        };
        this.called("radio");
        this
    }

    /// The fake Windows is asked for this next.
    fn called(&mut self, expected: &str) {
        let call = self.calls.recv_timeout(TIMEOUT).expect(expected);
        assert_eq!(call, expected);
    }

    fn command(&mut self, opcode: u16, params: &[u8]) {
        let command = hci::Command::encode(opcode, params).unwrap();
        self.stream
            .write_all(&h4::frame(PacketType::Command, &command))
            .unwrap();
    }

    /// The first packet (not expected before) that `f` takes.
    fn expect<T>(&mut self, what: &str, mut f: impl FnMut(PacketType, &[u8]) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        let mut seen = 0;
        loop {
            while seen < self.packets.len() {
                let (kind, packet) = &self.packets[seen];
                if let Some(result) = f(*kind, packet) {
                    self.packets.remove(seen);
                    return result;
                }
                seen += 1;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no {what}; got {:02X?}", self.packets);
            self.stream.set_read_timeout(Some(left)).unwrap();
            let mut data = [0u8; 4096];
            let count = self.stream.read(&mut data).unwrap_or_else(|e| panic!("no {what}: {e}"));
            assert_ne!(count, 0, "the session ended before {what}");
            self.packets.extend(self.reader.feed_collect(&data[..count]).unwrap());
        }
    }

    fn event(&mut self, code: u8) -> Vec<u8> {
        self.expect(&format!("event 0x{code:02X}"), |kind, packet| {
            (kind == PacketType::Event && packet[0] == code).then(|| packet[2..].to_vec())
        })
    }

    /// Command Complete of `opcode`: its status.
    fn complete(&mut self, opcode: u16) -> u8 {
        let [lo, hi] = opcode.to_le_bytes();
        self.expect(&format!("answer to 0x{opcode:04X}"), |_, packet| {
            (packet[0] == hci::EVT_COMMAND_COMPLETE && packet[3..5] == [lo, hi]).then(|| packet[5])
        })
    }

    fn send(&mut self, handle: u16, cid: u16, payload: &[u8]) {
        for packet in acl_packets(handle, cid, payload, 1021) {
            self.stream.write_all(&h4::frame(PacketType::Acl, &packet)).unwrap();
        }
    }

    /// The next L2CAP frame.
    fn frame(&mut self) -> (u16, Vec<u8>) {
        loop {
            let acl = self.expect("ACL data", |kind, packet| {
                (kind == PacketType::Acl).then(|| packet.to_vec())
            });
            if let Some(frame) = self.acl.feed(&acl) {
                return (frame.cid, frame.payload);
            }
        }
    }

    fn create_le_connection(&mut self) {
        let mut params = vec![0x60, 0, 0x30, 0, 0, 1]; // no accept list, a random address
        params.extend(&PEER.to_le_bytes()[..6]);
        params.extend([0, 0x18, 0, 0x28, 0, 0, 0, 0xF4, 1, 0, 0, 0, 0]);
        self.command(0x200D, &params);
        self.called(&format!("LE {PEER:012X} true"));
    }

    /// LE Connection Complete: status and handle.
    fn le_connected(&mut self) -> (u8, u16) {
        let meta = self.event(hci::EVT_LE_META);
        assert_eq!(meta[0], hci::LE_CONNECTION_COMPLETE);
        (meta[1], u16::from_le_bytes([meta[2], meta[3]]))
    }

    fn classic_connection(&mut self) -> (u8, u16) {
        let mut params = PEER.to_le_bytes()[..6].to_vec();
        params.extend([0x18, 0xCC, 1, 0, 0, 0, 1]);
        self.command(0x0405, &params);
        self.called(&format!("classic {PEER:012X}"));
        let complete = self.event(hci::EVT_CONNECTION_COMPLETE);
        (complete[0], u16::from_le_bytes([complete[1], complete[2]]))
    }

    /// The session ends: Android closes, and no thread is left.
    fn end(mut self) -> Vec<String> {
        let _ = self.stream.shutdown(Shutdown::Both);
        self.session.take().unwrap().join().unwrap();
        self.calls.try_iter().collect()
    }
}

#[test]
fn scanning() {
    let mut android = Android::start(|_| {});
    let events = android.radio.lock().unwrap().clone().unwrap();
    (events.audio)(vec![PEER]);
    android.event(hci::EVT_VENDOR);
    android.command(0x0C03, &[]);
    assert_eq!(android.complete(0x0C03), 0);
    android.called("stop scan");
    // A reset tells Android again what Windows has connected.
    let presence = android.event(hci::EVT_VENDOR);
    assert_eq!(presence[..6], *b"WSAC\x01\x01");
    assert_eq!(presence[6..], PEER.to_le_bytes()[..6]);

    android.command(0x200B, &[1, 0x10, 0, 0x10, 0, 0, 0]);
    android.command(0x200C, &[1, 0]);
    assert_eq!(android.complete(0x200C), 0);
    android.called("start scan true");
    (events.advertisement)(Advertisement {
        address: PEER,
        random_address: true,
        event_type: hci::ADV_IND,
        rssi: -40,
        data: vec![2, 1, 6],
    });
    let report = android.event(hci::EVT_LE_META);
    assert_eq!(report[0], hci::LE_ADVERTISING_REPORT);
    assert_eq!(report[4..10], PEER.to_le_bytes()[..6]);
    android.command(0x200C, &[0, 0]);
    assert_eq!(android.complete(0x200C), 0);
    android.called("stop scan");

    // Windows' name for a device that never advertised one.
    let mut params = PEER.to_le_bytes()[..6].to_vec();
    params.extend([1, 0, 0, 0]);
    android.command(0x0419, &params);
    let name = android.event(hci::EVT_REMOTE_NAME_REQUEST_COMPLETE);
    assert_eq!((name[0], &name[7..13]), (0, b"Scale\0".as_slice()));
    assert_eq!(android.end(), Vec::<String>::new());
}

#[test]
fn an_inquiry_ends_by_itself() {
    let mut android = Android::start(|_| {});
    let events = android.radio.lock().unwrap().clone().unwrap();
    let started = Instant::now();
    android.command(0x0401, &[0x33, 0x8B, 0x9E, 1, 0]); // 1.28 s
    android.called("start inquiry");
    (events.device)(DiscoveredDevice {
        address: PEER,
        name: b"Phone".to_vec(),
        ..DiscoveredDevice::default()
    });
    let result = android.event(hci::EVT_INQUIRY_RESULT);
    assert_eq!(result[1..7], PEER.to_le_bytes()[..6]);
    assert_eq!(android.event(hci::EVT_INQUIRY_COMPLETE), [0]);
    assert!(started.elapsed() >= Duration::from_millis(1250));
    android.called("stop inquiry");
    android.end();
}

#[test]
fn an_le_link_reads_notifies_and_is_lost() {
    let mut android = Android::start(|_| {});
    android.create_le_connection();
    let (status, handle) = android.le_connected();
    assert_eq!(status, 0);
    // Battery level; then its CCCD, which only the snapshot knows.
    android.send(handle, 4, &[0x0A, 0x12, 0]);
    assert_eq!(android.frame(), (4, vec![0x0B, 85]));
    android.called("read 18");
    android.send(handle, 4, &[0x12, 0x13, 0, 1, 0]);
    assert_eq!(android.frame(), (4, vec![0x13]));
    android.called("watch 18 true"); // the handler first
    android.called("cccd 18 Notify");
    let events = android.le.lock().unwrap().clone().unwrap();
    for level in [84, 83] {
        (events.value)((0x12, vec![level]));
        assert_eq!(android.frame(), (4, vec![0x1B, 0x12, 0, level]));
    }
    // The device goes: Android hears of it once, and the device is released.
    (events.closed)(());
    (events.closed)(());
    let lost = android.event(hci::EVT_DISCONNECTION_COMPLETE);
    assert_eq!(lost, [0, handle as u8, (handle >> 8) as u8, 0x08]);
    android.called("watch 18 false");
    android.called("LE released");
    (events.value)((0x12, vec![82])); // too late for Android

    // The handle number may come again: a new link is a new link.
    android.create_le_connection();
    let (status, handle) = android.le_connected();
    assert_eq!(status, 0);
    android.command(0x0406, &[handle as u8, (handle >> 8) as u8, 0x13]);
    assert_eq!(android.event(hci::EVT_DISCONNECTION_COMPLETE)[3], 0x16);
    android.called("LE released");
    assert!(android.packets.iter().all(|(kind, _)| *kind != PacketType::Acl));
    assert_eq!(android.end(), Vec::<String>::new());
}

#[test]
fn failed_connections() {
    let mut android = Android::start(|fake| fake.connecting = Connecting::Fails);
    android.create_le_connection();
    assert_eq!(android.le_connected(), (0x3E, 0));
    android.create_le_connection(); // another attempt is allowed
    assert_eq!(android.le_connected(), (0x3E, 0));
    assert_eq!(android.classic_connection(), (0x04, 0));
    android.end();
}

#[test]
fn the_end_does_not_wait_for_windows() {
    let mut android = Android::start(|fake| fake.connecting = Connecting::Hangs);
    android.create_le_connection();
    let started = Instant::now();
    android.end();
    assert!(started.elapsed() < TIMEOUT / 2);
}

#[test]
fn a_link_is_released_with_the_session() {
    let mut android = Android::start(|_| {});
    android.create_le_connection();
    android.le_connected();
    assert_eq!(android.end(), ["LE released"]);
}

#[test]
fn broken_framing_ends_the_session() {
    let mut android = Android::start(|_| {});
    android.stream.write_all(&[0xFF, 1, 2, 3]).unwrap();
    android.session.take().unwrap().join().unwrap();
    let mut rest = Vec::new();
    let _ = android.stream.read_to_end(&mut rest); // closed
}

// --- RFCOMM --------------------------------------------------------------------------------------

const REMOTE: u16 = 0x0051;
/// DLCI of channel 30.
const DLCI: u8 = 60;

fn signal(code: u8, id: u8, values: &[u16]) -> Vec<u8> {
    let data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut pdu = vec![code, id];
    pdu.extend((data.len() as u16).to_le_bytes());
    pdu.extend(data);
    pdu
}

/// An open RFCOMM DLC of Android's: connection handle and our CID.
struct Serial {
    android: Android,
    handle: u16,
    local: u16,
}

impl Serial {
    fn open(rfcomm: (SocketAddr, Duration)) -> Self {
        let mut android = Android::start(|fake| fake.rfcomm = Some(rfcomm));
        let (status, handle) = android.classic_connection();
        assert_eq!(status, 0);
        android.send(handle, 1, &signal(0x02, 1, &[3, REMOTE]));
        let response = android.frame().1;
        let local = u16::from_le_bytes([response[4], response[5]]);
        assert_eq!(android.frame().1[0], 0x04); // our configuration
        android.send(handle, 1, &signal(0x05, 1, &[local, 0, 0]));
        android.send(handle, 1, &signal(0x04, 2, &[local, 0]));
        assert_eq!(android.frame().1[0], 0x05);
        let mut this = Self { android, handle, local };
        this.write(&build_frame(0, true, SABM, true, &[], None));
        assert_eq!(this.frame(), (0, UA, Vec::new()));
        // Parameter negotiation: credit flow, frames of 600 bytes, 2 initial credits.
        let pn = [(0x20 << 2) | 0x03, (8 << 1) | 1, DLCI, 0xF0, 7, 0, 0x58, 0x02, 0, 2];
        this.write(&build_frame(0, true, UIH, false, &pn, None));
        assert_eq!(this.frame().0, 0);
        this.write(&build_frame(DLCI, true, SABM, true, &[], None));
        this
    }

    fn write(&mut self, pdu: &[u8]) {
        self.android.send(self.handle, self.local, pdu);
    }

    /// The next RFCOMM frame: DLCI, type and information.
    fn frame(&mut self) -> (u8, u8, Vec<u8>) {
        let (cid, pdu) = self.android.frame();
        assert_eq!(cid, REMOTE);
        let frame = rfcomm::parse_frame(&pdu).unwrap();
        assert!(frame.fcs_ok);
        let skip = usize::from(frame.pf && frame.ty == UIH);
        (frame.dlci, frame.ty, frame.body[skip..].to_vec())
    }
}

fn far_end() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

#[test]
fn the_device_waits_for_androids_credits() {
    let (listener, address) = far_end();
    let mut serial = Serial::open((address, Duration::ZERO));
    let (mut device, _) = listener.accept().unwrap();
    assert_eq!(serial.frame(), (DLCI, UA, Vec::new()));
    let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let sending = {
        let sent = sent.clone();
        std::thread::spawn(move || {
            device.write_all(&sent).unwrap();
            device // closed at the end: Android gets all of it first
        })
    };
    let mut got = Vec::new();
    let mut frames = 0;
    loop {
        match serial.frame() {
            (0, UIH, _) => {} // modem status
            (DLCI, UIH, data) => {
                if data.is_empty() {
                    continue; // credits for Android
                }
                assert!(data.len() <= 600);
                got.extend(data);
                frames += 1;
                if frames % 2 == 0 {
                    serial.write(&build_frame(DLCI, true, UIH, false, &[], Some(2)));
                }
                if got.len() == sent.len() {
                    // The last bytes are there; the device closes.
                    drop(sending.join().unwrap());
                    break;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(got, sent);
    loop {
        match serial.frame() {
            (DLCI, DISC, _) => break,
            (_, UIH, _) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(serial.android.end(), ["end pairing true", "classic released"][1..]);
}

#[test]
fn what_android_wrote_before_closing_arrives() {
    let (listener, address) = far_end();
    let mut serial = Serial::open((address, Duration::from_millis(30)));
    let (mut device, _) = listener.accept().unwrap();
    assert_eq!(serial.frame(), (DLCI, UA, Vec::new()));
    for i in 0..5u8 {
        serial.write(&build_frame(DLCI, true, UIH, false, &[i; 100], None));
    }
    serial.write(&build_frame(DLCI, true, DISC, true, &[], None));
    let mut got = Vec::new();
    device.set_read_timeout(Some(TIMEOUT)).unwrap();
    device.read_to_end(&mut got).unwrap(); // the socket is closed afterwards
    let expected: Vec<u8> = (0..5u8).flat_map(|i| [i; 100]).collect();
    assert_eq!(got, expected);
    serial.android.end();
}

#[test]
fn a_refused_socket_refuses_the_dlc() {
    let (listener, address) = far_end();
    drop(listener);
    let mut serial = Serial::open((address, Duration::ZERO));
    assert_eq!(serial.frame(), (DLCI, rfcomm::DM, Vec::new()));
    serial.android.end();
}

// --- Pairing -------------------------------------------------------------------------------------

fn begin_pairing(android: &mut Android) -> u16 {
    let (status, handle) = android.classic_connection();
    assert_eq!(status, 0);
    android.command(0x0411, &handle.to_le_bytes());
    android.event(hci::EVT_LINK_KEY_REQUEST);
    android.command(0x040C, &PEER.to_le_bytes()[..6]);
    android.called("start pairing");
    handle
}

#[test]
fn windows_ceremony_is_mirrored() {
    let mut android = Android::start(|_| {});
    let handle = begin_pairing(&mut android);
    let events = android.pairing.lock().unwrap().clone().unwrap();
    let question = |calls: &Calls| {
        Box::new(FakeQuestion {
            calls: Traced(calls.clone()),
            answered: false,
        })
    };
    events(PairingEvent::Request {
        kind: PairingKind::ConfirmPinMatch,
        pin: "123456".to_owned(),
        question: question(&android.to_calls),
    });
    android.event(hci::EVT_IO_CAPABILITY_REQUEST);
    // A second question while the first is open is not for Android.
    events(PairingEvent::Request {
        kind: PairingKind::ConfirmOnly,
        pin: String::new(),
        question: question(&android.to_calls),
    });
    android.called("question unanswered");
    let mut reply = PEER.to_le_bytes()[..6].to_vec();
    reply.extend([1, 0, 3]);
    android.command(0x042B, &reply);
    let confirm = android.event(hci::EVT_USER_CONFIRMATION_REQUEST);
    assert_eq!(confirm[6..], 123_456u32.to_le_bytes());
    android.command(0x042C, &PEER.to_le_bytes()[..6]);
    android.called("answer Accept");
    events(PairingEvent::Done(true));
    assert_eq!(android.event(hci::EVT_SIMPLE_PAIRING_COMPLETE)[0], 0);
    android.event(hci::EVT_LINK_KEY_NOTIFICATION);
    let [lo, hi] = handle.to_le_bytes();
    assert_eq!(android.event(hci::EVT_AUTHENTICATION_COMPLETE), [0, lo, hi]);
    android.called("end pairing false");
    assert_eq!(android.end(), ["classic released"]);
}

#[test]
fn a_pairing_windows_cannot_start_fails_in_android() {
    let mut android = Android::start(|fake| fake.can_start_pairing = false);
    begin_pairing(&mut android);
    assert_eq!(android.event(hci::EVT_AUTHENTICATION_COMPLETE)[0], 0x05);
    android.end();
}

#[test]
fn an_open_question_is_declined_with_the_link() {
    let mut android = Android::start(|_| {});
    let handle = begin_pairing(&mut android);
    let events = android.pairing.lock().unwrap().clone().unwrap();
    events(PairingEvent::Request {
        kind: PairingKind::ProvidePin,
        pin: String::new(),
        question: Box::new(FakeQuestion {
            calls: Traced(android.to_calls.clone()),
            answered: false,
        }),
    });
    android.event(hci::EVT_PIN_CODE_REQUEST);
    android.command(0x0406, &[handle as u8, (handle >> 8) as u8, 0x13]);
    android.event(hci::EVT_DISCONNECTION_COMPLETE);
    android.called("answer Decline");
    android.called("end pairing true");
    android.called("classic released");
    // A question that comes now is dropped at once.
    events(PairingEvent::Request {
        kind: PairingKind::ConfirmOnly,
        pin: String::new(),
        question: Box::new(FakeQuestion {
            calls: Traced(android.to_calls.clone()),
            answered: false,
        }),
    });
    android.called("question unanswered");
    android.end();
}
