// WSA-Next © 2026 Marek Wesołowski - wesmar
//! RFCOMM (Bluetooth RFCOMM 1.2 over TS 07.10) as the remote device's side of one session,
//! ported from `legacy/src/bluetooth/Rfcomm.{h,cpp}`: Android's stack is the initiator, the
//! bridge answers for the device. Each data link connection (DLC, one per server channel) is
//! carried by the platform (a Windows RFCOMM socket to the real device); [`Session`] keeps the
//! multiplexer - frames, FCS, parameter negotiation, modem status and credit-based flow control -
//! between Android and those sockets.
//!
//! Sans-IO: where the C++ `Write` blocked its socket reader thread until Android's credits
//! allowed each frame, [`Session::write`] queues the data and sends what the credits allow; the
//! rest goes out as credits arrive. [`Session::pending`] tells the platform how much is still
//! queued (the C++ reader read its next chunk only after the previous one was sent). The C++
//! callbacks became [`SessionEvent`]s, collected with [`Session::take_events`].

use std::collections::{BTreeMap, VecDeque};

// Frame types (control field without the P/F bit) and the P/F bit.
pub const SABM: u8 = 0x2F;
pub const UA: u8 = 0x63;
pub const DM: u8 = 0x0F;
pub const DISC: u8 = 0x43;
pub const UIH: u8 = 0xEF;
pub const PF: u8 = 0x10;

// Multiplexer control message types (the type byte without EA and C/R).
pub const MUX_PN: u8 = 0x20;
pub const MUX_PSC: u8 = 0x10;
pub const MUX_CLD: u8 = 0x30;
pub const MUX_TEST: u8 = 0x08;
pub const MUX_FCON: u8 = 0x28;
pub const MUX_FCOFF: u8 = 0x18;
pub const MUX_MSC: u8 = 0x38;
pub const MUX_NSC: u8 = 0x04;
pub const MUX_RPN: u8 = 0x24;
pub const MUX_RLS: u8 = 0x14;

/// Credit-based flow control: what Android may send before its first credits come back, the
/// window kept open afterwards and the level at which credits are returned.
pub const INITIAL_CREDITS: u8 = 7;
const WINDOW: u32 = 32;
const LOW_WATER: u32 = 8;
/// N1, the default frame size without parameter negotiation.
const DEFAULT_FRAME: usize = 127;
const MIN_FRAME: usize = 23;
/// The modem status the device side reports: ready to communicate, ready to receive, data valid.
const MODEM_SIGNALS: u8 = 0x8D;

const fn make_crc_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u8;
        let mut bit = 0;
        while bit < 8 {
            // x^8 + x^2 + x + 1, reflected
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xE0 } else { crc >> 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC_TABLE: [u8; 256] = make_crc_table();

/// TS 07.10 frame check sequence over `bytes` (address and control; for frames other than UIH,
/// the length field too).
#[must_use]
pub fn fcs(bytes: &[u8]) -> u8 {
    0xFF - bytes.iter().fold(0xFFu8, |fcs, &b| CRC_TABLE[usize::from(fcs ^ b)])
}

/// One parsed frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<'a> {
    pub dlci: u8,
    /// The C/R bit of the address field.
    pub command_response: bool,
    /// Control field without P/F.
    pub ty: u8,
    pub pf: bool,
    /// Address, control, length (what the FCS covers for non-UIH).
    pub header: &'a [u8],
    /// After the length field, FCS excluded (a UIH frame's credit byte included).
    pub body: &'a [u8],
    pub fcs_ok: bool,
}

