// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The protocol logic of one LE link, ported from `legacy/src/bluetooth/LeLink.{h,cpp}`
//! (`LeLink::Impl`: ATT, LE signaling, SMP) without WinRT and threads.
//!
//! Android's GATT client speaks ATT over the emulated link; [`LeLinkCore`] answers from the
//! device's real GATT database ([`GattDatabase`], the device's own attribute handles): discovery
//! from the snapshot, reads and writes forwarded to the device through [`LeDevice`],
//! notifications and indications forwarded back. Windows performs the actual radio connection,
//! MTU exchange and long reads/writes with the device.
//!
//! The C++ ran requests in order on the link's own worker thread with blocking WinRT calls;
//! [`LeDevice`] keeps that shape (its calls may block), so the platform drives one core per link
//! from such a worker. Answers are queued and collected with [`LeLinkCore::take_output`] and
//! handed to `Controller::send_l2cap`.
//!
//! Pairing: Windows pairs with the device for real ([`LeDevice::pair_with_windows`]); towards
//! Android the link answers SMP as a "Just Works" LE legacy pairing, so Android keeps a bond and
//! may encrypt the link (the encryption itself is Windows' business with the device).

use std::collections::VecDeque;

use crate::bytes::{Reader, Truncated, Writer, build};
use crate::crypto::{Block, Rng, RngUnavailable, c1};
use crate::gatt::{CCCD, CHARACTERISTIC, GattDatabase, INCLUDE, Kind, PRIMARY_SERVICE, Uuid};
use crate::l2cap::{CID_ATT, CID_LE_SIGNALING, CID_SMP};
use crate::log::hex;

// ATT opcodes (Core Vol 3 Part F 3.4).
pub const ATT_ERROR_RSP: u8 = 0x01;
pub const ATT_MTU_REQ: u8 = 0x02;
pub const ATT_MTU_RSP: u8 = 0x03;
pub const ATT_FIND_INFO_REQ: u8 = 0x04;
pub const ATT_FIND_INFO_RSP: u8 = 0x05;
pub const ATT_FIND_BY_TYPE_REQ: u8 = 0x06;
pub const ATT_FIND_BY_TYPE_RSP: u8 = 0x07;
pub const ATT_READ_BY_TYPE_REQ: u8 = 0x08;
pub const ATT_READ_BY_TYPE_RSP: u8 = 0x09;
pub const ATT_READ_REQ: u8 = 0x0A;
pub const ATT_READ_RSP: u8 = 0x0B;
pub const ATT_READ_BLOB_REQ: u8 = 0x0C;
pub const ATT_READ_BLOB_RSP: u8 = 0x0D;
pub const ATT_READ_BY_GROUP_REQ: u8 = 0x10;
pub const ATT_READ_BY_GROUP_RSP: u8 = 0x11;
pub const ATT_WRITE_REQ: u8 = 0x12;
pub const ATT_WRITE_RSP: u8 = 0x13;
pub const ATT_PREPARE_WRITE_REQ: u8 = 0x16;
pub const ATT_PREPARE_WRITE_RSP: u8 = 0x17;
pub const ATT_EXECUTE_WRITE_REQ: u8 = 0x18;
pub const ATT_EXECUTE_WRITE_RSP: u8 = 0x19;
pub const ATT_NOTIFICATION: u8 = 0x1B;
pub const ATT_INDICATION: u8 = 0x1D;
pub const ATT_CONFIRMATION: u8 = 0x1E;
pub const ATT_WRITE_CMD: u8 = 0x52;
pub const ATT_SIGNED_WRITE_CMD: u8 = 0xD2;

// ATT error codes.
pub const ATT_INVALID_HANDLE: u8 = 0x01;
pub const ATT_READ_NOT_PERMITTED: u8 = 0x02;
pub const ATT_WRITE_NOT_PERMITTED: u8 = 0x03;
pub const ATT_INVALID_PDU: u8 = 0x04;
pub const ATT_REQUEST_NOT_SUPPORTED: u8 = 0x06;
pub const ATT_INVALID_OFFSET: u8 = 0x07;
pub const ATT_PREPARE_QUEUE_FULL: u8 = 0x09;
pub const ATT_ATTRIBUTE_NOT_FOUND: u8 = 0x0A;
pub const ATT_INVALID_ATTRIBUTE_VALUE_LENGTH: u8 = 0x0D;
pub const ATT_UNLIKELY_ERROR: u8 = 0x0E;

