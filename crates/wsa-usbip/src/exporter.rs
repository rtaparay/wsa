// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host end of one WSUB stream: `Session` from `legacy/src/usb/Exporter.cpp` without
//! sockets, overlapped I/O, HID, COM or WinUSB calls.
//!
//! The driver (platform layer) owns the stream and the device handle:
//!
//! 1. create the [`Exporter`]; it queues the WSU1 preface in [`Exporter::output`];
//! 2. write every output byte before reading more input (the C++ blocks on each send, with
//!    [`crate::wsu1::SEND_TIMEOUT`]); the exporter never bounds its output buffer itself;
//! 3. feed received bytes to [`Exporter::receive`] and device completions to
//!    [`Exporter::complete`]. Device operations are started synchronously through
//!    [`UsbDevice`] while those calls run;
//! 4. enforce [`crate::wsu1::HOST_ACK_TIMEOUT`] for the acknowledgement and
//!    [`crate::wsu1::ANNOUNCE_TIMEOUT`] until [`Exporter::is_announced`];
//! 5. on stream loss, removal, stop or any `Err`, the session is over: [`Exporter::close`]
//!    (also run on drop) cancels every outstanding device operation.
//!
//! Unlink reaps the targeted operation before RET_UNLINK; no RET_SUBMIT is ever sent for
//! that URB afterwards.

use crate::descriptors::{CDC_CONFIG, HID_CONFIG, HID_REPORT, RawDevice, hid_class_descriptor};
use crate::wire::{
    self, Command, Direction, HEADER_LEN, HeaderError, MAX_PENDING, RET_SUBMIT, RET_UNLINK, SetupPacket, Submit, status,
};
use crate::wsu1::{self, ACK_READY, Speed};

/// What a [`Transfer`] goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The FIDO HID collection: one 65-byte report with a leading zero report ID, as
    /// HIDClass expects (ReadFile/WriteFile on the HID handle).
    Hid,
    /// The COM port's byte stream (ReadFile/WriteFile on the serial handle).
    Serial,
    /// A WinUSB pipe: `WinUsb_ReadPipe`/`WinUsb_WritePipe` on the interface's handle.
    Pipe {
        /// `bInterfaceNumber` whose WinUSB handle owns the pipe.
        interface: u8,
        /// Endpoint address including the 0x80 IN bit.
        endpoint: u8,
    },
    /// `WinUsb_ControlTransfer` on the interface's handle.
    Control {
        /// `bInterfaceNumber` whose WinUSB handle receives the request.
        interface: u8,
        /// The guest's setup packet, unchanged.
        setup: SetupPacket,
    },
}

/// One device operation to start asynchronously.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    /// USB/IP sequence number; the completion must name it.
    pub seq: u32,
    /// Device operation target.
    pub target: Target,
    /// Direction of the data stage.
    pub direction: Direction,
    /// Buffer size: bytes to read for IN; equal to `data.len()` for OUT.
    pub length: usize,
    /// Bytes to write for OUT (for [`Target::Hid`] already prefixed with the zero report ID);
    /// empty for IN.
    pub data: Vec<u8>,
}

/// The device refused to start a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// Any failure other than removal: the URB stalls and the session goes on.
    Failed,
    /// `ERROR_DEVICE_NOT_CONNECTED` or `ERROR_INVALID_HANDLE`: the session ends.
    Gone,
}

/// The result of a started [`Transfer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Completion {
    /// An IN transfer finished with these bytes (at most [`Transfer::length`]).
    Read(Vec<u8>),
    /// An OUT transfer finished after writing this many bytes.
    Written(usize),
    /// The operation failed. A WinUSB transfer stalls; a HID or serial failure ends the session.
    Failed,
    /// The device is gone (`ERROR_DEVICE_NOT_CONNECTED` / `ERROR_INVALID_HANDLE`).
    Gone,
}

