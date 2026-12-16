// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One connection from the RIL, without the socket (the framing of
//! `legacy/src/telephony/ModemBridge.cpp`'s `RunSession`): bytes in, [`Event`]s out.
//!
//! Command lines end with CR or LF (empty lines are skipped); each reply line goes out as
//! `"\r\n<line>\r\n"`. After `AT+CMGS`'s prompt (`"\r\n> "`) the input is a PDU up to Ctrl-Z
//! (sent) or Esc (cancelled, answered `OK`). Sending the SMS is left to the caller
//! ([`Event::SubmitSms`], then [`Session::sms_result`]) so it can wait for the network without
//! holding the session; input that arrives meanwhile waits in the session.
//!
//! Limits the C++ does not have: a command line or PDU longer than [`MAX_LINE`] /
//! [`MAX_PDU`] bytes is dropped (an overlong command line that started with `AT` answers
//! `+CME ERROR: 4`, an overlong PDU `+CMS ERROR: 500`), and while an SMS is being sent at most
//! [`MAX_PENDING`] bytes of further input are kept.

use crate::at::{AtModem, NOT_SUPPORTED, Reply, SMS_FAILED};
use crate::modem::ModemBackend;
use std::collections::BTreeSet;

/// Ends a PDU (27.005).
pub const CTRL_Z: u8 = 0x1A;
/// Cancels a PDU.
pub const ESCAPE: u8 = 0x1B;
/// The longest command line taken (bytes, without its terminator).
pub const MAX_LINE: usize = 4096;
/// The longest PDU taken (hex characters and whitespace, without Ctrl-Z). An SMS PDU is at most
/// 12 + 164 octets: 352 hex characters.
pub const MAX_PDU: usize = 4096;
/// Input kept while an SMS is being sent.
pub const MAX_PENDING: usize = 64 * 1024;
/// The SMS prompt.
pub const PROMPT: &[u8] = b"\r\n> ";

/// Why Android is ready for the messages waiting in the modem's store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadTrigger {
    /// The RIL turned on message indications (`AT+CNMI=`, sent only from its `onSIMReady`).
    Cnmi,
    /// Android's telephony asked the card's IMSI (`AT+CIMI`, only on Android's request).
    Cimi,
}

/// What the session asks of its caller, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Bytes for the RIL.
    Output(Vec<u8>),
    /// Send this SMS through the modem, then call [`Session::sms_result`]. No further input is
    /// handled until then.
    SubmitSms {
        /// Service centre part and TPDU, hex, no whitespace.
        pdu_hex: String,
        /// TPDU octets announced by `AT+CMGS`.
        length: u32,
    },
    /// Give Android the messages waiting in the modem's store (`Modem::ReadReceived`).
    ReadReceived(ReadTrigger),
    /// The first use of a command in this session: its name only (`AT+CRSM`, `ATD`), never
    /// values such as a dialled number. For the log.
    FirstCommand(String),
    /// A command this modem does not support (its first bytes). For the log.
    Unsupported(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Command,
    Pdu,
    Sending,
}