const MAX_ATTRIBUTE_VALUE: usize = 512;
/// The link to the host is virtual: Android may use ATT's largest MTU; Windows negotiates the
/// real one with the device and splits long values itself.
pub const SERVER_MTU: u16 = 517;
const DEFAULT_MTU: u16 = 23;
/// Prepared writes the link keeps for one Execute Write (Android's longest value is 512 bytes);
/// each entry also costs its bookkeeping, so a flood of empty ones fills the queue as well.
const PREPARED_LIMIT: usize = 64 * 1024;
const PREPARED_ENTRY_COST: usize = 64;
/// Indications the device sent while Android had not confirmed the previous one yet.
const INDICATION_BACKLOG: usize = 64;
/// The first writes of a link go to the log with their bytes.
const WRITES_LOGGED: u32 = 16;
/// The first values of each subscription go to the log.
const VALUES_LOGGED: u32 = 8;

// SMP codes (Core Vol 3 Part H 3.3).
pub const SMP_PAIRING_REQUEST: u8 = 0x01;
pub const SMP_PAIRING_RESPONSE: u8 = 0x02;
pub const SMP_PAIRING_CONFIRM: u8 = 0x03;
pub const SMP_PAIRING_RANDOM: u8 = 0x04;
pub const SMP_PAIRING_FAILED: u8 = 0x05;
pub const SMP_ENCRYPTION_INFORMATION: u8 = 0x06;
pub const SMP_MASTER_IDENTIFICATION: u8 = 0x07;

/// The two ends of a link as Android sees them (pairing needs both).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkAddresses {
    /// The host (initiator).
    pub own: u64,
    pub own_random: bool,
    /// The device (responder).
    pub peer: u64,
    pub peer_random: bool,
}

/// How a GATT operation with the device failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GattError {
    /// The device answered with this ATT error.
    Protocol(u8),
    /// Windows denied access.
    AccessDenied,
    /// Any other communication status (the device unreachable ...).
    Unreachable,
    /// The operation itself failed (a WinRT exception): the request is answered with "unlikely
    /// error" for handle 0, as the C++ worker did.
    Failed,
}

impl GattError {
    /// The ATT error code for a failed read or write (`AttError`).
    #[must_use]
    pub fn att_code(self, read: bool) -> u8 {
        match self {
            Self::Protocol(code) => code,
            Self::AccessDenied if read => ATT_READ_NOT_PERMITTED,
            Self::AccessDenied => ATT_WRITE_NOT_PERMITTED,
            Self::Unreachable | Self::Failed => ATT_UNLIKELY_ERROR,
        }
    }
}

/// A Client Characteristic Configuration value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cccd {
    None,
    Notify,
    Indicate,
}

/// The device of one LE link, by its attribute handles (WinRT `GattCharacteristic`,
/// `GattDescriptor`, pairing). Calls may block (the platform runs the core on a worker).
pub trait LeDevice {
    /// Reads a characteristic value (uncached).
    fn read_value(&mut self, value_handle: u16) -> Result<Vec<u8>, GattError>;
    /// Reads a descriptor other than the CCCD (uncached).
    fn read_descriptor(&mut self, handle: u16) -> Result<Vec<u8>, GattError>;
    /// Reads the CCCD of the characteristic with this value handle.
    fn read_cccd(&mut self, value_handle: u16) -> Result<u16, GattError>;
    /// Writes a characteristic value with or without response.
    fn write_value(&mut self, value_handle: u16, value: &[u8], with_response: bool) -> Result<(), GattError>;
    /// Writes a descriptor other than the CCCD.
    fn write_descriptor(&mut self, handle: u16, value: &[u8]) -> Result<(), GattError>;
    /// Writes the CCCD of the characteristic with this value handle (Windows manages it).
    fn write_cccd(&mut self, value_handle: u16, config: Cccd) -> Result<(), GattError>;
    /// Registers (`on`) or removes the value-changed handler of a characteristic; values come
    /// back through [`LeLinkCore::on_value_changed`]. The core registers before it writes the
    /// CCCD: a device may answer the very moment its CCCD is written.
    fn watch(&mut self, value_handle: u16, on: bool);
    /// Pairs with the device in Windows if it is not paired yet; false when that failed.
    fn pair_with_windows(&mut self) -> bool;
    /// A log line of the link.
    fn log(&mut self, _line: &str) {}
}

/// Why a queued item stopped: a short PDU, or the platform failed.
enum Abort {
    Invalid,
    Failed,
}

impl From<Truncated> for Abort {
    fn from(_: Truncated) -> Self {
        Self::Invalid
    }
}

impl From<RngUnavailable> for Abort {
    fn from(_: RngUnavailable) -> Self {
        Self::Failed
    }
}

fn gatt<T>(result: Result<T, GattError>) -> Result<Result<T, GattError>, Abort> {
    match result {
        Err(GattError::Failed) => Err(Abort::Failed),
        other => Ok(other),
    }
}

/// One Prepare Write: offset and value part.
type Prepared = (u16, Vec<u8>);