/// CDC line coding, in the CDC (and DCB) encoding of each field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineCoding {
    /// `dwDTERate`.
    pub baud: u32,
    /// `bCharFormat` / `DCB::StopBits`: 0 = 1, 1 = 1.5, 2 = 2 stop bits.
    pub stop_bits: u8,
    /// `bParityType` / `DCB::Parity`: 0 none, 1 odd, 2 even, 3 mark, 4 space.
    pub parity: u8,
    /// `bDataBits` / `DCB::ByteSize`.
    pub data_bits: u8,
}

/// Modem lines reported once in the CDC SERIAL_STATE notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModemStatus {
    /// `MS_RLSD_ON` (bRxCarrier).
    pub dcd: bool,
    /// `MS_DSR_ON` (bTxCarrier).
    pub dsr: bool,
}

/// The device side of an exported interface. Only the methods its backend uses are called;
/// the defaults refuse.
pub trait UsbDevice {
    /// Starts `transfer` asynchronously. Its result comes back through
    /// [`Exporter::complete`] unless it is cancelled first.
    fn submit(&mut self, transfer: Transfer) -> Result<(), SubmitError>;

    /// Cancels the outstanding transfer `seq` and waits until it is reaped (`CancelIoEx` plus
    /// a blocking `GetOverlappedResult`). Its completion must not be reported afterwards.
    fn cancel(&mut self, seq: u32);

    /// Serial: the COM port's current line coding (`GetCommState`).
    fn line_coding(&mut self) -> Option<LineCoding> {
        None
    }

    /// Serial: applies the coding (`GetCommState`, then `SetCommState` with binary mode, no
    /// flow control, parity checking on unless parity is none). `false` stalls the request.
    fn set_line_coding(&mut self, coding: LineCoding) -> bool {
        let _ = coding;
        false
    }

    /// Serial: DTR and RTS (`GetCommState`, `SetCommState`, then `EscapeCommFunction` for
    /// each line). `false` stalls the request.
    fn set_control_lines(&mut self, dtr: bool, rts: bool) -> bool {
        let _ = (dtr, rts);
        false
    }

    /// Serial: `SetCommBreak` / `ClearCommBreak`.
    fn set_break(&mut self, on: bool) -> bool {
        let _ = on;
        false
    }

    /// Serial: `GetCommModemStatus`; a failure reports both lines off.
    fn modem_status(&mut self) -> ModemStatus {
        ModemStatus::default()
    }

    /// WinUSB: `WinUsb_SetCurrentAlternateSetting` on the interface (already validated).
    fn set_alternate(&mut self, interface: u8, alternate: u8) -> bool {
        let _ = (interface, alternate);
        false
    }

    /// WinUSB: `WinUsb_ResetPipe` on the interface that owns `endpoint`.
    fn reset_pipe(&mut self, interface: u8, endpoint: u8) -> bool {
        let _ = (interface, endpoint);
        false
    }
}

/// Which backend exports the interface.
#[derive(Clone, Debug)]
pub enum Backend {
    /// FIDO HID with the synthesized descriptors.
    Fido,
    /// A COM port behind a synthesized CDC-ACM function.
    Serial,
    /// A real WinUSB function with its own descriptors.
    WinUsb(RawDevice),
}

/// Identity used by the synthesized descriptors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Vendor ID.
    pub vid: u16,
    /// Product ID.
    pub pid: u16,
    /// Friendly name, used as the product string when the product is empty.
    pub name: String,
    /// Manufacturer string (string index 1).
    pub manufacturer: String,
    /// Product string (string index 2).
    pub product: String,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    /// The guest's acknowledgement byte was not [`ACK_READY`].
    Refused(u8),
    /// A header failed validation.
    Header(HeaderError),
    /// A SUBMIT reused the sequence number of an outstanding URB.
    DuplicateSeq(u32),
    /// The device is gone.
    DeviceGone,
    /// A HID or serial transfer failed.
    DeviceFailed,
    /// A completion did not match its transfer (direction, size or report ID).
    BadCompletion(u32),
    /// The driver closed the session (stream loss, removal, stop).
    Closed,
}