/// The session of one RIL connection.
#[derive(Debug, Clone)]
pub struct Session {
    at: AtModem,
    input: Vec<u8>,
    mode: Mode,
    // An overlong line or PDU being dropped up to its end; for a line, whether it is answered.
    discarding: bool,
    discard_answers: bool,
    seen: BTreeSet<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

/// The lines of a reply as the RIL reads them.
#[must_use]
pub fn framed(lines: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in lines {
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// "AT", an optional prefix (`+ % $ & ^`) and the letters after it, at most 16 bytes in all:
/// `AT+CNMI=1,2` -> `AT+CNMI`.
#[must_use]
pub fn command_name(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = if line.starts_with("AT") { 2 } else { 0 };
    if end < bytes.len() && b"+%$&^".contains(&bytes[end]) {
        end += 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_alphabetic() && end < 16 {
        end += 1;
    }
    &line[..end]
}

fn starts_with_at(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[..2].eq_ignore_ascii_case(b"AT")
}

impl Session {
    /// A session with a fresh [`AtModem`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_modem(AtModem::new())
    }

    /// A session around `at`.
    #[must_use]
    pub fn with_modem(at: AtModem) -> Self {
        Self {
            at,
            input: Vec::new(),
            mode: Mode::Command,
            discarding: false,
            discard_answers: false,
            seen: BTreeSet::new(),
        }
    }

    /// The AT responder (for its state in tests and logs).
    #[must_use]
    pub fn modem(&self) -> &AtModem {
        &self.at
    }

    /// True between [`Event::SubmitSms`] and [`Session::sms_result`].
    #[must_use]
    pub fn sending(&self) -> bool {
        self.mode == Mode::Sending
    }

    /// Bytes from the RIL: the events they cause.
    pub fn feed<B: ModemBackend + ?Sized>(&mut self, data: &[u8], modem: &mut B) -> Vec<Event> {
        if self.mode == Mode::Sending {
            let room = MAX_PENDING.saturating_sub(self.input.len());
            self.input.extend_from_slice(&data[..data.len().min(room)]);
            return Vec::new();
        }
        self.input.extend_from_slice(data);
        let mut events = Vec::new();
        self.process(modem, &mut events);
        events
    }

    /// The modem took (`sent`) or refused the SMS of the last [`Event::SubmitSms`]: its answer,
    /// then the events of the input that waited. Ignored when no SMS is being sent.
    pub fn sms_result<B: ModemBackend + ?Sized>(&mut self, sent: bool, modem: &mut B) -> Vec<Event> {
        if self.mode != Mode::Sending {
            return Vec::new();
        }
        self.mode = Mode::Command;
        let mut events = vec![Event::Output(framed(&self.at.sms_sent(sent).lines))];
        self.process(modem, &mut events);
        events
    }

    /// An incoming SMS-DELIVER PDU (hex, with the service centre) at `index` in the modem's
    /// store: the bytes for the RIL (empty when it is not a PDU Android could take).
    pub fn new_message<B: ModemBackend + ?Sized>(&mut self, pdu_hex: &str, index: u32, modem: &mut B) -> Vec<u8> {
        framed(&self.at.new_message(pdu_hex, index, modem))
    }

    /// The network or the signal changed: the unsolicited bytes for the RIL (maybe none).
    pub fn changes<B: ModemBackend + ?Sized>(&mut self, modem: &B) -> Vec<u8> {
        framed(&self.at.changes(modem))
    }

    fn process<B: ModemBackend + ?Sized>(&mut self, modem: &mut B, events: &mut Vec<Event>) {
        loop {
            match self.mode {
                Mode::Sending => return,
                Mode::Pdu => {
                    let Some(end) = self.input.iter().position(|&b| b == CTRL_Z || b == ESCAPE) else {
                        if self.input.len() > MAX_PDU {
                            self.discarding = true;
                            self.input.clear();
                        }
                        return;
                    };
                    let cancel = self.input[end] == ESCAPE;
                    let body: Vec<u8> = self.input.drain(..=end).take(end).collect();
                    let overlong = std::mem::take(&mut self.discarding) || body.len() > MAX_PDU;
                    self.mode = Mode::Command;
                    if cancel {
                        events.push(Event::Output(framed(&["OK".to_owned()])));
                        continue;
                    }
                    let submit = if overlong {
                        None
                    } else {
                        self.at.prepare_sms(&String::from_utf8_lossy(&body))
                    };
                    match submit {
                        Some(submit) => {
                            self.mode = Mode::Sending;
                            events.push(Event::SubmitSms {
                                pdu_hex: submit.pdu_hex,
                                length: submit.length,
                            });
                            return;
                        }
                        None => events.push(Event::Output(framed(&[SMS_FAILED.to_owned()]))),
                    }
                }
                Mode::Command => {
                    let Some(end) = self.input.iter().position(|&b| b == b'\r' || b == b'\n') else {
                        if self.input.len() > MAX_LINE {
                            if !self.discarding {
                                self.discard_answers = starts_with_at(&self.input);
                            }
                            self.discarding = true;
                            self.input.clear();
                        }
                        return;
                    };
                    let line: Vec<u8> = self.input.drain(..=end).take(end).collect();
                    if std::mem::take(&mut self.discarding) || line.len() > MAX_LINE {
                        let answer = std::mem::take(&mut self.discard_answers) || starts_with_at(&line);
                        if answer {
                            events.push(Event::Output(framed(&[NOT_SUPPORTED.to_owned()])));
                        }
                        continue;
                    }
                    if line.is_empty() {
                        continue;
                    }
                    let line = String::from_utf8_lossy(&line).into_owned();
                    self.command(&line, modem, events);
                }
            }
        }
    }

    fn command<B: ModemBackend + ?Sized>(&mut self, line: &str, modem: &mut B, events: &mut Vec<Event>) {
        let name = command_name(line);
        if !self.seen.contains(name) {
            self.seen.insert(name.to_owned());
            events.push(Event::FirstCommand(name.to_owned()));
        }
        let Reply {
            lines,
            sms_prompt,
            unsupported,
        } = self.at.command(line, modem);
        if let Some(command) = unsupported {
            events.push(Event::Unsupported(command));
        }
        if sms_prompt {
            self.mode = Mode::Pdu;
            events.push(Event::Output(PROMPT.to_vec()));
        } else if !lines.is_empty() {
            events.push(Event::Output(framed(&lines)));
        }
        // Then the messages that came while Android was off follow, once Android listens.
        if line.contains("+CNMI=") {
            events.push(Event::ReadReceived(ReadTrigger::Cnmi));
        } else if line.starts_with("AT+CIMI") {
            events.push(Event::ReadReceived(ReadTrigger::Cimi));
        }
    }
}