/// ATT, LE signaling and SMP of one LE link. See the module documentation.
#[derive(Debug)]
pub struct LeLinkCore {
    peers: LinkAddresses,
    db: GattDatabase,
    mtu: u16,
    writes_logged: u32,
    /// Values logged per characteristic value handle in its current subscription.
    values_logged: Vec<(u16, u32)>,
    /// Prepared writes per handle, handles in the order of their first Prepare Write.
    prepared: Vec<(u16, Vec<Prepared>)>,
    prepared_bytes: usize,
    /// ATT allows one indication at a time: the next waits for Android's confirmation.
    indication_pending: bool,
    indications: VecDeque<Vec<u8>>,
    // Pairing towards Android.
    preq: [u8; 7],
    pres: [u8; 7],
    mconfirm: Block,
    srand: Block,
    pairing: bool,
    keys_to_send: bool,
    output: Vec<(u16, Vec<u8>)>,
}

impl LeLinkCore {
    #[must_use]
    pub fn new(peers: LinkAddresses, db: GattDatabase) -> Self {
        Self {
            peers,
            db,
            mtu: DEFAULT_MTU,
            writes_logged: 0,
            values_logged: Vec::new(),
            prepared: Vec::new(),
            prepared_bytes: 0,
            indication_pending: false,
            indications: VecDeque::new(),
            preq: [0; 7],
            pres: [0; 7],
            mconfirm: [0; 16],
            srand: [0; 16],
            pairing: false,
            keys_to_send: false,
            output: Vec::new(),
        }
    }

    #[must_use]
    pub fn database(&self) -> &GattDatabase {
        &self.db
    }

    /// The ATT MTU in use.
    #[must_use]
    pub fn mtu(&self) -> u16 {
        self.mtu
    }

    /// The L2CAP frames for the host queued so far (CID, payload), oldest first.
    pub fn take_output(&mut self) -> Vec<(u16, Vec<u8>)> {
        core::mem::take(&mut self.output)
    }

    fn send(&mut self, cid: u16, payload: Vec<u8>) {
        self.output.push((cid, payload));
    }

    fn reply(&mut self, payload: Vec<u8>) {
        self.send(CID_ATT, payload);
    }

    /// An L2CAP frame from the host on this link.
    pub fn on_frame(&mut self, cid: u16, payload: &[u8], device: &mut dyn LeDevice, rng: &mut dyn Rng) {
        match cid {
            CID_ATT => {
                if let Err(abort) = self.att(payload, device) {
                    let op = payload[0];
                    if op & 0x40 == 0 {
                        let code = match abort {
                            Abort::Invalid => ATT_INVALID_PDU,
                            Abort::Failed => ATT_UNLIKELY_ERROR,
                        };
                        self.error(device, op, 0, code);
                    }
                }
            }
            CID_LE_SIGNALING => self.signaling(payload, device),
            CID_SMP => {
                // A failure (the random source) ends the item without an answer.
                let _ = self.smp(payload, device, rng);
            }
            _ => {}
        }
    }

    /// The host has encrypted the link (LE Start Encryption): pairing goes on with key
    /// distribution.
    pub fn on_encrypted(&mut self, device: &mut dyn LeDevice, rng: &mut dyn Rng) {
        let _ = self.distribute_keys(device, rng);
    }

    /// A value the device sent for a characteristic the core subscribed to (dropped otherwise):
    /// notifications go at once, indications one at a time.
    pub fn on_value_changed(&mut self, value_handle: u16, value: &[u8], device: &mut dyn LeDevice) {
        let Some((s, c)) = self.db.by_value_handle(value_handle) else {
            return;
        };
        let ch = &self.db.services[s].characteristics[c];
        if !ch.subscribed {
            return;
        }
        let opcode = if ch.indicate { ATT_INDICATION } else { ATT_NOTIFICATION };
        if let Some(entry) = self.values_logged.iter_mut().find(|e| e.0 == value_handle) {
            entry.1 += 1;
            if entry.1 <= VALUES_LOGGED {
                let kind = if opcode == ATT_INDICATION {
                    "indication"
                } else {
                    "notification"
                };
                device.log(&format!(
                    "att {:012X}: {kind} 0x{value_handle:04x} ({} bytes) {}",
                    self.peers.peer,
                    value.len(),
                    hex(value, 24)
                ));
            }
        }
        let value = &value[..value.len().min(usize::from(self.mtu) - 3)];
        let pdu = build(|w| {
            w.u8(opcode).u16(value_handle).raw(value);
        });
        self.deliver(opcode, pdu);
    }

    /// The link closes: every value-changed handler goes.
    pub fn close(&mut self, device: &mut dyn LeDevice) {
        for service in &mut self.db.services {
            for ch in &mut service.characteristics {
                if ch.subscribed {
                    device.watch(ch.value, false);
                    ch.subscribed = false;
                }
            }
        }
    }