impl core::fmt::Display for Close {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Close::Refused(b) => write!(f, "guest refused the stream ({b})"),
            Close::Header(e) => write!(f, "invalid USB/IP header: {e}"),
            Close::DuplicateSeq(s) => write!(f, "duplicate sequence number {s}"),
            Close::DeviceGone => f.write_str("device removed"),
            Close::DeviceFailed => f.write_str("device I/O failed"),
            Close::BadCompletion(s) => write!(f, "invalid completion for {s}"),
            Close::Closed => f.write_str("session closed"),
        }
    }
}

impl std::error::Error for Close {}

#[derive(Debug)]
struct Pending {
    seq: u32,
    input: bool,
    length: usize,
    raw: bool,
}

#[derive(Debug)]
enum Phase {
    Ack,
    Header,
    Payload(Submit),
    Closed(Close),
}

/// Size of a HID report on Windows: report ID plus 64 bytes.
const HID_IO: usize = 65;

/// One exported interface on one stream.
#[derive(Debug)]
pub struct Exporter<D: UsbDevice> {
    device: D,
    backend: Backend,
    info: DeviceInfo,
    phase: Phase,
    header: [u8; HEADER_LEN],
    filled: usize,
    payload: Vec<u8>,
    pending: Vec<Pending>,
    output: Vec<u8>,
    announced: bool,
    ready: bool,
    configured: bool,
    serial_state_sent: bool,
    notification: Option<u32>, // one waiting CDC SERIAL_STATE interrupt, no device read
}

impl<D: UsbDevice> Exporter<D> {
    /// Starts a session and queues the WSU1 preface (full speed unless the WinUSB device
    /// reports otherwise).
    pub fn new(device: D, backend: Backend, info: DeviceInfo) -> Self {
        let speed = match &backend {
            Backend::WinUsb(raw) => raw.speed(),
            _ => Speed::Full,
        };
        Self {
            device,
            backend,
            info,
            phase: Phase::Ack,
            header: [0; HEADER_LEN],
            filled: 0,
            payload: Vec::new(),
            pending: Vec::new(),
            output: wsu1::encode_preface(speed).to_vec(),
            announced: false,
            ready: false,
            configured: false,
            serial_state_sent: false,
            notification: None,
        }
    }

    /// Bytes waiting to be sent to the guest.
    pub fn output(&self) -> &[u8] {
        &self.output
    }