/// Parses a frame; `None` when it is malformed (its length field not matching the bytes).
#[must_use]
pub fn parse_frame(pdu: &[u8]) -> Option<Frame<'_>> {
    if pdu.len() < 4 || pdu[0] & 0x01 == 0 {
        return None;
    }
    let ty = pdu[1] & !PF;
    let pf = pdu[1] & PF != 0;
    let mut header = 3;
    let mut length = usize::from(pdu[2] >> 1);
    if pdu[2] & 0x01 == 0 {
        if pdu.len() < 5 {
            return None;
        }
        length |= usize::from(pdu[3]) << 7;
        header = 4;
    }
    let body = &pdu[header..pdu.len() - 1];
    let uih = ty == UIH;
    // UIH frames may carry one credit byte besides the information field.
    if body.len() != length && !(uih && pf && body.len() == length + 1) {
        return None;
    }
    let covered = if uih { &pdu[..2] } else { &pdu[..header] };
    Some(Frame {
        dlci: pdu[0] >> 2,
        command_response: pdu[0] & 0x02 != 0,
        ty,
        pf,
        header: &pdu[..header],
        body,
        fcs_ok: fcs(covered) == pdu[pdu.len() - 1],
    })
}

fn address(dlci: u8, command_response: bool) -> u8 {
    (dlci << 2) | if command_response { 0x02 } else { 0x00 } | 0x01
}

fn push_length(out: &mut Vec<u8>, length: usize) {
    if length <= 127 {
        out.push(((length << 1) | 1) as u8);
    } else {
        out.push((length << 1) as u8);
        out.push((length >> 7) as u8);
    }
}

/// An encoded frame. `credits` (UIH only): the credit byte after the length, with P/F set. The
/// information field is at most 32767 bytes (the two-byte length).
#[must_use]
pub fn build_frame(dlci: u8, command_response: bool, ty: u8, pf: bool, info: &[u8], credits: Option<u8>) -> Vec<u8> {
    let info = &info[..info.len().min(0x7FFF)];
    let mut out = Vec::with_capacity(info.len() + 6);
    out.push(address(dlci, command_response));
    out.push(ty | if pf || credits.is_some() { PF } else { 0 });
    push_length(&mut out, info.len());
    let header = out.len();
    if let Some(c) = credits {
        out.push(c);
    }
    out.extend_from_slice(info);
    out.push(fcs(&out[..if ty == UIH { 2 } else { header }]));
    out
}

/// A multiplexer message (UIH on DLCI 0) from the responder: C/R 0 in the address, the message's
/// own C/R bit telling command (1) from response (0).
fn mux_frame(ty: u8, command: bool, value: &[u8]) -> Vec<u8> {
    let mut info = vec![(ty << 2) | if command { 0x02 } else { 0x00 } | 0x01];
    push_length(&mut info, value.len());
    info.extend_from_slice(value);
    build_frame(0, false, UIH, false, &info, None)
}

/// What the session asks of the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Connect the DLC to the device's server channel; answer with [`Session::opened`].
    Open { channel: u8, dlci: u8 },
    /// Data from Android for the device; report it written with [`Session::delivered`].
    Data { dlci: u8, data: Vec<u8> },
    /// Android closed the DLC (or the session).
    Closed { dlci: u8 },
}

#[derive(Debug, Clone)]
struct Dlc {
    frame_size: usize,
    credit_flow: bool,
    open: bool,
    opening: bool,
    /// Frames we may still send.
    tx_credits: u32,
    /// Frames Android may still send.
    rx_credits: u32,
    /// Delivered frames whose credits have not gone back yet.
    to_grant: u32,
    /// Data of each `write` not sent yet (and how much of its front has been).
    queued: VecDeque<(Vec<u8>, usize)>,
}

impl Default for Dlc {
    fn default() -> Self {
        Self {
            frame_size: DEFAULT_FRAME,
            credit_flow: false,
            open: false,
            opening: false,
            tx_credits: 0,
            rx_credits: 0,
            to_grant: 0,
            queued: VecDeque::new(),
        }
    }
}

/// The multiplexer of one RFCOMM L2CAP channel. See the module documentation.
#[derive(Debug)]
pub struct Session {
    max_frame: usize,
    /// DLCI 0 is up.
    started: bool,
    shut: bool,
    dlcs: BTreeMap<u8, Dlc>,
    output: Vec<Vec<u8>>,
    events: Vec<SessionEvent>,
}

impl Session {
    /// `max_frame`: the largest information field the L2CAP channel carries to Android.
    #[must_use]
    pub fn new(max_frame: usize) -> Self {
        Self {
            max_frame: max_frame.max(MIN_FRAME),
            started: false,
            shut: false,
            dlcs: BTreeMap::new(),
            output: Vec::new(),
            events: Vec::new(),
        }
    }

