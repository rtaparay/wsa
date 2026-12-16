// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The reader/writer subset of NCI 2.0 (`android/device/wsa/wsa_x86_64/nfc/NciController.cpp`).
//! No PC/SC, sockets or threads: packets in, packets out, APDUs through [`Transmit`].

use std::collections::VecDeque;

/// NCI packet header size.
pub const HEADER_SIZE: usize = 3;
/// Largest NCI packet: header plus 255 payload bytes.
pub const MAX_PACKET: usize = HEADER_SIZE + 255;
/// Largest reassembled data message (short APDU with Lc and Le: 4 + 1 + 255 + 1).
pub const MAX_APDU: usize = 261;
/// Largest reassembled control message.
pub const MAX_CONTROL: usize = 1024;

const CORE: u8 = 0;
const RF: u8 = 1;
const NFCEE: u8 = 2;

/// NCI status codes.
pub mod status {
    /// `STATUS_OK`.
    pub const OK: u8 = 0;
    /// `STATUS_REJECTED`.
    pub const REJECTED: u8 = 1;
    /// `STATUS_NOT_INITIALIZED`.
    pub const NOT_INITIALIZED: u8 = 4;
    /// `STATUS_SYNTAX_ERROR`.
    pub const SYNTAX: u8 = 5;
    /// `STATUS_UNKNOWN_GID`.
    pub const UNKNOWN_GID: u8 = 7;
    /// `STATUS_UNKNOWN_OID`.
    pub const UNKNOWN_OID: u8 = 8;
    /// `STATUS_INVALID_PARAM`.
    pub const INVALID: u8 = 9;
    /// `STATUS_MESSAGE_SIZE_EXCEEDED`.
    pub const TOO_BIG: u8 = 10;
    /// `STATUS_NOT_SUPPORTED`.
    pub const NOT_SUPPORTED: u8 = 11;
    /// `RF_TRANSMISSION_ERROR`.
    pub const RF_TRANSMISSION: u8 = 0xb0;
}

/// Packet Boundary Flag: more segments follow.
pub const PBF: u8 = 0x10;
/// Message type: command.
pub const MT_CMD: u8 = 0x20;
/// Message type: response.
pub const MT_RSP: u8 = 0x40;
/// Message type: notification.
pub const MT_NTF: u8 = 0x60;
/// Mask of the message type bits.
pub const MT_MASK: u8 = 0xe0;

const RF_CONNECTION: u8 = 0;
const LOOP_CONNECTION: u8 = 2;
const MAX_PAYLOAD: u8 = 255;
const CREDITS: u8 = 1;
const FRAME: u8 = 1;
const ISO_DEP: u8 = 2;
const TYPE2_PROTOCOL: u8 = 2;
const ISO_DEP_PROTOCOL: u8 = 4;
const POLL_A: u8 = 0;
const POLL_B: u8 = 1;
const DEFAULT_TOTAL_DURATION: [u8; 2] = [0xf4, 0x01]; // 500 ms, NCI little endian

/// RF protocol of a presented card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Protocol {
    /// NFC Forum Type 2 (MIFARE Ultralight / NTAG21x).
    Type2 = 2,
    /// ISO-DEP (ISO 14443-4).
    IsoDep = 4,
}

/// A card as PC/SC reports it: a protocol and an optional UID (4, 7 or 10 bytes when known).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// RF protocol.
    pub protocol: Protocol,
    /// UID or PUPI; empty if the reader did not report one.
    pub uid: Vec<u8>,
}

/// Sends one APDU to the card and returns the response with SW1/SW2.
pub trait Transmit {
    /// `None` when the card is gone or the exchange failed.
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>>;
}

/// No card access: the idle controller in Android's HAL.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTransmit;

