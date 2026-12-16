// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The protocol logic of one classic (BR/EDR) link, ported from
//! `legacy/src/bluetooth/ClassicLink.{h,cpp}` (`ClassicLink::Impl`) without WinRT and threads.
//!
//! Android's stack sees an ACL link and talks L2CAP over it; [`ClassicLinkCore`] answers for the
//! device:
//!  - L2CAP signaling for the two channels it serves: SDP (PSM 1) and RFCOMM (PSM 3);
//!  - SDP from the device's own service records, read by Windows ([`ClassicDevice::rfcomm_services`]);
//!    audio and HID services stay with Windows and are not listed;
//!  - RFCOMM: each data link connection becomes a platform connection (a Windows RFCOMM socket)
//!    to the same service of the real device ([`rfcomm::Session`] keeps the multiplexer and the
//!    credits);
//!  - pairing: Windows pairs with the device for real; towards Android the link plays Secure
//!    Simple Pairing with the same ceremony - the number to compare, the PIN to type - so Android
//!    asks the user what Windows would, and the answer goes to Windows.
//!
//! The C++ ran everything of a link in order on its own thread, sockets on threads of their own;
//! here the platform calls the core in order (from such a worker) and reports socket and pairing
//! outcomes through the `on_*` methods. L2CAP frames and HCI events for the host are collected
//! with [`ClassicLinkCore::take_output`].

use std::collections::BTreeMap;

use crate::bytes::{Reader, Truncated, build};
use crate::crypto::{Rng, RngUnavailable};
use crate::hci;
use crate::l2cap::CID_SIGNALING;
use crate::rfcomm::{self, SessionEvent};
use crate::sdp::{self, Record, Uuid128};

pub const PSM_SDP: u16 = 0x0001;
pub const PSM_RFCOMM: u16 = 0x0003;

// L2CAP signaling commands (Core Vol 3 Part A 4).
pub const COMMAND_REJECT: u8 = 0x01;
pub const CONNECTION_REQUEST: u8 = 0x02;
pub const CONNECTION_RESPONSE: u8 = 0x03;
pub const CONFIGURE_REQUEST: u8 = 0x04;
pub const CONFIGURE_RESPONSE: u8 = 0x05;
pub const DISCONNECTION_REQUEST: u8 = 0x06;
pub const DISCONNECTION_RESPONSE: u8 = 0x07;
pub const ECHO_REQUEST: u8 = 0x08;
pub const ECHO_RESPONSE: u8 = 0x09;
pub const INFORMATION_REQUEST: u8 = 0x0A;
pub const INFORMATION_RESPONSE: u8 = 0x0B;

/// The largest SDU Android may send on a channel.
pub const LOCAL_MTU: u16 = 1017;
/// Android's, until its configuration says otherwise.
const DEFAULT_MTU: u16 = 672;
/// Address, control, two length bytes, credits, FCS.
const RFCOMM_OVERHEAD: usize = 6;
/// L2CAP channels of one link (SDP and RFCOMM need one each).
const MAX_CHANNELS: usize = 64;
/// What Android may have queued for a device. Its RFCOMM credits allow 32 frames of at most
/// LOCAL_MTU bytes, so only a host that ignores them reaches this.
pub const MAX_QUEUED: usize = 1 << 20;
/// Channels for records without a readable one are given from here downwards.
const SPARE_CHANNEL: u8 = 30;

// Security values.
const DISPLAY_YES_NO: u8 = 0x01;
const KEYBOARD_ONLY: u8 = 0x02;
const NO_INPUT_NO_OUTPUT: u8 = 0x03;
const MITM_BONDING: u8 = 0x03;
const NO_MITM_NO_BONDING: u8 = 0x00;
const COMBINATION_KEY: u8 = 0x00;
const UNAUTHENTICATED_P192: u8 = 0x04;
const AUTHENTICATED_P192: u8 = 0x05;

/// One RFCOMM service of the device as Windows reads it (`RfcommDeviceService`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfcommService {
    /// The service ID, most significant byte first.
    pub uuid: Uuid128,
    /// Its raw SDP attributes (ID, encoded value); `None` when Windows could not read them.
    pub attributes: Option<Vec<(u32, Vec<u8>)>>,
}

/// The ceremony Windows asks for (`DevicePairingKinds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingKind {
    ConfirmOnly,
    /// The user types Windows' number on the device.
    DisplayPin,
    /// A PIN (or the passkey the device shows) typed by the user.
    ProvidePin,
    /// Both sides show a number to compare.
    ConfirmPinMatch,
}

/// The answer to the pending Windows pairing request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsAnswer {
    Accept,
    AcceptWithPin(Vec<u8>),
    /// Completed without an answer: Windows ends its pairing.
    Decline,
}