    fn deliver(&mut self, opcode: u8, pdu: Vec<u8>) {
        if opcode != ATT_INDICATION {
            return self.send(CID_ATT, pdu);
        }
        if self.indication_pending {
            if self.indications.len() >= INDICATION_BACKLOG {
                self.indications.pop_front(); // Android stopped confirming
            }
            self.indications.push_back(pdu);
            return;
        }
        self.indication_pending = true;
        self.send(CID_ATT, pdu);
    }

    fn on_confirmation(&mut self) {
        match self.indications.pop_front() {
            Some(pdu) => self.send(CID_ATT, pdu),
            None => self.indication_pending = false,
        }
    }

    fn error(&mut self, device: &mut dyn LeDevice, request: u8, handle: u16, code: u8) {
        // Discovery ends with "attribute not found" by design; every other error is worth a line.
        if code != ATT_ATTRIBUTE_NOT_FOUND {
            device.log(&format!(
                "att {:012X}: error 0x{code:02X} for request 0x{request:02X} on {}",
                self.peers.peer,
                self.db.describe(handle)
            ));
        }
        self.reply(build(|w| {
            w.u8(ATT_ERROR_RSP).u8(request).u16(handle).u8(code);
        }));
    }

    // --- ATT ---------------------------------------------------------------------------------

    fn att(&mut self, pdu: &[u8], device: &mut dyn LeDevice) -> Result<(), Abort> {
        let Some((&op, rest)) = pdu.split_first() else {
            return Ok(());
        };
        let mut r = Reader::new(rest);
        match op {
            ATT_MTU_REQ => {
                let client = r.u16()?;
                self.mtu = client.min(SERVER_MTU).clamp(DEFAULT_MTU, SERVER_MTU);
                self.reply(build(|w| {
                    w.u8(ATT_MTU_RSP).u16(SERVER_MTU);
                }));
            }
            ATT_FIND_INFO_REQ => {
                let start = r.u16()?;
                let end = r.u16()?;
                self.find_information(device, start, end);
            }
            ATT_FIND_BY_TYPE_REQ => {
                let start = r.u16()?;
                let end = r.u16()?;
                let ty = r.u16()?;
                self.find_by_type_value(device, start, end, ty, r.rest());
            }
            ATT_READ_BY_TYPE_REQ => {
                let start = r.u16()?;
                let end = r.u16()?;
                match Uuid::from_bytes(r.rest()) {
                    Some(ty) => self.read_by_type(device, start, end, ty)?,
                    None => self.error(device, op, start, ATT_INVALID_PDU),
                }
            }
            ATT_READ_REQ => {
                let handle = r.u16()?;
                self.read(device, op, handle, 0)?;
            }
            ATT_READ_BLOB_REQ => {
                let handle = r.u16()?;
                let offset = r.u16()?;
                self.read(device, op, handle, offset)?;
            }
            ATT_READ_BY_GROUP_REQ => {
                let start = r.u16()?;
                let end = r.u16()?;
                match Uuid::from_bytes(r.rest()) {
                    Some(ty) => self.read_by_group_type(device, start, end, ty),
                    None => self.error(device, op, start, ATT_INVALID_PDU),
                }
            }
            ATT_WRITE_REQ | ATT_WRITE_CMD => {
                let handle = r.u16()?;
                let value = r.rest().to_vec();
                self.write(
                    device,
                    handle,
                    value,
                    if op == ATT_WRITE_REQ { ATT_WRITE_REQ } else { 0 },
                )?;
            }
            ATT_PREPARE_WRITE_REQ => {
                let handle = r.u16()?;
                let offset = r.u16()?;
                let value = r.rest();
                if self.db.find(handle).is_none() {
                    self.error(device, op, handle, ATT_INVALID_HANDLE);
                    return Ok(());
                }
                // An attribute value has at most 512 octets (Core Vol 3 Part F 3.2.9); every entry
                // counts against the queue, empty ones too.
                if usize::from(offset) + value.len() > MAX_ATTRIBUTE_VALUE {
                    self.error(device, op, handle, ATT_INVALID_ATTRIBUTE_VALUE_LENGTH);
                    return Ok(());
                }
                if self.prepared_bytes + value.len() + PREPARED_ENTRY_COST > PREPARED_LIMIT {
                    self.error(device, op, handle, ATT_PREPARE_QUEUE_FULL);
                    return Ok(());
                }
                match self.prepared.iter_mut().find(|e| e.0 == handle) {
                    Some(entry) => entry.1.push((offset, value.to_vec())),
                    None => self.prepared.push((handle, vec![(offset, value.to_vec())])),
                }
                self.prepared_bytes += value.len() + PREPARED_ENTRY_COST;
                self.reply(build(|w| {
                    w.u8(ATT_PREPARE_WRITE_RSP).u16(handle).u16(offset).raw(value);
                }));
            }
            ATT_EXECUTE_WRITE_REQ => {
                let flags = r.u8()?;
                let queued = core::mem::take(&mut self.prepared);
                self.prepared_bytes = 0;
                if flags == 0x01 {
                    // In the order the values were prepared (Core Vol 3 Part F 3.4.6.3).
                    for (handle, parts) in queued {
                        let mut value = Vec::new();
                        for (offset, data) in parts {
                            let offset = usize::from(offset);
                            if value.len() < offset + data.len() {
                                value.resize(offset + data.len(), 0);
                            }
                            value[offset..offset + data.len()].copy_from_slice(&data);
                        }
                        if !self.write(device, handle, value, ATT_EXECUTE_WRITE_REQ)? {
                            return Ok(());
                        }
                    }
                }
                self.reply(vec![ATT_EXECUTE_WRITE_RSP]);
            }
            ATT_CONFIRMATION => self.on_confirmation(),
            ATT_SIGNED_WRITE_CMD => {}
            _ => {
                if op & 0x40 == 0 {
                    // Commands (bit 6) get no answer.
                    self.error(device, op, 0, ATT_REQUEST_NOT_SUPPORTED);
                }
            }
        }
        Ok(())
    }