    /// RFCOMM frames for Android queued so far, oldest first.
    pub fn take_output(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.output)
    }

    /// What the platform has to do, oldest first.
    pub fn take_events(&mut self) -> Vec<SessionEvent> {
        core::mem::take(&mut self.events)
    }

    fn send(&mut self, pdu: Vec<u8>) {
        if !self.shut {
            self.output.push(pdu);
        }
    }

    /// Whether the DLC is open.
    #[must_use]
    pub fn is_open(&self, dlci: u8) -> bool {
        self.dlcs.get(&dlci).is_some_and(|d| d.open)
    }

    /// The negotiated frame size of a DLC.
    #[must_use]
    pub fn frame_size(&self, dlci: u8) -> Option<usize> {
        self.dlcs.get(&dlci).map(|d| d.frame_size)
    }

    /// Bytes written for the DLC and not sent yet (waiting for Android's credits).
    #[must_use]
    pub fn pending(&self, dlci: u8) -> usize {
        self.dlcs
            .get(&dlci)
            .map_or(0, |d| d.queued.iter().map(|(data, sent)| data.len() - sent).sum())
    }

    fn close_event(&mut self, dlci: u8, dlc: &Dlc) {
        if dlc.open || dlc.opening {
            self.events.push(SessionEvent::Closed { dlci });
        }
    }

    /// One RFCOMM frame from Android. A damaged frame is dropped, as on the air.
    pub fn on_pdu(&mut self, pdu: &[u8]) {
        let Some(frame) = parse_frame(pdu) else { return };
        if !frame.fcs_ok || self.shut {
            return;
        }
        let dlci = frame.dlci;
        match frame.ty {
            SABM => {
                if dlci == 0 {
                    self.started = true;
                    self.send(build_frame(0, true, UA, true, &[], None));
                } else if !self.started || dlci == 1 || dlci > 61 {
                    self.send(build_frame(dlci, true, DM, true, &[], None));
                } else {
                    let dlc = self.dlcs.entry(dlci).or_default(); // without negotiation: the defaults
                    if dlc.open {
                        self.send(build_frame(dlci, true, UA, true, &[], None));
                    } else if !dlc.opening {
                        dlc.opening = true;
                        self.events.push(SessionEvent::Open {
                            channel: dlci >> 1,
                            dlci,
                        });
                    }
                }
            }
            DISC => {
                self.send(build_frame(dlci, true, UA, frame.pf, &[], None));
                if dlci == 0 {
                    self.started = false;
                    for (d, dlc) in core::mem::take(&mut self.dlcs) {
                        self.close_event(d, &dlc);
                    }
                } else if let Some(dlc) = self.dlcs.remove(&dlci) {
                    self.close_event(dlci, &dlc);
                }
            }
            DM => {
                if let Some(dlc) = self.dlcs.remove(&dlci) {
                    self.close_event(dlci, &dlc);
                }
            }
            UA => {} // Android confirms our DISC: the DLC was removed when it was sent
            UIH => {
                if dlci == 0 {
                    self.mux(frame.body);
                    return;
                }
                let Some(dlc) = self.dlcs.get_mut(&dlci).filter(|d| d.open) else {
                    return;
                };
                let mut body = frame.body;
                let mut credited = false;
                if frame.pf && dlc.credit_flow && !body.is_empty() {
                    dlc.tx_credits += u32::from(body[0]);
                    body = &body[1..];
                    credited = true;
                }
                if !body.is_empty() {
                    dlc.rx_credits = dlc.rx_credits.saturating_sub(1);
                    self.events.push(SessionEvent::Data {
                        dlci,
                        data: body.to_vec(),
                    });
                }
                if credited {
                    self.flush(dlci);
                }
            }
            _ => {}
        }
    }

    fn mux(&mut self, info: &[u8]) {
        if info.len() < 2 {
            return;
        }
        let type_byte = info[0];
        let ty = type_byte >> 2;
        let command = type_byte & 0x02 != 0;
        let mut length = usize::from(info[1] >> 1);
        let mut header = 2;
        if info[1] & 0x01 == 0 {
            if info.len() < 3 {
                return;
            }
            length |= usize::from(info[2]) << 7;
            header = 3;
        }
        if info.len() < header + length {
            return;
        }
        let value = &info[header..header + length];
        if !command {
            return; // answers to our own messages (modem status): nothing to do
        }
        match ty {
            MUX_PN => {
                if value.len() < 8 {
                    return;
                }
                let dlci = value[0] & 0x3F;
                if dlci == 0 || dlci > 61 {
                    return;
                }
                let max_frame = self.max_frame;
                let dlc = self.dlcs.entry(dlci).or_default();
                let proposed = usize::from(u16::from_le_bytes([value[4], value[5]]));
                dlc.frame_size = (if proposed != 0 { proposed } else { DEFAULT_FRAME }).clamp(MIN_FRAME, max_frame);
                dlc.credit_flow = value[1] >> 4 == 0x0F;
                if dlc.credit_flow {
                    dlc.tx_credits = u32::from(value[7] & 0x07);
                    dlc.rx_credits = u32::from(INITIAL_CREDITS);
                }
                let [size_lo, size_hi] = (dlc.frame_size as u16).to_le_bytes();
                let answer = [
                    dlci,
                    if dlc.credit_flow { 0xE0 } else { 0x00 },
                    value[2],
                    0,
                    size_lo,
                    size_hi,
                    0,
                    if dlc.credit_flow { INITIAL_CREDITS } else { 0 },
                ];
                self.send(mux_frame(MUX_PN, false, &answer));
            }
            MUX_MSC | MUX_RLS | MUX_TEST => self.send(mux_frame(ty, false, value)),
            MUX_RPN => {
                if value.len() == 1 {
                    // A query: the default port settings (9600 baud, 8 data bits, no parity, 1
                    // stop bit).
                    let settings = [value[0], 0x03, 0x03, 0x00, 0x11, 0x13, 0x00, 0x00];
                    self.send(mux_frame(MUX_RPN, false, &settings));
                } else {
                    self.send(mux_frame(MUX_RPN, false, value)); // the settings are accepted
                }
            }
            MUX_FCON | MUX_FCOFF | MUX_PSC | MUX_CLD => self.send(mux_frame(ty, false, &[])),
            _ => self.send(mux_frame(MUX_NSC, false, &[type_byte])),
        }
    }

    /// The answer to [`SessionEvent::Open`]: the device's channel is connected (UA, modem
    /// status, credits) or not (DM). False when Android no longer waits for it (it closed the
    /// DLC meanwhile): drop the connection.
    pub fn opened(&mut self, dlci: u8, connected: bool) -> bool {
        if self.shut || !self.dlcs.get(&dlci).is_some_and(|d| d.opening) {
            return false;
        }
        if !connected {
            self.dlcs.remove(&dlci);
            self.send(build_frame(dlci, true, DM, true, &[], None));
            return true;
        }
        self.send(build_frame(dlci, true, UA, true, &[], None));
        self.send(mux_frame(MUX_MSC, true, &[(dlci << 2) | 0x03, MODEM_SIGNALS]));
        let Some(dlc) = self.dlcs.get_mut(&dlci) else {
            return false;
        };
        dlc.opening = false;
        dlc.open = true;
        if dlc.credit_flow && dlc.rx_credits < WINDOW {
            let more = (WINDOW - dlc.rx_credits) as u8;
            dlc.rx_credits += u32::from(more);
            self.send(build_frame(dlci, false, UIH, true, &[], Some(more)));
        }
        true
    }

    /// Data from the device to Android, split into frames of the DLC's size; what Android's
    /// credits do not allow yet waits for them. False when the DLC is not open (or the session
    /// is shut): nothing was taken.
    pub fn write(&mut self, dlci: u8, data: &[u8]) -> bool {
        if self.shut {
            return false;
        }
        let Some(dlc) = self.dlcs.get_mut(&dlci).filter(|d| d.open) else {
            return false;
        };
        if !data.is_empty() {
            dlc.queued.push_back((data.to_vec(), 0));
        }
        self.flush(dlci);
        true
    }

    fn flush(&mut self, dlci: u8) {
        let mut frames = Vec::new();
        if let Some(dlc) = self.dlcs.get_mut(&dlci) {
            while let Some((data, sent)) = dlc.queued.front_mut() {
                if dlc.credit_flow && dlc.tx_credits == 0 {
                    break;
                }
                let count = dlc.frame_size.min(data.len() - *sent);
                let mut credits = None;
                if dlc.credit_flow {
                    dlc.tx_credits -= 1;
                    if dlc.to_grant > 0 {
                        // Returned credits travel with the data.
                        let c = dlc.to_grant.min(255) as u8;
                        dlc.to_grant -= u32::from(c);
                        dlc.rx_credits += u32::from(c);
                        credits = Some(c);
                    }
                }
                frames.push(build_frame(
                    dlci,
                    false,
                    UIH,
                    false,
                    &data[*sent..*sent + count],
                    credits,
                ));
                *sent += count;
                if *sent == data.len() {
                    dlc.queued.pop_front();
                }
            }
        }
        for frame in frames {
            self.send(frame);
        }
    }

    /// One data frame from Android has been written to the device: its credit can go back.
    pub fn delivered(&mut self, dlci: u8) {
        if self.shut {
            return;
        }
        let Some(dlc) = self.dlcs.get_mut(&dlci).filter(|d| d.open && d.credit_flow) else {
            return;
        };
        dlc.to_grant += 1;
        if dlc.rx_credits <= LOW_WATER || dlc.to_grant >= WINDOW / 2 {
            let credits = dlc.to_grant.min(255) as u8;
            dlc.to_grant -= u32::from(credits);
            dlc.rx_credits += u32::from(credits);
            self.send(build_frame(dlci, false, UIH, true, &[], Some(credits)));
        }
    }

    /// The device closed its channel: Android is told (DISC).
    pub fn close(&mut self, dlci: u8) {
        let Some(dlc) = self.dlcs.remove(&dlci) else { return };
        if dlc.open {
            self.send(build_frame(dlci, false, DISC, true, &[], None));
        }
    }

    /// Ends every DLC (the L2CAP channel is gone): nothing is sent any more.
    pub fn shutdown(&mut self) {
        self.shut = true;
        self.dlcs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fcs_matches_ts_07_10() {
        // SABM on DLCI 0 from the initiator: 03 3F 01 1C.
        assert_eq!(fcs(&[0x03, 0x3F, 0x01]), 0x1C);
        // UA on DLCI 0: 03 73 01 D7.
        assert_eq!(fcs(&[0x03, 0x73, 0x01]), 0xD7);
        assert_eq!(build_frame(0, true, UA, true, &[], None), [0x03, 0x73, 0x01, 0xD7]);
    }

    #[test]
    fn frames_round_trip() {
        for len in [0usize, 1, 127, 128, 1000] {
            let info: Vec<u8> = (0..len).map(|i| i as u8).collect();
            for credits in [None, Some(5)] {
                let f = build_frame(9, false, UIH, false, &info, credits);
                let p = parse_frame(&f).unwrap();
                assert!(p.fcs_ok);
                assert_eq!((p.dlci, p.ty, p.command_response), (9, UIH, false));
                assert_eq!(p.pf, credits.is_some());
                let body: Vec<u8> = credits.into_iter().chain(info.iter().copied()).collect();
                assert_eq!(p.body, &body[..]);
            }
        }
        let mut damaged = build_frame(2, true, SABM, true, &[], None);
        *damaged.last_mut().unwrap() ^= 1;
        assert!(!parse_frame(&damaged).unwrap().fcs_ok);
        assert_eq!(parse_frame(&[0x03, 0x3F, 0x01]), None); // too short
        assert_eq!(parse_frame(&[0x02, 0x3F, 0x01, 0x1C]), None); // EA bit clear
        assert_eq!(parse_frame(&[0x03, 0xEF, 0x05, 1, 0]), None); // length 2, body 1
        assert_eq!(parse_frame(&[0x03, 0xEF, 0x00, 1]), None); // two-byte length, too short
    }
}