/// The device of one classic link and its RFCOMM connections (WinRT `BluetoothDevice`,
/// `RfcommDeviceService`, `StreamSocket`, `DeviceInformationCustomPairing`). Calls may block.
pub trait ClassicDevice {
    /// The device's RFCOMM services (Windows' cache, else the device). Empty when Windows cannot
    /// read them. Called once per link; indices into this list name services later.
    fn rfcomm_services(&mut self) -> Vec<RfcommService>;
    /// Connects a socket to service `service` for the DLC; the outcome comes back through
    /// [`ClassicLinkCore::on_rfcomm_connected`], then data through `on_rfcomm_data`.
    fn open_rfcomm(&mut self, local_cid: u16, dlci: u8, service: usize);
    /// Data from Android for the device; report it written with `on_rfcomm_written`.
    fn write_rfcomm(&mut self, local_cid: u16, dlci: u8, data: Vec<u8>);
    /// Ends a DLC's socket; nothing more is reported for it.
    fn close_rfcomm(&mut self, local_cid: u16, dlci: u8);
    /// Whether Windows has paired the device.
    fn windows_paired(&mut self) -> bool;
    /// Whether Windows can pair it.
    fn windows_can_pair(&mut self) -> bool;
    /// Starts Windows' custom pairing (all four ceremonies); its request comes back through
    /// [`ClassicLinkCore::on_windows_request`], its end through `on_windows_done`.
    fn start_windows_pairing(&mut self);
    /// Answers the pending Windows pairing request (and completes its deferral).
    fn answer_windows_request(&mut self, answer: WindowsAnswer);
    /// The pairing is over: the request handler goes, and the operation is cancelled when
    /// `cancel` (Windows has not finished).
    fn end_windows_pairing(&mut self, cancel: bool);
    /// A log line of the link.
    fn log(&mut self, _line: &str) {}
}

/// What the core sends to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassicOutput {
    /// An L2CAP frame (to `Controller::send_l2cap` with `Transport::BrEdr`).
    L2cap { cid: u16, payload: Vec<u8> },
    /// An HCI event (to `Controller::send_event`).
    Event { code: u8, params: Vec<u8> },
}

#[derive(Debug)]
struct Channel {
    psm: u16,
    remote: u16,
    peer_mtu: u16,
    theirs_done: bool,
    ours_done: bool,
    plain_config: bool,
    rfcomm: Option<rfcomm::Session>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    LinkKey,
    Windows,
    IoCapability,
    Confirm,
    Pin,
}

/// Services Windows keeps for itself (headsets, hands-free, audio, remote control, HID, device
/// ID): Android is not offered them, so it does not try to take the device's audio.
#[must_use]
pub fn kept_by_windows(id: &Uuid128) -> bool {
    const BASE_TAIL: [u8; 8] = [0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB];
    if id[..2] != [0, 0] || id[4..6] != [0, 0] || id[6..8] != [0x10, 0x00] || id[8..] != BASE_TAIL {
        return false;
    }
    matches!(
        u16::from_be_bytes([id[2], id[3]]),
        0x1108 | 0x1112 | 0x1131 // headset
            | 0x111E | 0x111F // hands-free
            | 0x110A
            ..=0x110F // A2DP, AVRCP
            | 0x1124 | 0x1200 // HID, device ID
    )
}