    /// Writes the response with its per-entry length byte (`pdu[1]`) filled in.
    fn reply_with_entry(&mut self, out: &mut Writer, entry: u8) {
        let mut pdu = out.take();
        pdu[1] = entry;
        self.reply(pdu);
    }

    fn find_information(&mut self, device: &mut dyn LeDevice, start: u16, end: u16) {
        if start == 0 || start > end {
            return self.error(device, ATT_FIND_INFO_REQ, start, ATT_INVALID_HANDLE);
        }
        let mtu = usize::from(self.mtu);
        let mut out = Writer::new();
        out.u8(ATT_FIND_INFO_RSP).u8(0);
        let mut format = 0u8;
        for a in &self.db.attributes {
            if a.handle < start || a.handle > end {
                continue;
            }
            let f = if a.ty.is16() { 1 } else { 2 };
            if format == 0 {
                format = f;
            }
            if f != format || out.len() + 2 + a.ty.size() > mtu {
                break;
            }
            out.u16(a.handle);
            a.ty.append_to(&mut out);
        }
        if format == 0 {
            return self.error(device, ATT_FIND_INFO_REQ, start, ATT_ATTRIBUTE_NOT_FOUND);
        }
        self.reply_with_entry(&mut out, format);
    }

    fn find_by_type_value(&mut self, device: &mut dyn LeDevice, start: u16, end: u16, ty: u16, value: &[u8]) {
        let wanted = Uuid::from_bytes(value);
        let mtu = usize::from(self.mtu);
        let mut out = Writer::new();
        out.u8(ATT_FIND_BY_TYPE_RSP);
        if let (0x2800, Some(wanted)) = (ty, wanted) {
            for s in &self.db.services {
                if s.start < start || s.start > end || s.uuid != wanted {
                    continue;
                }
                if out.len() + 4 > mtu {
                    break;
                }
                out.u16(s.start).u16(s.end);
            }
        }
        if out.len() == 1 {
            return self.error(device, ATT_FIND_BY_TYPE_REQ, start, ATT_ATTRIBUTE_NOT_FOUND);
        }
        self.reply(out.into_vec());
    }

    fn read_by_group_type(&mut self, device: &mut dyn LeDevice, start: u16, end: u16, ty: Uuid) {
        if start == 0 || start > end {
            return self.error(device, ATT_READ_BY_GROUP_REQ, start, ATT_INVALID_HANDLE);
        }
        let mtu = usize::from(self.mtu);
        let mut out = Writer::new();
        out.u8(ATT_READ_BY_GROUP_RSP).u8(0);
        let mut entry = 0usize;
        if ty == PRIMARY_SERVICE {
            for s in &self.db.services {
                if s.start < start || s.start > end {
                    continue;
                }
                let size = 4 + s.uuid.size();
                if entry == 0 {
                    entry = size;
                }
                if size != entry || out.len() + size > mtu {
                    break;
                }
                out.u16(s.start).u16(s.end);
                s.uuid.append_to(&mut out);
            }
        }
        if entry == 0 {
            return self.error(device, ATT_READ_BY_GROUP_REQ, start, ATT_ATTRIBUTE_NOT_FOUND);
        }
        self.reply_with_entry(&mut out, entry as u8);
    }