impl Transmit for NoTransmit {
    fn transmit(&mut self, _apdu: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

impl<F: FnMut(&[u8]) -> Option<Vec<u8>>> Transmit for F {
    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        self(apdu)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rf {
    Idle,
    Discovering,
    Active,
    Sleeping,
}

/// The NCI controller. Feed it [`Controller::packet`] and [`Controller::card`]; collect its
/// output with [`Controller::take_packets`].
#[derive(Debug)]
pub struct Controller<T: Transmit = NoTransmit> {
    transmit: T,
    out: VecDeque<Vec<u8>>,
    rf: Rf,
    initialized: bool,
    loopback: bool,
    poll_a: bool,
    poll_b: bool,
    reselect: bool,
    iso_dep_mapped: bool,
    tag: Option<Tag>,
    command: Vec<u8>,
    command_id: Option<u16>,
    discovery: Vec<u8>,
    config: Vec<Option<Vec<u8>>>,
    data: [Vec<u8>; 2],
    discard: [bool; 2],
}

impl Default for Controller<NoTransmit> {
    fn default() -> Self {
        Self::new(NoTransmit)
    }
}

impl<T: Transmit> Controller<T> {
    /// A controller in its power-on state that reaches the card through `transmit`.
    pub fn new(transmit: T) -> Self {
        let mut c = Self {
            transmit,
            out: VecDeque::new(),
            rf: Rf::Idle,
            initialized: false,
            loopback: false,
            poll_a: false,
            poll_b: false,
            reselect: false,
            iso_dep_mapped: false,
            tag: None,
            command: Vec::new(),
            command_id: None,
            discovery: Vec::new(),
            config: Vec::new(),
            data: [Vec::new(), Vec::new()],
            discard: [false; 2],
        };
        c.reset_config();
        c
    }

    /// The card access.
    pub fn transmitter(&self) -> &T {
        &self.transmit
    }

    /// The card access, mutably (the host opens a new card through it on arrival).
    pub fn transmitter_mut(&mut self) -> &mut T {
        &mut self.transmit
    }

    /// Takes the packets produced so far, oldest first.
    pub fn take_packets(&mut self) -> Vec<Vec<u8>> {
        self.out.drain(..).collect()
    }

    /// Takes the oldest produced packet.
    pub fn pop_packet(&mut self) -> Option<Vec<u8>> {
        self.out.pop_front()
    }

    /// Number of produced packets not yet taken.
    pub fn queued(&self) -> usize {
        self.out.len()
    }

    fn emit(&mut self, header: u8, oid: u8, mut payload: &[u8]) {
        loop {
            let count = payload.len().min(usize::from(MAX_PAYLOAD));
            let first = header | if count < payload.len() { PBF } else { 0 };
            let mut frame = Vec::with_capacity(HEADER_SIZE + count);
            frame.extend_from_slice(&[first, oid, count as u8]);
            frame.extend_from_slice(&payload[..count]);
            self.out.push_back(frame);
            payload = &payload[count..];
            if payload.is_empty() {
                break;
            }
        }
    }

    fn reply(&mut self, gid: u8, oid: u8, payload: &[u8]) {
        self.emit(MT_RSP | gid, oid, payload);
    }

    fn notify(&mut self, gid: u8, oid: u8, payload: &[u8]) {
        self.emit(MT_NTF | gid, oid, payload);
    }

    fn status(&mut self, gid: u8, oid: u8, code: u8) {
        self.reply(gid, oid, &[code]);
    }

    fn clear_rf(&mut self) {
        self.data[0].clear();
        self.discard[0] = false;
    }

    fn reset_config(&mut self) {
        self.config = vec![None; 256];
        self.config[0] = Some(DEFAULT_TOTAL_DURATION.to_vec()); // TOTAL_DURATION
    }

    fn activate(&mut self) {
        if self.rf != Rf::Discovering || self.reselect {
            return;
        }
        let Some(tag) = &self.tag else { return };
        let type2 = tag.protocol == Protocol::Type2;
        // PC/SC gives APDUs and an optional UID, not the original SENS/SEL/ATS exchanges.
        // Use the NFC-A representation unless discovery has requested ISO-DEP over NFC-B only.
        let mode = if self.poll_a { POLL_A } else { POLL_B };
        // The Frame interface is implicit for Type 2; Android's DISCOVER_MAP only lists ISO-DEP.
        let refused = if type2 {
            !self.poll_a
        } else {
            (!self.poll_a && !self.poll_b) || !self.iso_dep_mapped
        };
        if refused {
            return;
        }
        let tech = if mode == POLL_A {
            // SENS_RES (ATQA) bits 8-7 give the UID size: single (4 bytes), double (7), triple (10).
            let size = tag.uid.len();
            let atqa = match size {
                10 => 0x84,
                7 => 0x44,
                _ => 0x04,
            };
            let mut tech = vec![atqa, 0, size as u8];
            tech.extend_from_slice(&tag.uid);
            tech.extend_from_slice(&[1, if type2 { 0 } else { 0x20 }]);
            tech
        } else {
            // SENSB_RES (12 bytes); use the actual four-byte PUPI if the reader reported it.
            let mut tech = vec![12, 0x50, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x81, 0x81];
            if tag.uid.len() == 4 {
                tech[2..6].copy_from_slice(&tag.uid);
            }
            tech
        };
        let mut message = vec![
            1,
            if type2 { FRAME } else { ISO_DEP },
            tag.protocol as u8,
            mode,
            MAX_PAYLOAD,
            CREDITS,
            tech.len() as u8,
        ];
        message.extend_from_slice(&tech);
        message.extend_from_slice(&[mode, 0, 0]);
        if !type2 && mode == POLL_B {
            message.extend_from_slice(&[2, 1, 0]); // ATTRIB response
        } else {
            message.push(if type2 { 0 } else { 1 });
        }
        if !type2 && mode == POLL_A {
            message.push(0); // no ATS supplied by PC/SC
        }
        self.rf = Rf::Active;
        self.notify(RF, 5, &message);
    }

    /// A fresh observation on physical arrival or removal, even outside discovery.
    pub fn card(&mut self, tag: Option<Tag>) {
        if matches!(self.rf, Rf::Active | Rf::Sleeping) {
            self.clear_rf();
            self.rf = Rf::Discovering;
            self.notify(RF, 6, &[3, 2]); // discovery, RF link loss
        }
        self.tag = tag;
        self.reselect = false;
        self.activate();
    }

    /// The guest's idle controller mirrors RF state from the host's notifications while the
    /// host is connected.
    pub fn observe_rf(&mut self, p: &[u8]) {
        if p.len() < 4 || p[0] != (MT_NTF | RF) {
            return;
        }
        if p[1] == 5 {
            self.rf = Rf::Active;
        }
        if p[1] == 6 {
            self.clear_rf();
            self.rf = match p[3] {
                0 => Rf::Idle,
                3 => Rf::Discovering,
                _ => Rf::Sleeping,
            };
        }
    }

    /// Commands that prime a fresh host controller with this controller's configuration:
    /// reset (keeping config), init, SET_CONFIG (bounded, defaults skipped), DISCOVER_MAP,
    /// the loopback connection and the running discovery.
    pub fn sync_packets(&self) -> Vec<Vec<u8>> {
        if !self.initialized {
            return Vec::new();
        }
        let mut packets = vec![vec![MT_CMD, 0, 1, 1], vec![MT_CMD, 1, 2, 0, 0]];
        let add_config = |packets: &mut Vec<Vec<u8>>, mut payload: &[u8]| {
            while !payload.is_empty() {
                let n = payload.len().min(usize::from(MAX_PAYLOAD));
                let more = if n < payload.len() { PBF } else { 0 };
                let mut frame = vec![MT_CMD | more, 2, n as u8];
                frame.extend_from_slice(&payload[..n]);
                packets.push(frame);
                payload = &payload[n..];
            }
        };
        let mut config = vec![0u8];
        for (id, value) in self.config.iter().enumerate() {
            let Some(value) = value else { continue };
            if id == 0 && value[..] == DEFAULT_TOTAL_DURATION {
                continue;
            }
            if config.len() + 2 + value.len() > MAX_CONTROL {
                add_config(&mut packets, &config);
                config = vec![0];
            }
            config[0] += 1;
            config.extend_from_slice(&[id as u8, value.len() as u8]);
            config.extend_from_slice(value);
        }
        if config[0] != 0 {
            add_config(&mut packets, &config);
        }
        let mut map = vec![MT_CMD | RF, 0, 1, 0];
        if self.iso_dep_mapped {
            map.extend_from_slice(&[ISO_DEP_PROTOCOL, 1, ISO_DEP]);
        }
        map[2] = (map.len() - 3) as u8;
        map[3] = ((map.len() - 4) / 3) as u8;
        packets.push(map);
        if self.loopback {
            packets.push(vec![MT_CMD, 4, 2, 1, 0]);
        }
        if self.rf == Rf::Discovering && !self.discovery.is_empty() {
            packets.push(self.discovery.clone());
        }
        packets
    }

    /// One complete NCI packet from the NFC stack. A packet whose length byte does not match
    /// is dropped; responses and notifications from the stack are ignored.
    pub fn packet(&mut self, packet: &[u8]) {
        if packet.len() < HEADER_SIZE || packet.len() != HEADER_SIZE + usize::from(packet[2]) {
            return;
        }
        let kind = packet[0] & MT_MASK;
        let id = packet[0] & 0x0f;
        let more = packet[0] & PBF != 0;
        let payload = &packet[HEADER_SIZE..];
        if kind == 0 {
            self.data_packet(id, more, payload);
        } else if kind == MT_CMD {
            let oid = packet[1] & 0x3f;
            let key = (u16::from(id) << 6) | u16::from(oid);
            if self.command_id.is_some_and(|k| k != key) {
                self.command_id = None;
                self.command.clear();
            }
            if self.command.len() + payload.len() > MAX_CONTROL {
                self.command_id = None;
                self.command.clear();
                self.status(id, oid, status::TOO_BIG);
            } else if more || self.command_id.is_some() {
                self.command.extend_from_slice(payload);
                if more {
                    self.command_id = Some(key);
                } else {
                    self.command_id = None;
                    let assembled = core::mem::take(&mut self.command);
                    self.run_command(id, oid, &assembled);
                }
            } else {
                self.run_command(id, oid, payload);
            }
        }
    }

    fn run_command(&mut self, gid: u8, oid: u8, p: &[u8]) {
        if gid == CORE && oid == 0 {
            // CORE_RESET
            if p.len() != 1 || p[0] > 1 {
                return self.status(gid, oid, status::SYNTAX);
            }
            if p[0] == 1 {
                self.reset_config();
            }
            self.rf = Rf::Idle;
            self.discovery.clear();
            self.initialized = false;
            self.loopback = false;
            self.reselect = false;
            self.poll_a = false;
            self.poll_b = false;
            self.iso_dep_mapped = false;
            self.data = [Vec::new(), Vec::new()];
            self.discard = [false; 2];
            self.status(gid, oid, status::OK);
            self.notify(CORE, 0, &[2, p[0], 0x20, 0, 0]); // reset command, NCI 2.0, no vendor info
            return;
        }
        if gid == CORE && oid == 1 {
            // CORE_INIT
            if p.len() != 2 {
                return self.status(gid, oid, status::SYNTAX);
            }
            self.initialized = true;
            // Features, one dynamic connection, no routing/HCI/NFC-V, Frame and ISO-DEP.
            let response = [
                status::OK,
                0,
                0,
                0,
                0,
                1,
                0,
                0,
                MAX_PAYLOAD,
                0,
                0,
                0,
                0,
                2,
                FRAME,
                0,
                ISO_DEP,
                0,
            ];
            return self.reply(gid, oid, &response);
        }
        if !self.initialized {
            return self.status(gid, oid, status::NOT_INITIALIZED);
        }
        match gid {
            CORE => self.core_command(oid, p),
            RF => self.rf_command(oid, p),
            NFCEE if oid == 0 => self.reply(gid, oid, &[status::OK, 0]), // no NFCEE
            _ => self.status(
                gid,
                oid,
                if gid > NFCEE {
                    status::UNKNOWN_GID
                } else {
                    status::UNKNOWN_OID
                },
            ),
        }
    }

    fn core_command(&mut self, oid: u8, p: &[u8]) {
        let gid = CORE;
        match oid {
            2 => {
                // CORE_SET_CONFIG: parse the entire list before applying any changes.
                let Some((&count, mut left)) = p.split_first() else {
                    return self.status(gid, oid, status::SYNTAX);
                };
                let mut entries = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    if left.len() < 2 || left.len() < 2 + usize::from(left[1]) {
                        return self.status(gid, oid, status::SYNTAX);
                    }
                    let size = usize::from(left[1]);
                    entries.push((left[0], &left[2..2 + size]));
                    left = &left[2 + size..];
                }
                if !left.is_empty() {
                    return self.status(gid, oid, status::SYNTAX);
                }
                for (param, value) in entries {
                    self.config[usize::from(param)] = Some(value.to_vec());
                }
                self.reply(gid, oid, &[status::OK, 0]);
            }
            3 => {
                // CORE_GET_CONFIG
                if p.is_empty() || p.len() != 1 + usize::from(p[0]) {
                    return self.status(gid, oid, status::SYNTAX);
                }
                let mut missing = vec![status::INVALID, 0];
                let mut values = vec![status::OK, p[0]];
                for &param in &p[1..] {
                    match &self.config[usize::from(param)] {
                        None => {
                            missing[1] += 1;
                            missing.push(param);
                        }
                        Some(value) if values.len() + 2 + value.len() <= MAX_CONTROL => {
                            values.extend_from_slice(&[param, value.len() as u8]);
                            values.extend_from_slice(value);
                        }
                        Some(_) => return self.status(gid, oid, status::TOO_BIG),
                    }
                }
                let response = if missing[1] != 0 { missing } else { values };
                self.reply(gid, oid, &response);
            }
            4 => {
                // CORE_CONN_CREATE: the RF link has static Conn ID 0, no secure elements.
                if p.len() < 2 {
                    return self.status(gid, oid, status::SYNTAX);
                }
                if p[0] != 1 {
                    return self.status(gid, oid, status::NOT_SUPPORTED);
                }
                if p.len() != 2 || p[1] != 0 {
                    return self.status(gid, oid, status::SYNTAX);
                }
                if self.loopback {
                    return self.status(gid, oid, status::REJECTED);
                }
                self.loopback = true;
                self.reply(gid, oid, &[status::OK, MAX_PAYLOAD, CREDITS, LOOP_CONNECTION]);
            }
            5 => {
                // CORE_CONN_CLOSE
                if p.len() != 1 {
                    return self.status(gid, oid, status::SYNTAX);
                }
                if p[0] != LOOP_CONNECTION || !self.loopback {
                    return self.status(gid, oid, status::INVALID);
                }
                self.loopback = false;
                self.data[1].clear();
                self.discard[1] = false;
                self.status(gid, oid, status::OK);
            }
            // CORE_SET_POWER_SUB_STATE: no hardware power state; discovery gates RF.
            9 => self.status(gid, oid, if p.len() == 1 { status::OK } else { status::SYNTAX }),
            _ => self.status(gid, oid, status::UNKNOWN_OID),
        }
    }

    fn rf_command(&mut self, oid: u8, p: &[u8]) {
        let gid = RF;
        match oid {
            0 => {
                // RF_DISCOVER_MAP; only poll mappings that this controller supports.
                if p.is_empty() || p.len() != 1 + 3 * usize::from(p[0]) {
                    return self.status(gid, oid, status::SYNTAX);
                }
                let mut iso_dep_mapped = false;
                for entry in p[1..].chunks_exact(3) {
                    if entry[1] & 1 == 0 {
                        continue;
                    }
                    if entry[0] == TYPE2_PROTOCOL && entry[2] != FRAME {
                        return self.status(gid, oid, status::NOT_SUPPORTED);
                    }
                    if entry[0] == ISO_DEP_PROTOCOL && entry[2] == ISO_DEP {
                        iso_dep_mapped = true;
                    }
                }
                self.iso_dep_mapped = iso_dep_mapped;
                self.status(gid, oid, status::OK);
            }
            // RF_SET_LISTEN_MODE_ROUTING: no listen routing, accept only an empty table.
            1 => self.status(
                gid,
                oid,
                if p.len() >= 2 && p[1] == 0 {
                    status::OK
                } else {
                    status::NOT_SUPPORTED
                },
            ),
            2 => {
                // RF_GET_LISTEN_MODE_ROUTING
                self.status(gid, oid, status::OK);
                self.notify(RF, oid, &[0, 0]);
            }
            3 => {
                // RF_DISCOVER
                if p.is_empty() || p.len() != 1 + 2 * usize::from(p[0]) {
                    return self.status(gid, oid, status::SYNTAX);
                }
                if self.rf != Rf::Idle {
                    return self.status(gid, oid, status::REJECTED);
                }
                self.poll_a = false;
                self.poll_b = false;
                for entry in p[1..].chunks_exact(2) {
                    if entry[0] == POLL_A {
                        self.poll_a = true;
                    }
                    if entry[0] == POLL_B {
                        self.poll_b = true;
                    }
                }
                self.reselect = false;
                self.rf = Rf::Discovering;
                self.discovery = vec![MT_CMD | RF, 3, 0, 0];
                if self.poll_a {
                    self.discovery.extend_from_slice(&[POLL_A, 1]);
                }
                if self.poll_b {
                    self.discovery.extend_from_slice(&[POLL_B, 1]);
                }
                self.discovery[2] = (self.discovery.len() - 3) as u8;
                self.discovery[3] = ((self.discovery.len() - 4) / 2) as u8;
                self.status(gid, oid, status::OK);
                self.activate();
            }
            4 => {
                // RF_DISCOVER_SELECT after sleep, for the one endpoint exposed here.
                if p.len() != 3 || p[0] != 1 {
                    return self.status(gid, oid, status::SYNTAX);
                }
                let matches = self.tag.as_ref().is_some_and(|tag| {
                    p[1] == tag.protocol as u8
                        && p[2]
                            == if tag.protocol == Protocol::Type2 {
                                FRAME
                            } else {
                                ISO_DEP
                            }
                });
                if self.rf != Rf::Sleeping || !matches {
                    return self.status(gid, oid, status::REJECTED);
                }
                self.rf = Rf::Discovering;
                self.reselect = false;
                self.status(gid, oid, status::OK);
                self.activate();
            }
            6 => {
                // RF_DEACTIVATE
                if p.len() != 1 || p[0] > 3 {
                    return self.status(gid, oid, status::SYNTAX);
                }
                if (p[0] == 1 || p[0] == 2) && self.rf != Rf::Active {
                    return self.status(gid, oid, status::REJECTED);
                }
                let notify = matches!(self.rf, Rf::Active | Rf::Sleeping);
                self.clear_rf();
                self.rf = match p[0] {
                    0 => Rf::Idle,
                    3 => Rf::Discovering,
                    _ => Rf::Sleeping,
                };
                // After deselect-to-discovery wait for an actual removal instead of instantly
                // selecting the same card and making Android enter a deactivate/activate loop.
                self.reselect = p[0] == 3 && self.tag.is_some();
                self.status(gid, oid, status::OK);
                if notify {
                    self.notify(RF, 6, &[p[0], 0]);
                }
            }
            16 => {
                // RF_ISO_DEP_NAK_PRESENCE: the event-driven reader already knows presence.
                if !p.is_empty() {
                    return self.status(gid, oid, status::SYNTAX);
                }
                let iso_dep = self.tag.as_ref().is_some_and(|t| t.protocol == Protocol::IsoDep);
                if self.rf != Rf::Active || !iso_dep {
                    return self.status(gid, oid, status::REJECTED);
                }
                self.status(gid, oid, status::OK);
                self.notify(RF, oid, &[status::OK]); // AOSP uses the notification byte as NFC_STATUS
            }
            _ => self.status(gid, oid, status::UNKNOWN_OID),
        }
    }

    fn data_packet(&mut self, cid: u8, more: bool, p: &[u8]) {
        let looped = cid == LOOP_CONNECTION && self.loopback;
        if !looped && (cid != RF_CONNECTION || self.rf != Rf::Active || self.tag.is_none()) {
            return self.notify(CORE, 8, &[status::REJECTED, cid]); // CORE_INTERFACE_ERROR
        }
        self.notify(CORE, 6, &[1, cid, 1]); // return every fragment's credit, including PBF=1
        let index = usize::from(looped);
        if self.discard[index] || self.data[index].len() + p.len() > MAX_APDU {
            self.data[index].clear();
            self.discard[index] = more;
            if !more {
                self.notify(CORE, 8, &[status::TOO_BIG, cid]);
            }
            return;
        }
        self.data[index].extend_from_slice(p);
        if more {
            return;
        }
        let request = core::mem::take(&mut self.data[index]);
        if looped {
            return self.emit(cid, 0, &request);
        }
        let protocol = self.tag.as_ref().map(|t| t.protocol);
        if protocol == Some(Protocol::IsoDep) {
            // Class FF is PC/SC's reader-command namespace. Only the bridge itself issues
            // such commands; an Android ISO-DEP app should reach the card, not the reader.
            if request.first() == Some(&0xff) {
                return self.emit(cid, 0, &[0x6e, 0]);
            }
            if request.len() >= 4 {
                if let Some(response) = self.transmit.transmit(&request) {
                    return self.emit(cid, 0, &response);
                }
            }
            return self.notify(CORE, 8, &[status::RF_TRANSMISSION, cid]);
        }
        let read = request.len() == 2 && request[0] == 0x30;
        let write = request.len() == 6 && request[0] == 0xa2;
        if read || write {
            let mut apdu = vec![
                0xff,
                if read { 0xb0 } else { 0xd6 },
                0,
                request[1],
                if read { 16 } else { 4 },
            ];
            if write {
                apdu.extend_from_slice(&request[2..]);
            }
            let answer = self.transmit.transmit(&apdu);
            if let Some(mut r) = answer.filter(|r| r.len() == if read { 18 } else { 2 } && r.ends_with(&[0x90, 0])) {
                if write {
                    return self.emit(cid, 0, &[0x0a, 0x14]); // 4-bit ACK and NCI Frame status
                }
                r.truncate(17);
                r[16] = status::OK; // 16 bytes, followed by NCI Frame status (not APDU SW1/SW2)
                return self.emit(cid, 0, &r);
            }
        }
        self.emit(cid, 0, &[0, 0x14]); // 4-bit NAK
    }
}