    /// Takes all bytes waiting to be sent.
    pub fn take_output(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.output)
    }

    /// `true` once, after the guest first selected the configuration (the C++ `ready`
    /// callback): the device is connected from the kernel's point of view.
    pub fn take_ready(&mut self) -> bool {
        core::mem::take(&mut self.ready)
    }

    /// Whether the guest has ever selected the configuration. `Serve` returns this.
    pub fn is_announced(&self) -> bool {
        self.announced
    }

    /// Whether a configuration is currently selected.
    pub fn is_configured(&self) -> bool {
        self.configured
    }

    /// Number of outstanding device operations.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Sequence numbers of the outstanding device operations, oldest first.
    pub fn pending_seqs(&self) -> impl Iterator<Item = u32> + '_ {
        self.pending.iter().map(|p| p.seq)
    }

    /// Why the session ended, if it has.
    pub fn closed(&self) -> Option<Close> {
        match self.phase {
            Phase::Closed(reason) => Some(reason),
            _ => None,
        }
    }

    /// The device.
    pub fn device(&self) -> &D {
        &self.device
    }

    /// The device, mutably (for the driver's own bookkeeping).
    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    /// Ends the session and cancels every outstanding device operation.
    pub fn close(&mut self) {
        self.end(Close::Closed);
    }

    fn end(&mut self, reason: Close) {
        if matches!(self.phase, Phase::Closed(_)) {
            return;
        }
        self.phase = Phase::Closed(reason);
        self.notification = None;
        for p in core::mem::take(&mut self.pending) {
            self.device.cancel(p.seq);
        }
    }

    fn fail<T>(&mut self, reason: Close) -> Result<T, Close> {
        self.end(reason);
        Err(reason)
    }

    /// Consumes bytes from the guest. A partial header or payload is kept for the next call
    /// and never blocks completions, cancellation or close.
    pub fn receive(&mut self, mut input: &[u8]) -> Result<(), Close> {
        while !input.is_empty() {
            match self.phase {
                Phase::Closed(reason) => return Err(reason),
                Phase::Ack => {
                    let ack = input[0];
                    input = &input[1..];
                    if ack != ACK_READY {
                        return self.fail(Close::Refused(ack));
                    }
                    self.phase = Phase::Header;
                }
                Phase::Header => {
                    let n = input.len().min(HEADER_LEN - self.filled);
                    self.header[self.filled..self.filled + n].copy_from_slice(&input[..n]);
                    self.filled += n;
                    input = &input[n..];
                    if self.filled < HEADER_LEN {
                        continue;
                    }
                    self.filled = 0;
                    match wire::parse_header(&self.header) {
                        Err(e) => return self.fail(Close::Header(e)),
                        Ok(Command::Submit(s)) if s.has_payload() => {
                            self.payload.clear();
                            self.payload.reserve_exact(s.length as usize);
                            self.phase = Phase::Payload(s);
                        }
                        Ok(command) => self.handle(command, &[])?,
                    }
                }
                Phase::Payload(submit) => {
                    let n = input.len().min(submit.length as usize - self.payload.len());
                    self.payload.extend_from_slice(&input[..n]);
                    input = &input[n..];
                    if self.payload.len() < submit.length as usize {
                        continue;
                    }
                    self.phase = Phase::Header;
                    let payload = core::mem::take(&mut self.payload);
                    self.handle(Command::Submit(submit), &payload)?;
                }
            }
        }
        match self.phase {
            Phase::Closed(reason) => Err(reason),
            _ => Ok(()),
        }
    }

    /// Reports the result of transfer `seq`. A completion for a sequence number that is not
    /// outstanding (already unlinked or cancelled) is ignored.
    pub fn complete(&mut self, seq: u32, completion: Completion) -> Result<(), Close> {
        if let Phase::Closed(reason) = self.phase {
            return Err(reason);
        }
        let Some(index) = self.pending.iter().position(|p| p.seq == seq) else {
            return Ok(());
        };
        let p = self.pending.remove(index);
        let hid = matches!(self.backend, Backend::Fido);
        match completion {
            Completion::Gone => self.fail(Close::DeviceGone),
            Completion::Failed if p.raw => {
                self.reply(seq, status::STALL, &[], 0);
                Ok(())
            }
            Completion::Failed => self.fail(Close::DeviceFailed),
            Completion::Read(data) => {
                if !p.input || data.len() > p.length || (hid && (data.len() != HID_IO || data[0] != 0)) {
                    return self.fail(Close::BadCompletion(seq));
                }
                self.reply(seq, 0, &data[usize::from(hid)..], 0);
                Ok(())
            }
            Completion::Written(n) => {
                if p.input || n > p.length || (hid && n != HID_IO) {
                    return self.fail(Close::BadCompletion(seq));
                }
                self.reply(seq, 0, &[], (n - usize::from(hid)) as u32);
                Ok(())
            }
        }
    }

    fn reply(&mut self, seq: u32, status: i32, data: &[u8], written: u32) {
        let header = wire::encode_reply(RET_SUBMIT, seq, status, written + data.len() as u32);
        self.output.extend_from_slice(&header);
        self.output.extend_from_slice(data);
    }

    /// Replies with at most `size` bytes of `data`.
    fn get(&mut self, seq: u32, size: u32, data: &[u8]) {
        let n = data.len().min(size as usize);
        self.reply(seq, 0, &data[..n], 0);
    }

    fn stall(&mut self, seq: u32) {
        self.reply(seq, status::STALL, &[], 0);
    }

    fn handle(&mut self, command: Command, payload: &[u8]) -> Result<(), Close> {
        let s = match command {
            Command::Unlink { seq, target } => {
                let interrupt = self.notification == Some(target);
                if interrupt {
                    self.notification = None;
                }
                let found = match self.pending.iter().position(|p| p.seq == target) {
                    Some(index) => {
                        self.pending.remove(index);
                        self.device.cancel(target);
                        true
                    }
                    None => interrupt,
                };
                let header = wire::encode_reply(RET_UNLINK, seq, if found { status::UNLINKED } else { 0 }, 0);
                self.output.extend_from_slice(&header);
                return Ok(());
            }
            Command::Submit(s) => s,
        };
        if self.notification == Some(s.seq) || self.pending.iter().any(|p| p.seq == s.seq) {
            return self.fail(Close::DuplicateSeq(s.seq));
        }
        if s.endpoint == 0 {
            return self.control(&s, payload);
        }
        if !self.configured {
            self.stall(s.seq);
            return Ok(());
        }
        let input = s.direction.is_in();
        if let Backend::WinUsb(raw) = &self.backend {
            let endpoint = s.endpoint | if input { 0x80 } else { 0 };
            return match raw.pipe(endpoint) {
                Some(interface) => self.start(&s, payload, Target::Pipe { interface, endpoint }),
                None => {
                    self.stall(s.seq);
                    Ok(())
                }
            };
        }
        let hid = matches!(self.backend, Backend::Fido);
        if !hid && s.endpoint == 3 && input && s.length >= 10 && self.notification.is_none() {
            if !self.serial_state_sent {
                // Report the actual modem status once. Leave further interrupts pending until unlink.
                let modem = self.device.modem_status();
                let state = [
                    0xa1,
                    0x20,
                    0,
                    0,
                    0,
                    0,
                    2,
                    0,
                    u8::from(modem.dcd) | (u8::from(modem.dsr) << 1),
                    0,
                ];
                self.serial_state_sent = true;
                self.reply(s.seq, 0, &state, 0);
            } else {
                self.notification = Some(s.seq);
            }
            return Ok(());
        }
        let refused = if hid {
            s.endpoint != 1 || if input { s.length < 64 } else { s.length != 64 }
        } else {
            s.endpoint != 2
        };
        if refused {
            self.stall(s.seq);
            return Ok(());
        }
        if s.length == 0 {
            self.reply(s.seq, 0, &[], 0);
            return Ok(());
        }
        self.start(&s, payload, if hid { Target::Hid } else { Target::Serial })
    }

    fn start(&mut self, s: &Submit, payload: &[u8], target: Target) -> Result<(), Close> {
        if self.pending.len() >= MAX_PENDING {
            self.reply(s.seq, status::NO_SPACE, &[], 0);
            return Ok(());
        }
        let input = s.direction.is_in();
        let hid = target == Target::Hid;
        let length = if hid { HID_IO } else { s.length as usize };
        let data = if input {
            Vec::new()
        } else if hid {
            let mut report = vec![0u8; HID_IO];
            report[1..=payload.len()].copy_from_slice(payload);
            report
        } else {
            payload.to_vec()
        };
        let raw = matches!(target, Target::Pipe { .. } | Target::Control { .. });
        let transfer = Transfer {
            seq: s.seq,
            target,
            direction: s.direction,
            length,
            data,
        };
        match self.device.submit(transfer) {
            Ok(()) => {
                self.pending.push(Pending {
                    seq: s.seq,
                    input,
                    length,
                    raw,
                });
                Ok(())
            }
            Err(SubmitError::Gone) => self.fail(Close::DeviceGone),
            Err(SubmitError::Failed) => {
                self.stall(s.seq);
                Ok(())
            }
        }
    }

    fn configure(&mut self, seq: u32, active: bool) {
        self.reply(seq, 0, &[], 0);
        self.configured = active;
        if active && !self.announced {
            self.announced = true;
            self.ready = true;
        }
    }

    fn control(&mut self, s: &Submit, payload: &[u8]) -> Result<(), Close> {
        let size = s.length;
        let setup = s.setup;
        if u32::from(setup.length) != size || (size != 0 && setup.is_in() != s.direction.is_in()) {
            self.stall(s.seq);
            return Ok(());
        }
        if matches!(self.backend, Backend::WinUsb(_)) {
            return self.raw_control(s, payload);
        }
        let seq = s.seq;
        let (kind, request, value, index) = (setup.request_type, setup.request, setup.value, setup.index);
        let hid = matches!(self.backend, Backend::Fido);
        let product = if self.info.product.is_empty() {
            &self.info.name
        } else {
            &self.info.product
        };
        if request == 6 && kind == 0x80 && value == 0x100 {
            let [v0, v1] = self.info.vid.to_le_bytes();
            let [p0, p1] = self.info.pid.to_le_bytes();
            let desc = [
                18,
                1,
                0,
                2,
                if hid { 0 } else { 2 },
                0,
                0,
                64,
                v0,
                v1,
                p0,
                p1,
                0,
                1,
                u8::from(!self.info.manufacturer.is_empty()),
                if product.is_empty() { 0 } else { 2 },
                0,
                1,
            ];
            self.get(seq, size, &desc);
            return Ok(());
        }
        if request == 6 && kind == 0x80 && value == 0x200 {
            self.get(seq, size, if hid { &HID_CONFIG } else { &CDC_CONFIG });
            return Ok(());
        }
        if request == 6 && kind == 0x80 && value >> 8 == 3 {
            if value == 0x0300 {
                self.get(seq, size, &[4, 3, 0x09, 0x04]);
                return Ok(());
            }
            if value == 0x0301 || value == 0x0302 {
                let text = if value == 0x0301 {
                    &self.info.manufacturer
                } else {
                    product
                };
                if text.is_empty() {
                    self.stall(seq);
                    return Ok(());
                }
                let units: Vec<u16> = text.encode_utf16().take(126).collect();
                let mut desc = Vec::with_capacity(2 + 2 * units.len());
                desc.extend_from_slice(&[(2 + 2 * units.len()) as u8, 3]);
                for unit in units {
                    desc.extend_from_slice(&unit.to_le_bytes());
                }
                self.get(seq, size, &desc);
                return Ok(());
            }
        }
        if request == 6 && kind == 0x81 && hid && index == 0 {
            if value == 0x2200 {
                self.get(seq, size, &HID_REPORT);
                return Ok(());
            }
            if value == 0x2100 {
                self.get(seq, size, hid_class_descriptor());
                return Ok(());
            }
        }
        if kind == 0 && request == 9 && value <= 1 && size == 0 {
            // SET_CONFIGURATION
            if self.pending.is_empty() {
                self.configure(seq, value == 1);
            } else {
                self.reply(seq, status::BUSY, &[], 0);
            }
            return Ok(());
        }
        if kind == 0x80 && request == 8 {
            self.get(seq, size, &[u8::from(self.configured)]);
            return Ok(());
        }
        if (0x80..=0x82).contains(&kind) && request == 0 {
            self.get(seq, size, &[0, 0]); // GET_STATUS
            return Ok(());
        }
        if kind == 0x81 && request == 10 {
            self.get(seq, size, &[0]); // GET_INTERFACE
            return Ok(());
        }
        if size == 0
            && ((kind == 1 && request == 11 && value == 0)
                || (kind == 2 && request == 1 && value == 0)
                || (kind == 0 && request == 5)
                || (hid && kind == 0x21 && request == 10))
        {
            self.reply(seq, 0, &[], 0);
            return Ok(());
        }
        if !hid && index == 0 {
            if kind == 0xa1
                && request == 0x21
                && let Some(c) = self.device.line_coding()
            {
                let [b0, b1, b2, b3] = c.baud.to_le_bytes();
                self.get(seq, size, &[b0, b1, b2, b3, c.stop_bits, c.parity, c.data_bits]);
                return Ok(());
            }
            if kind == 0x21 && request == 0x20 && payload.len() == 7 {
                let coding = LineCoding {
                    baud: u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]),
                    stop_bits: payload[4],
                    parity: payload[5],
                    data_bits: payload[6],
                };
                if self.device.set_line_coding(coding) {
                    self.reply(seq, 0, &[], 7);
                    return Ok(());
                }
            }
            if kind == 0x21
                && request == 0x22
                && size == 0
                && value <= 3
                && self.device.set_control_lines(value & 1 != 0, value & 2 != 0)
            {
                self.reply(seq, 0, &[], 0);
                return Ok(());
            }
            if kind == 0x21 && request == 0x23 && size == 0 {
                // CDC SEND_BREAK
                if (value == 0xffff && self.device.set_break(true)) || (value == 0 && self.device.set_break(false)) {
                    self.reply(seq, 0, &[], 0);
                    return Ok(());
                }
            }
        }
        self.stall(seq);
        Ok(())
    }

    fn raw(&self) -> &RawDevice {
        match &self.backend {
            Backend::WinUsb(raw) => raw,
            _ => unreachable!("raw() is only called for WinUSB"),
        }
    }

    fn raw_control(&mut self, s: &Submit, payload: &[u8]) -> Result<(), Close> {
        let (seq, size, setup) = (s.seq, s.length, s.setup);
        let configuration = self.raw().configuration();
        if setup.request_type == 0x80 && setup.request == 6 {
            let desc = match setup.value {
                0x0100 => Some(self.raw().descriptor().to_vec()),
                0x0200 => Some(self.raw().config_descriptor().to_vec()),
                _ => None,
            };
            if let Some(desc) = desc {
                self.get(seq, size, &desc);
                return Ok(());
            }
        }
        if setup.request_type == 0 && size == 0 {
            if setup.request == 5 && setup.value <= 127 && setup.index == 0 {
                self.reply(seq, 0, &[], 0); // virtual address only
                return Ok(());
            }
            if setup.request == 9 && setup.index == 0 && (setup.value == 0 || setup.value == u16::from(configuration)) {
                // WinUSB owns the hardware's first configuration. Do not send a bus reset.
                if self.pending.is_empty() {
                    self.configure(seq, setup.value != 0);
                } else {
                    self.reply(seq, status::BUSY, &[], 0);
                }
                return Ok(());
            }
        }
        if setup.request_type == 0x80 && setup.request == 8 {
            let value = if self.configured { configuration } else { 0 };
            self.get(seq, size, &[value]);
            return Ok(());
        }
        if setup.request_type == 1 && setup.request == 11 && size == 0 {
            let mut ok = self.configured && setup.value <= 255 && setup.index <= 255 && self.pending.is_empty();
            if ok && let Backend::WinUsb(raw) = &mut self.backend {
                let device = &mut self.device;
                ok = raw.set_alternate(setup.index as u8, setup.value as u8, |i, a| device.set_alternate(i, a));
            }
            self.reply(seq, if ok { 0 } else { status::STALL }, &[], 0);
            return Ok(());
        }
        if setup.request_type == 2 && setup.request == 1 && size == 0 && setup.value == 0 && setup.index <= 255 {
            let endpoint = setup.index as u8;
            let ok = match self.raw().pipe(endpoint) {
                Some(interface) => self.device.reset_pipe(interface, endpoint),
                None => false,
            };
            self.reply(seq, if ok { 0 } else { status::STALL }, &[], 0);
            return Ok(());
        }
        // The guest may use vendor/class control requests, but never changes its own device's
        // physical address, configuration or interface through an unhandled standard request.
        if setup.request_type & 0x60 == 0 && matches!(setup.request, 5 | 9 | 11) {
            self.stall(seq);
            return Ok(());
        }
        match self.raw().control_target(setup) {
            Some(interface) => self.start(s, payload, Target::Control { interface, setup }),
            None => {
                self.stall(seq);
                Ok(())
            }
        }
    }
}

impl<D: UsbDevice> Drop for Exporter<D> {
    /// Outstanding device I/O never outlives the session.
    fn drop(&mut self) {
        self.end(Close::Closed);
    }
}