    fn read_by_type(&mut self, device: &mut dyn LeDevice, start: u16, end: u16, ty: Uuid) -> Result<(), Abort> {
        if start == 0 || start > end {
            self.error(device, ATT_READ_BY_TYPE_REQ, start, ATT_INVALID_HANDLE);
            return Ok(());
        }
        let mtu = usize::from(self.mtu);
        let mut out = Writer::new();
        out.u8(ATT_READ_BY_TYPE_RSP).u8(0);
        let mut entry = 0usize;
        if ty == CHARACTERISTIC {
            for a in &self.db.attributes {
                if a.kind != Kind::Declaration || a.handle < start || a.handle > end {
                    continue;
                }
                let ch = self.db.characteristic(a);
                let size = 2 + 3 + ch.uuid.size();
                if entry == 0 {
                    entry = size;
                }
                if size != entry || out.len() + size > mtu {
                    break;
                }
                out.u16(ch.declaration).u8(ch.properties).u16(ch.value);
                ch.uuid.append_to(&mut out);
            }
        } else if ty != INCLUDE {
            // Read by UUID: every value or descriptor of that type in the range, as long as they
            // have the length of the first and fit (Core Vol 3 Part F 3.4.4.2). A failing read
            // after the first ends the list; on the first it is the answer.
            let longest = (mtu - 4).min(253);
            let matching: Vec<_> = self
                .db
                .attributes
                .iter()
                .filter(|a| {
                    a.handle >= start
                        && a.handle <= end
                        && a.ty == ty
                        && matches!(a.kind, Kind::Value | Kind::Descriptor)
                })
                .copied()
                .collect();
            for a in matching {
                let mut value = match self.read_value(device, &a)? {
                    Ok(value) => value,
                    Err(code) => {
                        if entry == 0 {
                            self.error(device, ATT_READ_BY_TYPE_REQ, a.handle, code);
                            return Ok(());
                        }
                        break;
                    }
                };
                value.truncate(longest);
                let size = 2 + value.len();
                if entry == 0 {
                    entry = size;
                }
                if size != entry || out.len() + size > mtu {
                    break;
                }
                out.u16(a.handle).raw(&value);
                if value.len() == longest {
                    break; // a truncated value is the only one (the client reads the rest)
                }
            }
        }
        if entry == 0 {
            self.error(device, ATT_READ_BY_TYPE_REQ, start, ATT_ATTRIBUTE_NOT_FOUND);
            return Ok(());
        }
        self.reply_with_entry(&mut out, entry as u8);
        Ok(())
    }

    /// The value of an attribute: declarations from the snapshot, values and descriptors from
    /// the device. The inner error is the ATT error code.
    fn read_value(&self, device: &mut dyn LeDevice, a: &crate::gatt::Attribute) -> Result<Result<Vec<u8>, u8>, Abort> {
        let s = &self.db.services[a.service];
        Ok(match a.kind {
            Kind::Service => {
                let mut w = Writer::new();
                s.uuid.append_to(&mut w);
                Ok(w.into_vec())
            }
            Kind::Declaration => {
                let ch = &s.characteristics[a.characteristic];
                let mut w = Writer::new();
                w.u8(ch.properties).u16(ch.value);
                ch.uuid.append_to(&mut w);
                Ok(w.into_vec())
            }
            Kind::Value => {
                let ch = &s.characteristics[a.characteristic];
                gatt(device.read_value(ch.value))?.map_err(|e| e.att_code(true))
            }
            Kind::Descriptor => {
                let ch = &s.characteristics[a.characteristic];
                let d = &ch.descriptors[a.descriptor];
                if d.uuid == CCCD {
                    gatt(device.read_cccd(ch.value))?
                        .map(|v| v.to_le_bytes().to_vec())
                        .map_err(|e| e.att_code(true))
                } else {
                    gatt(device.read_descriptor(d.handle))?.map_err(|e| e.att_code(true))
                }
            }
        })
    }

    fn read(&mut self, device: &mut dyn LeDevice, op: u8, handle: u16, offset: u16) -> Result<(), Abort> {
        let Some(a) = self.db.find(handle).copied() else {
            self.error(device, op, handle, ATT_INVALID_HANDLE);
            return Ok(());
        };
        let mut value = match self.read_value(device, &a)? {
            Ok(value) => value,
            Err(code) => {
                self.error(device, op, handle, code);
                return Ok(());
            }
        };
        device.log(&format!(
            "att {:012X}: read {} -> {} bytes",
            self.peers.peer,
            self.db.describe(handle),
            value.len()
        ));
        if op == ATT_READ_BLOB_REQ {
            let offset = usize::from(offset);
            if offset > value.len() {
                self.error(device, op, handle, ATT_INVALID_OFFSET);
                return Ok(());
            }
            value.drain(..offset);
        }
        value.truncate(usize::from(self.mtu) - 1);
        let rsp = if op == ATT_READ_BLOB_REQ {
            ATT_READ_BLOB_RSP
        } else {
            ATT_READ_RSP
        };
        self.reply(build(|w| {
            w.u8(rsp).raw(&value);
        }));
        Ok(())
    }