/// "4c0a0000-..." text of a UUID for the log.
fn uuid_text(u: &Uuid128) -> String {
    let hex: String = u.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The SDP records Android is offered and the service of each RFCOMM channel (index into
/// `services`), as `ReadServices` built them.
#[must_use]
pub fn build_records(services: &[RfcommService], mut log: impl FnMut(&str)) -> (Vec<Record>, BTreeMap<u8, usize>) {
    let mut records = Vec::new();
    let mut by_channel = BTreeMap::new();
    let mut spare = SPARE_CHANNEL;
    for (index, service) in services.iter().enumerate() {
        if kept_by_windows(&service.uuid) {
            log(&format!("service {} stays with Windows", uuid_text(&service.uuid)));
            continue;
        }
        let mut record = Record::default();
        for (key, value) in service.attributes.iter().flatten() {
            let Ok(id) = u16::try_from(*key) else { continue };
            if sdp::parse(value).is_some_and(|e| e.size == value.len()) {
                record.attributes.insert(id, value.clone());
            }
        }
        // Without readable attributes the record is rebuilt from the service's ID.
        record.attributes.remove(&sdp::RECORD_HANDLE);
        record
            .attributes
            .entry(sdp::SERVICE_CLASS_ID_LIST)
            .or_insert_with(|| sdp::sequence(&[sdp::uuid(&service.uuid)]));
        let mut channel = record.rfcomm_channel();
        if channel == 0 || by_channel.contains_key(&channel) {
            while spare > 0 && by_channel.contains_key(&spare) {
                spare -= 1;
            }
            if spare == 0 {
                continue;
            }
            channel = spare;
            record.attributes.insert(
                sdp::PROTOCOL_DESCRIPTOR_LIST,
                sdp::sequence(&[
                    sdp::sequence(&[sdp::uuid_short(sdp::UUID_L2CAP)]),
                    sdp::sequence(&[sdp::uuid_short(sdp::UUID_RFCOMM), sdp::uint8(channel)]),
                ]),
            );
        }
        record
            .attributes
            .entry(sdp::BROWSE_GROUP_LIST)
            .or_insert_with(|| sdp::sequence(&[sdp::uuid_short(sdp::UUID_PUBLIC_BROWSE_ROOT)]));
        by_channel.insert(channel, index);
        log(&format!(
            "service {} on channel {channel} ({} attributes)",
            uuid_text(&service.uuid),
            record.attributes.len()
        ));
        records.push(record);
    }
    (records, by_channel)
}

/// The leading decimal digits of Windows' PIN text (`wcstoul`).
fn number(digits: &str) -> u32 {
    digits
        .trim_start()
        .chars()
        .map_while(|c| c.to_digit(10))
        .fold(0u32, |n, d| n.saturating_mul(10).saturating_add(d))
}

/// L2CAP signaling, SDP, RFCOMM routing and pairing of one classic link. See the module
/// documentation.
#[derive(Debug)]
pub struct ClassicLinkCore {
    address: u64,
    handle: u16,
    channels: BTreeMap<u16, Channel>,
    next_cid: u16,
    next_id: u8,
    sdp: Option<sdp::Server>,
    by_channel: BTreeMap<u8, usize>,
    /// RFCOMM connections by L2CAP CID and DLCI: bytes handed to the device not written yet.
    connections: BTreeMap<(u16, u8), usize>,
    output: Vec<ClassicOutput>,

    // Pairing: Windows' ceremony mirrored towards Android.
    step: Step,
    kind: Option<PairingKind>,
    windows_pin: String,
    windows_started: bool,
    request: bool,
    windows_done: bool,
    windows_paired: bool,
    android_agreed: bool,
    legacy: bool,
    rejected: bool,
    key_type: u8,
}

impl ClassicLinkCore {
    /// The core of the link to `address` with connection `handle`.
    #[must_use]
    pub fn new(address: u64, handle: u16) -> Self {
        Self {
            address,
            handle,
            channels: BTreeMap::new(),
            next_cid: 0x0040,
            next_id: 1,
            sdp: None,
            by_channel: BTreeMap::new(),
            connections: BTreeMap::new(),
            output: Vec::new(),
            step: Step::Idle,
            kind: None,
            windows_pin: String::new(),
            windows_started: false,
            request: false,
            windows_done: false,
            windows_paired: false,
            android_agreed: false,
            legacy: false,
            rejected: false,
            key_type: UNAUTHENTICATED_P192,
        }
    }

    /// What the core has for the host so far, oldest first.
    pub fn take_output(&mut self) -> Vec<ClassicOutput> {
        core::mem::take(&mut self.output)
    }

    /// The local CIDs of the open L2CAP channels.
    #[must_use]
    pub fn channels(&self) -> Vec<u16> {
        self.channels.keys().copied().collect()
    }

    fn send(&mut self, cid: u16, payload: Vec<u8>) {
        self.output.push(ClassicOutput::L2cap { cid, payload });
    }

    fn event(&mut self, code: u8, params: Vec<u8>) {
        self.output.push(ClassicOutput::Event { code, params });
    }

    fn signal(&mut self, code: u8, id: u8, data: &[u8]) {
        let pdu = build(|w| {
            w.u8(code).u8(id).u16(data.len() as u16).raw(data);
        });
        self.send(CID_SIGNALING, pdu);
    }

    fn next_signal_id(&mut self) -> u8 {
        let id = self.next_id;
        self.next_id = if self.next_id == 0xFF { 1 } else { self.next_id + 1 };
        id
    }

    // --- L2CAP -------------------------------------------------------------------------------

    /// An L2CAP frame from the host on this link.
    pub fn on_frame(&mut self, cid: u16, payload: &[u8], device: &mut dyn ClassicDevice) {
        if cid == CID_SIGNALING {
            return self.signaling(payload, device);
        }
        let Some(channel) = self.channels.get(&cid) else { return };
        if channel.psm == PSM_SDP {
            let (remote, mtu) = (channel.remote, channel.peer_mtu);
            self.read_services(device);
            let answer = self
                .sdp
                .as_ref()
                .map(|s| s.handle(payload, usize::from(mtu)))
                .unwrap_or_default();
            self.send(remote, answer);
        } else if let Some(session) = self.channels.get_mut(&cid).and_then(|c| c.rfcomm.as_mut()) {
            session.on_pdu(payload);
            self.pump(cid, device);
        }
    }

    fn signaling(&mut self, frame: &[u8], device: &mut dyn ClassicDevice) {
        let mut rest = frame;
        while rest.len() >= 4 {
            let (code, id) = (rest[0], rest[1]);
            let length = usize::from(u16::from_le_bytes([rest[2], rest[3]]));
            if rest.len() < 4 + length {
                break;
            }
            let data = &rest[4..4 + length];
            rest = &rest[4 + length..];
            if self.command(code, id, data, device).is_err() {
                self.signal(COMMAND_REJECT, id, &[0, 0]); // not understood
            }
        }
    }

    fn command(&mut self, code: u8, id: u8, data: &[u8], device: &mut dyn ClassicDevice) -> Result<(), Truncated> {
        let mut r = Reader::new(data);
        match code {
            CONNECTION_REQUEST => {
                let psm = r.u16()?;
                let source = r.u16()?;
                let refuse = |result: u16| {
                    build(|w| {
                        w.u16(0).u16(source).u16(result).u16(0);
                    })
                };
                if psm != PSM_SDP && psm != PSM_RFCOMM {
                    device.log(&format!("l2cap {:012X}: PSM 0x{psm:04X} is not bridged", self.address));
                    self.signal(CONNECTION_RESPONSE, id, &refuse(0x0002)); // PSM not supported
                    return Ok(());
                }
                if self.channels.len() >= MAX_CHANNELS {
                    self.signal(CONNECTION_RESPONSE, id, &refuse(0x0004)); // no resources
                    return Ok(());
                }
                let next = |cid: u16| if cid >= 0xFFFE { 0x0040 } else { cid + 1 };
                let mut local = self.next_cid;
                while self.channels.contains_key(&local) {
                    local = next(local);
                }
                self.next_cid = next(local);
                self.channels.insert(
                    local,
                    Channel {
                        psm,
                        remote: source,
                        peer_mtu: DEFAULT_MTU,
                        theirs_done: false,
                        ours_done: false,
                        plain_config: false,
                        rfcomm: None,
                    },
                );
                self.signal(
                    CONNECTION_RESPONSE,
                    id,
                    &build(|w| {
                        w.u16(local).u16(source).u16(0).u16(0);
                    }),
                );
                let config_id = self.next_signal_id();
                self.signal(
                    CONFIGURE_REQUEST,
                    config_id,
                    &build(|w| {
                        w.u16(source).u16(0).u8(0x01).u8(2).u16(LOCAL_MTU);
                    }),
                );
            }
            CONFIGURE_REQUEST => {
                let local = r.u16()?;
                let flags = r.u16()?;
                let Some(channel) = self.channels.get_mut(&local) else {
                    self.signal(
                        COMMAND_REJECT,
                        id,
                        &build(|w| {
                            w.u16(0x0002).u16(local).u16(0); // invalid CID
                        }),
                    );
                    return Ok(());
                };
                while r.left() >= 2 {
                    let kind = r.u8()?;
                    let size = r.u8()?;
                    let value = r.bytes(usize::from(size))?;
                    if kind & 0x7F == 0x01 && size == 2 {
                        channel.peer_mtu = u16::from_le_bytes([value[0], value[1]]).max(48);
                    }
                }
                let remote = channel.remote;
                if flags & 0x0001 == 0 {
                    channel.theirs_done = true;
                }
                self.signal(
                    CONFIGURE_RESPONSE,
                    id,
                    &build(|w| {
                        w.u16(remote).u16(flags & 0x0001).u16(0);
                    }),
                );
                if flags & 0x0001 == 0 {
                    self.ready(local, device);
                }
            }
            CONFIGURE_RESPONSE => {
                let local = r.u16()?;
                let _flags = r.u16()?;
                let result = r.u16()?;
                let Some(channel) = self.channels.get_mut(&local) else {
                    return Ok(());
                };
                if result == 0 || channel.plain_config {
                    channel.ours_done = true;
                    self.ready(local, device);
                } else {
                    // Our MTU was not accepted: Android's default it is.
                    channel.plain_config = true;
                    let remote = channel.remote;
                    let config_id = self.next_signal_id();
                    self.signal(
                        CONFIGURE_REQUEST,
                        config_id,
                        &build(|w| {
                            w.u16(remote).u16(0);
                        }),
                    );
                }
            }
            DISCONNECTION_REQUEST => {
                let local = r.u16()?;
                let remote = r.u16()?;
                self.signal(
                    DISCONNECTION_RESPONSE,
                    id,
                    &build(|w| {
                        w.u16(local).u16(remote);
                    }),
                );
                self.close_channel(local, device);
            }
            ECHO_REQUEST => self.signal(ECHO_RESPONSE, id, data),
            INFORMATION_REQUEST => {
                let kind = r.u16()?;
                let answer = match kind {
                    // No extended features: basic mode.
                    0x0002 => build(|w| {
                        w.u16(kind).u16(0).le(0, 4);
                    }),
                    // The signaling channel.
                    0x0003 => build(|w| {
                        w.u16(kind).u16(0).le(0x02, 8);
                    }),
                    // Not supported.
                    _ => build(|w| {
                        w.u16(kind).u16(0x0001);
                    }),
                };
                self.signal(INFORMATION_RESPONSE, id, &answer);
            }
            COMMAND_REJECT | CONNECTION_RESPONSE | DISCONNECTION_RESPONSE | ECHO_RESPONSE | INFORMATION_RESPONSE => {}
            _ => self.signal(COMMAND_REJECT, id, &[0, 0]),
        }
        Ok(())
    }

    /// Both configurations are done: an RFCOMM channel gets its multiplexer.
    fn ready(&mut self, local: u16, device: &mut dyn ClassicDevice) {
        let Some(channel) = self.channels.get_mut(&local) else {
            return;
        };
        if !channel.theirs_done || !channel.ours_done || channel.psm != PSM_RFCOMM || channel.rfcomm.is_some() {
            return;
        }
        channel.rfcomm = Some(rfcomm::Session::new(usize::from(channel.peer_mtu) - RFCOMM_OVERHEAD));
        self.pump(local, device);
    }

    fn close_channel(&mut self, local: u16, device: &mut dyn ClassicDevice) {
        let Some(mut channel) = self.channels.remove(&local) else {
            return;
        };
        if let Some(session) = channel.rfcomm.as_mut() {
            session.shutdown();
        }
        let ending: Vec<(u16, u8)> = self.connections.keys().filter(|k| k.0 == local).copied().collect();
        for key in ending {
            self.connections.remove(&key);
            device.close_rfcomm(key.0, key.1);
        }
    }

    /// Sends what the channel's multiplexer has for Android and does what it asks.
    fn pump(&mut self, local: u16, device: &mut dyn ClassicDevice) {
        loop {
            let Some(channel) = self.channels.get_mut(&local) else {
                return;
            };
            let remote = channel.remote;
            let Some(session) = channel.rfcomm.as_mut() else { return };
            let frames = session.take_output();
            let events = session.take_events();
            if frames.is_empty() && events.is_empty() {
                return;
            }
            for frame in frames {
                self.send(remote, frame);
            }
            for event in events {
                match event {
                    SessionEvent::Open { channel, dlci } => self.open_dlc(local, channel, dlci, device),
                    SessionEvent::Data { dlci, data } => self.forward_to_device(local, dlci, data, device),
                    SessionEvent::Closed { dlci } => self.remove_connection(local, dlci, device),
                }
            }
        }
    }

    fn session(&mut self, local: u16) -> Option<&mut rfcomm::Session> {
        self.channels.get_mut(&local).and_then(|c| c.rfcomm.as_mut())
    }

    // --- SDP: the device's RFCOMM services as Windows knows them ---------------------------

    fn read_services(&mut self, device: &mut dyn ClassicDevice) {
        if self.sdp.is_some() {
            return;
        }
        let services = device.rfcomm_services();
        let address = self.address;
        let (records, by_channel) = build_records(&services, |line| device.log(&format!("sdp {address:012X}: {line}")));
        self.by_channel = by_channel;
        self.sdp = Some(sdp::Server::new(records));
    }

    /// The SDP server, once the services were read.
    #[must_use]
    pub fn sdp(&self) -> Option<&sdp::Server> {
        self.sdp.as_ref()
    }

    // --- RFCOMM data link connections through the platform ---------------------------------

    fn open_dlc(&mut self, local: u16, server_channel: u8, dlci: u8, device: &mut dyn ClassicDevice) {
        self.read_services(device);
        let Some(&service) = self.by_channel.get(&server_channel) else {
            device.log(&format!(
                "rfcomm {:012X}: no service on channel {server_channel}",
                self.address
            ));
            if let Some(session) = self.session(local) {
                session.opened(dlci, false);
            }
            return;
        };
        self.remove_connection(local, dlci, device);
        self.connections.insert((local, dlci), 0);
        device.open_rfcomm(local, dlci, service);
    }

    fn remove_connection(&mut self, local: u16, dlci: u8, device: &mut dyn ClassicDevice) {
        if self.connections.remove(&(local, dlci)).is_some() {
            device.close_rfcomm(local, dlci);
        }
    }

    fn forward_to_device(&mut self, local: u16, dlci: u8, data: Vec<u8>, device: &mut dyn ClassicDevice) {
        let Some(queued) = self.connections.get_mut(&(local, dlci)) else {
            return;
        };
        if *queued + data.len() > MAX_QUEUED {
            // Android ignores the credits it was given: the DLC goes.
            device.log(&format!(
                "rfcomm {:012X}: channel {}: Android sends far more than the device takes, closing it",
                self.address,
                dlci >> 1
            ));
            if let Some(session) = self.session(local) {
                session.close(dlci);
            }
            self.remove_connection(local, dlci, device);
            return;
        }
        *queued += data.len();
        device.write_rfcomm(local, dlci, data);
    }

    /// The socket of a DLC connected (or failed to).
    pub fn on_rfcomm_connected(&mut self, local: u16, dlci: u8, connected: bool, device: &mut dyn ClassicDevice) {
        if !self.connections.contains_key(&(local, dlci)) {
            return;
        }
        let waited = self.session(local).is_some_and(|s| s.opened(dlci, connected));
        if !waited || !connected {
            self.remove_connection(local, dlci, device);
        } else {
            device.log(&format!(
                "rfcomm {:012X}: channel {} connected",
                self.address,
                dlci >> 1
            ));
        }
        self.pump(local, device);
    }

    /// Data the device sent on a DLC's socket, for Android.
    pub fn on_rfcomm_data(&mut self, local: u16, dlci: u8, data: &[u8], device: &mut dyn ClassicDevice) {
        if !self.connections.contains_key(&(local, dlci)) {
            return;
        }
        if !self.session(local).is_some_and(|s| s.write(dlci, data)) {
            self.on_rfcomm_closed(local, dlci, device);
            return;
        }
        self.pump(local, device);
    }

    /// Bytes the device has not been sent to Android yet on a DLC (waiting for credits): the
    /// platform reads more from the socket once this is low.
    #[must_use]
    pub fn rfcomm_pending(&self, local: u16, dlci: u8) -> usize {
        self.channels
            .get(&local)
            .and_then(|c| c.rfcomm.as_ref())
            .map_or(0, |s| s.pending(dlci))
    }

    /// `length` bytes of a DLC's data went to the device: their credit can go back.
    pub fn on_rfcomm_written(&mut self, local: u16, dlci: u8, length: usize, device: &mut dyn ClassicDevice) {
        let Some(queued) = self.connections.get_mut(&(local, dlci)) else {
            return;
        };
        *queued = queued.saturating_sub(length);
        if let Some(session) = self.session(local) {
            session.delivered(dlci);
        }
        self.pump(local, device);
    }

    /// The device closed a DLC's socket (or it failed): Android is told.
    pub fn on_rfcomm_closed(&mut self, local: u16, dlci: u8, device: &mut dyn ClassicDevice) {
        if !self.connections.contains_key(&(local, dlci)) {
            return;
        }
        device.log(&format!("rfcomm {:012X}: channel {} closed", self.address, dlci >> 1));
        if let Some(session) = self.session(local) {
            session.close(dlci);
        }
        self.remove_connection(local, dlci, device);
        self.pump(local, device);
    }

    // --- Pairing ---------------------------------------------------------------------------

    /// Authentication Requested.
    pub fn on_authenticate(&mut self) {
        if self.step != Step::Idle {
            return;
        }
        self.step = Step::LinkKey;
        self.event(
            hci::EVT_LINK_KEY_REQUEST,
            build(|w| {
                w.le(self.address, 6);
            }),
        );
    }

    /// Link Key Request (Negative) Reply.
    pub fn on_link_key(&mut self, known: bool, device: &mut dyn ClassicDevice) {
        if self.step != Step::LinkKey {
            return;
        }
        if known {
            // Android's bond stands while Windows' does.
            self.step = Step::Idle;
            let paired = device.windows_paired();
            if !paired {
                device.log(&format!(
                    "pairing {:012X}: Android's key is no longer backed by a Windows pairing",
                    self.address
                ));
            }
            let status = if paired { hci::SUCCESS } else { hci::PIN_OR_KEY_MISSING };
            self.event(
                hci::EVT_AUTHENTICATION_COMPLETE,
                build(|w| {
                    w.u8(status).u16(self.handle);
                }),
            );
            return;
        }
        self.kind = None;
        self.windows_pin.clear();
        self.windows_done = false;
        self.windows_paired = false;
        self.android_agreed = false;
        self.legacy = false;
        self.rejected = false;
        self.key_type = UNAUTHENTICATED_P192;
        self.step = Step::Windows;
        if device.windows_paired() || !device.windows_can_pair() {
            self.windows_done = true;
            self.windows_paired = true;
            self.kind = Some(PairingKind::ConfirmOnly);
            self.ask_android();
            return;
        }
        device.log(&format!("pairing {:012X}: pairing in Windows", self.address));
        self.windows_started = true;
        device.start_windows_pairing();
    }

    /// Windows asks for its ceremony. False when the pairing is over: the platform completes the
    /// request unanswered.
    pub fn on_windows_request(&mut self, kind: PairingKind, pin: &str, device: &mut dyn ClassicDevice) -> bool {
        if self.step != Step::Windows || self.request {
            return false;
        }
        self.request = true;
        self.kind = Some(kind);
        self.windows_pin = pin.to_owned();
        device.log(&format!(
            "pairing {:012X}: Windows asks for ceremony {kind:?}",
            self.address
        ));
        self.ask_android();
        true
    }

    fn ask_android(&mut self) {
        let address = build(|w| {
            w.le(self.address, 6);
        });
        if self.kind == Some(PairingKind::ProvidePin) {
            // A PIN (or the passkey the device shows) typed in Android.
            self.legacy = true;
            self.step = Step::Pin;
            self.event(hci::EVT_PIN_CODE_REQUEST, address);
        } else {
            self.step = Step::IoCapability;
            self.event(hci::EVT_IO_CAPABILITY_REQUEST, address);
        }
    }

    /// IO Capability Request (Negative) Reply.
    pub fn on_io_capability(&mut self, accepted: bool, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        if self.step != Step::IoCapability {
            return;
        }
        if !accepted {
            return self.reject(device, rng);
        }
        let compare = self.kind == Some(PairingKind::ConfirmPinMatch);
        let display = self.kind == Some(PairingKind::DisplayPin);
        let capability = if compare {
            DISPLAY_YES_NO
        } else if display {
            KEYBOARD_ONLY
        } else {
            NO_INPUT_NO_OUTPUT
        };
        let auth = if compare || display {
            MITM_BONDING
        } else {
            NO_MITM_NO_BONDING
        };
        self.event(
            hci::EVT_IO_CAPABILITY_RESPONSE,
            build(|w| {
                w.le(self.address, 6).u8(capability).u8(0x00).u8(auth);
            }),
        );
        let pin = u64::from(number(&self.windows_pin));
        if display {
            // The user types Windows' number on the device; Android only shows it.
            self.key_type = AUTHENTICATED_P192;
            self.event(
                hci::EVT_USER_PASSKEY_NOTIFICATION,
                build(|w| {
                    w.le(self.address, 6).le(pin, 4);
                }),
            );
            return self.agreed(None, device, rng);
        }
        self.key_type = if compare {
            AUTHENTICATED_P192
        } else {
            UNAUTHENTICATED_P192
        };
        self.step = Step::Confirm;
        self.event(
            hci::EVT_USER_CONFIRMATION_REQUEST,
            build(|w| {
                w.le(self.address, 6).le(if compare { pin } else { 0 }, 4);
            }),
        );
    }

    /// User Confirmation Request (Negative) Reply.
    pub fn on_user_confirmation(&mut self, accepted: bool, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        if self.step != Step::Confirm {
            return;
        }
        if !accepted {
            return self.reject(device, rng);
        }
        self.agreed(None, device, rng);
    }

    /// PIN Code Request Reply (`Some`) or Negative Reply (`None`).
    pub fn on_pin_code(&mut self, pin: Option<&[u8]>, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        if self.step != Step::Pin {
            return;
        }
        match pin {
            Some(pin) if !pin.is_empty() => {
                self.key_type = COMBINATION_KEY;
                self.agreed(Some(pin.to_vec()), device, rng);
            }
            _ => self.reject(device, rng),
        }
    }

    /// Android's user agreed: Windows gets the answer; the pairing ends when Windows has paired.
    fn agreed(&mut self, pin: Option<Vec<u8>>, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        self.android_agreed = true;
        self.step = Step::Windows;
        if self.request {
            self.request = false;
            device.answer_windows_request(match pin {
                Some(pin) => WindowsAnswer::AcceptWithPin(pin),
                None => WindowsAnswer::Accept,
            });
        }
        if self.windows_done {
            let status = if self.windows_paired {
                hci::SUCCESS
            } else {
                hci::AUTHENTICATION_FAILURE
            };
            self.finish(status, device, rng);
        }
    }

    fn reject(&mut self, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        self.rejected = true;
        self.step = Step::Windows;
        if self.request {
            // Completed without an answer: Windows ends its pairing.
            self.request = false;
            device.answer_windows_request(WindowsAnswer::Decline);
        }
        if !self.windows_started || self.windows_done {
            self.finish(hci::AUTHENTICATION_FAILURE, device, rng);
        }
    }

    /// Windows' pairing ended (`paired`: Paired or AlreadyPaired).
    pub fn on_windows_done(&mut self, paired: bool, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        if self.step == Step::Idle || self.windows_done {
            return;
        }
        self.windows_done = true;
        self.windows_paired = paired;
        device.log(&format!(
            "pairing {:012X}: Windows pairing {}",
            self.address,
            if paired { "done" } else { "failed" }
        ));
        if !paired || self.rejected {
            return self.finish(hci::AUTHENTICATION_FAILURE, device, rng);
        }
        if self.android_agreed {
            return self.finish(hci::SUCCESS, device, rng);
        }
        if self.step == Step::Windows && !self.request {
            // Windows paired without a question: "Just Works" towards Android.
            self.kind = Some(PairingKind::ConfirmOnly);
            self.ask_android();
        }
    }

    fn finish(&mut self, status: u8, device: &mut dyn ClassicDevice, rng: &mut dyn Rng) {
        if self.step == Step::Idle {
            return;
        }
        if !self.legacy {
            self.event(
                hci::EVT_SIMPLE_PAIRING_COMPLETE,
                build(|w| {
                    w.u8(status).le(self.address, 6);
                }),
            );
        }
        if status == hci::SUCCESS {
            // Android's half of the bond; the real key is Windows'.
            let mut key = [0u8; 16];
            if let Err(RngUnavailable) = rng.fill(&mut key) {
                device.log(&format!(
                    "classic {:012X}: random number generator unavailable",
                    self.address
                ));
                return;
            }
            let key_type = self.key_type;
            self.event(
                hci::EVT_LINK_KEY_NOTIFICATION,
                build(|w| {
                    w.le(self.address, 6).raw(&key).u8(key_type);
                }),
            );
        }
        self.event(
            hci::EVT_AUTHENTICATION_COMPLETE,
            build(|w| {
                w.u8(status).u16(self.handle);
            }),
        );
        let result = if status == hci::SUCCESS {
            "bonded with Android"
        } else {
            "failed"
        };
        device.log(&format!("pairing {:012X}: {result}", self.address));
        self.end_pairing(device);
    }

    fn end_pairing(&mut self, device: &mut dyn ClassicDevice) {
        self.step = Step::Idle;
        if self.request {
            self.request = false;
            device.answer_windows_request(WindowsAnswer::Decline);
        }
        if self.windows_started {
            self.windows_started = false;
            device.end_windows_pairing(!self.windows_done);
        }
    }

    // --- Lifetime --------------------------------------------------------------------------

    /// The host disconnects: the pairing ends, every DLC's socket goes.
    pub fn close(&mut self, device: &mut dyn ClassicDevice) {
        self.end_pairing(device);
        for channel in self.channels.values_mut() {
            if let Some(session) = channel.rfcomm.as_mut() {
                session.shutdown();
            }
        }
        for (local, dlci) in core::mem::take(&mut self.connections).into_keys() {
            device.close_rfcomm(local, dlci);
        }
        self.channels.clear();
        self.by_channel.clear();
        self.sdp = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keeps_audio_and_hid() {
        assert!(kept_by_windows(&sdp::from_short(0x111E)));
        assert!(kept_by_windows(&sdp::from_short(0x110B)));
        assert!(!kept_by_windows(&sdp::from_short(0x1101)));
        let mut custom = sdp::from_short(0x1108);
        custom[15] ^= 1;
        assert!(!kept_by_windows(&custom));
        assert!(!kept_by_windows(&sdp::from_short(0x0001_1108)));
    }

    #[test]
    fn number_reads_leading_digits() {
        assert_eq!(number("123456"), 123_456);
        assert_eq!(number("  042x"), 42);
        assert_eq!(number(""), 0);
        assert_eq!(number("99999999999"), u32::MAX);
    }

    #[test]
    fn records_from_windows_services() {
        let spp = sdp::from_short(0x1101);
        let with_channel = sdp::sequence(&[
            sdp::sequence(&[sdp::uuid_short(sdp::UUID_L2CAP)]),
            sdp::sequence(&[sdp::uuid_short(sdp::UUID_RFCOMM), sdp::uint8(4)]),
        ]);
        let services = vec![
            RfcommService {
                uuid: sdp::from_short(0x111F),
                attributes: None,
            }, // hands-free: Windows'
            RfcommService {
                uuid: spp,
                attributes: Some(vec![
                    (0x0000, sdp::uint32(0x1234)),
                    (u32::from(sdp::PROTOCOL_DESCRIPTOR_LIST), with_channel.clone()),
                    (0x0100, vec![0x25, 9]),   // malformed: dropped
                    (0x1_0000, sdp::uint8(1)), // not a 16-bit ID: dropped
                ]),
            },
            RfcommService {
                uuid: spp,
                attributes: Some(vec![(4, with_channel)]),
            }, // channel 4 taken
            RfcommService {
                uuid: sdp::from_short(0x1102),
                attributes: None,
            },
        ];
        let mut lines = Vec::new();
        let (records, by_channel) = build_records(&services, |l| lines.push(l.to_owned()));
        assert_eq!(records.len(), 3);
        assert_eq!(by_channel, BTreeMap::from([(4, 1), (30, 2), (29, 3)]));
        assert_eq!(records[0].rfcomm_channel(), 4);
        assert!(!records[0].attributes.contains_key(&sdp::RECORD_HANDLE));
        assert!(!records[0].attributes.contains_key(&0x0100));
        assert_eq!(records[1].rfcomm_channel(), 30);
        assert_eq!(records[2].rfcomm_channel(), 29);
        assert_eq!(
            records[2].attributes[&sdp::SERVICE_CLASS_ID_LIST],
            sdp::sequence(&[sdp::uuid(&sdp::from_short(0x1102))])
        );
        assert!(
            records
                .iter()
                .all(|r| r.attributes.contains_key(&sdp::BROWSE_GROUP_LIST))
        );
        assert!(lines[0].contains("stays with Windows"));
    }
}