    /// `request`: the ATT request to answer (Write or Execute Write), 0 for a Write Command.
    /// Ok(false) when an error response was sent (or would have been, for a command).
    fn write(&mut self, device: &mut dyn LeDevice, handle: u16, value: Vec<u8>, request: u8) -> Result<bool, Abort> {
        let fail = |core: &mut Self, device: &mut dyn LeDevice, code: u8| {
            if request != 0 {
                core.error(device, request, handle, code);
            }
            Ok(false)
        };
        let Some(a) = self.db.find(handle).copied() else {
            return fail(self, device, ATT_INVALID_HANDLE);
        };
        // The first writes of a link with their bytes: what an app asks a device decides what it
        // expects back.
        let command = if request != 0 { "" } else { " command" };
        let line = if self.writes_logged < WRITES_LOGGED {
            self.writes_logged += 1;
            format!(
                "att {:012X}: write{command} {} ({} bytes) {}",
                self.peers.peer,
                self.db.describe(handle),
                value.len(),
                hex(&value, 24)
            )
        } else {
            format!(
                "att {:012X}: write{command} {} ({} bytes)",
                self.peers.peer,
                self.db.describe(handle),
                value.len()
            )
        };
        device.log(&line);
        // Service and declaration attributes are read-only (and a service may have no
        // characteristic).
        if a.kind != Kind::Value && a.kind != Kind::Descriptor {
            return fail(self, device, ATT_WRITE_NOT_PERMITTED);
        }
        let ch = self.db.characteristic(&a);
        let value_handle = ch.value;
        if a.kind == Kind::Descriptor && ch.descriptors[a.descriptor].uuid == CCCD {
            let bits = if value.len() >= 2 {
                u16::from_le_bytes([value[0], value[1]])
            } else {
                0
            };
            let config = if bits & 0x2 != 0 {
                Cccd::Indicate
            } else if bits & 0x1 != 0 {
                Cccd::Notify
            } else {
                Cccd::None
            };
            // The handler first: a device may answer the very moment its CCCD is written, and a
            // value that arrives before the handler is lost.
            let (was_subscribed, was_indicate) = (ch.subscribed, ch.indicate);
            if bits != 0 {
                self.subscribe(device, &a, true, bits & 0x2 != 0);
            }
            if let Err(e) = gatt(device.write_cccd(value_handle, config))? {
                self.subscribe(device, &a, was_subscribed, was_indicate);
                return fail(self, device, e.att_code(false));
            }
            if bits == 0 {
                self.subscribe(device, &a, false, false);
            }
            let mode = match config {
                Cccd::Indicate => "indications",
                Cccd::Notify => "notifications",
                Cccd::None => "no notifications",
            };
            device.log(&format!(
                "att {:012X}: {mode} on {}",
                self.peers.peer,
                self.db.describe(handle)
            ));
        } else if a.kind == Kind::Value {
            if let Err(e) = gatt(device.write_value(value_handle, &value, request != 0))? {
                return fail(self, device, e.att_code(false));
            }
        } else if let Err(e) = gatt(device.write_descriptor(handle, &value))? {
            return fail(self, device, e.att_code(false));
        }
        if request == ATT_WRITE_REQ {
            self.reply(vec![ATT_WRITE_RSP]);
        }
        Ok(true)
    }

    fn subscribe(&mut self, device: &mut dyn LeDevice, a: &crate::gatt::Attribute, on: bool, indicate: bool) {
        let ch = &mut self.db.services[a.service].characteristics[a.characteristic];
        if ch.subscribed && (!on || ch.indicate != indicate) {
            // Off, or the other mode.
            device.watch(ch.value, false);
            ch.subscribed = false;
        }
        if on && !ch.subscribed {
            device.watch(ch.value, true);
            ch.indicate = indicate;
            ch.subscribed = true;
            let handle = ch.value;
            match self.values_logged.iter_mut().find(|e| e.0 == handle) {
                Some(entry) => entry.1 = 0,
                None => self.values_logged.push((handle, 0)),
            }
        }
    }

    // --- LE signaling ------------------------------------------------------------------------

    fn signaling(&mut self, pdu: &[u8], device: &mut dyn LeDevice) {
        if pdu.len() < 4 {
            return;
        }
        let (code, id) = (pdu[0], pdu[1]);
        if matches!(code, 0x01 | 0x13 | 0x15 | 0x18) {
            return; // reject, responses
        }
        // An app's own L2CAP channel (BluetoothDevice.createL2capChannel) asks here: LE credit
        // based (0x14) or enhanced credit based (0x17) connection, SPSM first. Not bridged yet.
        let spsm = if pdu.len() >= 6 {
            u16::from_le_bytes([pdu[4], pdu[5]])
        } else {
            0
        };
        let peer = self.peers.peer;
        if code == 0x14 || code == 0x17 {
            device.log(&format!(
                "l2cap {peer:012X}: Android opens an LE channel to SPSM 0x{spsm:04X}, not bridged"
            ));
        } else {
            device.log(&format!("l2cap {peer:012X}: LE signaling 0x{code:02X} not understood"));
        }
        self.send(CID_LE_SIGNALING, vec![0x01, id, 2, 0, 0, 0]); // command not understood
    }

    // --- Pairing: real in Windows, LE legacy "Just Works" towards Android --------------------

    fn smp_fail(&mut self, reason: u8) {
        self.pairing = false;
        self.keys_to_send = false;
        self.send(CID_SMP, vec![SMP_PAIRING_FAILED, reason]);
    }

    fn confirm(&self, random: &Block) -> Block {
        let p = &self.peers;
        c1(
            &[0; 16],
            random,
            &self.preq,
            &self.pres,
            u8::from(p.own_random),
            p.own,
            u8::from(p.peer_random),
            p.peer,
        )
    }

    fn smp(&mut self, pdu: &[u8], device: &mut dyn LeDevice, rng: &mut dyn Rng) -> Result<(), Abort> {
        let Some(&code) = pdu.first() else { return Ok(()) };
        match code {
            SMP_PAIRING_REQUEST => {
                if pdu.len() < 7 {
                    self.smp_fail(0x0A); // invalid parameters
                    return Ok(());
                }
                if !device.pair_with_windows() {
                    self.smp_fail(0x08); // unspecified reason
                    return Ok(());
                }
                self.preq.copy_from_slice(&pdu[..7]);
                // No input/output, no OOB, bonding as requested (no MITM, no Secure Connections),
                // 16-octet keys; the device's side distributes its encryption key, nothing is
                // asked of Android.
                self.pres = [
                    SMP_PAIRING_RESPONSE,
                    0x03,
                    0x00,
                    pdu[3] & 0x01,
                    0x10,
                    0x00,
                    pdu[6] & 0x01,
                ];
                self.keys_to_send = self.pres[6] & 0x01 != 0;
                self.pairing = true;
                self.send(CID_SMP, self.pres.to_vec());
            }
            SMP_PAIRING_CONFIRM => {
                if !self.pairing || pdu.len() < 17 {
                    self.smp_fail(0x08);
                    return Ok(());
                }
                self.mconfirm.copy_from_slice(&pdu[1..17]);
                rng.fill(&mut self.srand)?;
                let sconfirm = self.confirm(&self.srand);
                self.send(
                    CID_SMP,
                    build(|w| {
                        w.u8(SMP_PAIRING_CONFIRM).raw(&sconfirm);
                    }),
                );
            }
            SMP_PAIRING_RANDOM => {
                if !self.pairing || pdu.len() < 17 {
                    self.smp_fail(0x08);
                    return Ok(());
                }
                let mrand: Block = pdu[1..17].try_into().map_err(|_| Abort::Invalid)?;
                if self.confirm(&mrand) != self.mconfirm {
                    self.smp_fail(0x04); // confirm value failed
                    return Ok(());
                }
                // Android now encrypts with the STK s1(TK, Srand, Mrand); the keys follow once it
                // has.
                self.send(
                    CID_SMP,
                    build(|w| {
                        w.u8(SMP_PAIRING_RANDOM).raw(&self.srand);
                    }),
                );
            }
            SMP_PAIRING_FAILED => {
                self.pairing = false;
                self.keys_to_send = false;
            }
            _ => {} // Android's own keys: nothing to keep
        }
        Ok(())
    }

    /// After LE Start Encryption: the long-term key that Android stores in its bond.
    fn distribute_keys(&mut self, device: &mut dyn LeDevice, rng: &mut dyn Rng) -> Result<(), Abort> {
        if !self.keys_to_send {
            return Ok(());
        }
        self.keys_to_send = false;
        self.pairing = false;
        let mut ltk = [0u8; 16];
        rng.fill(&mut ltk)?;
        let mut master_id = [0u8; 10]; // EDIV (2) and Rand (8)
        rng.fill(&mut master_id)?;
        self.send(
            CID_SMP,
            build(|w| {
                w.u8(SMP_ENCRYPTION_INFORMATION).raw(&ltk);
            }),
        );
        self.send(
            CID_SMP,
            build(|w| {
                w.u8(SMP_MASTER_IDENTIFICATION).raw(&master_id);
            }),
        );
        device.log(&format!("smp {:012X}: bonded with Android", self.peers.peer));
        Ok(())
    }
}
