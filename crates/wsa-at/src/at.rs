// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The AT side of the bridge (port of `legacy/src/telephony/AtModem.cpp`): answers the commands
//! of Cuttlefish's reference RIL (27.007 / 27.005, SMS in PDU mode) from the PC's modem. Formats
//! follow Cuttlefish's modem simulator, which that RIL is written against. No calls and no packet
//! data: dialing and data contexts answer "operation not supported", so Android keeps both off.

use crate::modem::{ModemBackend, ModemState};
use crate::sim::SimCard;
use std::collections::VecDeque;

/// `+CME ERROR: 4`: operation not supported.
pub const NOT_SUPPORTED: &str = "+CME ERROR: 4";
/// `+CME ERROR: 10`: SIM not inserted.
pub const NO_SIM: &str = "+CME ERROR: 10";
/// `+CMS ERROR: 330`: SMSC address unknown.
pub const NO_SMSC: &str = "+CMS ERROR: 330";
/// `+CMS ERROR: 500`: unknown error (an SMS the modem did not send).
pub const SMS_FAILED: &str = "+CMS ERROR: 500";
/// The serving cell is not known through the mobile broadband API: fixed identifiers (hex).
pub const AREA_CODE: &str = "0001";
/// See [`AREA_CODE`].
pub const CELL_ID: &str = "00000001";
/// How much of an unsupported command [`Reply::unsupported`] keeps (bytes).
pub const UNSUPPORTED_LOG_BYTES: usize = 40;

/// Settings this modem accepts and keeps no state for (`+CREG=` and friends keep their `<n>`).
const ACCEPTED: &[&str] = &[
    "E", "S0=", "H", "+CMEE=", "+CCWA=", "+CMOD=", "+CMUT=", "+CSSN=", "+COLP=", "+CSCS=", "+CUSD=", "+CGEREP=",
    "+CMGF=0", "+CNMI=", "+CSMS=", "+CSCB=", "%CPI=", "%CSTAT=", "%CTZV=", "%CPHS=", "+CLIR=", "+CGQREQ=", "+CGQMIN=",
    "+WSOS=", "+CSCA=", "+CREG=", "+CGREG=", "+CEREG=",
];

/// The answer to one command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    /// Each sent as `"\r\n<line>\r\n"`.
    pub lines: Vec<String>,
    /// Then `"\r\n> "`: the next input is a PDU ended by Ctrl-Z (or cancelled by Esc).
    pub sms_prompt: bool,
    /// The first bytes of a command this modem does not support, for the log.
    pub unsupported: Option<String>,
}

/// An SMS to hand to [`ModemBackend::send`]: the hex after the prompt without whitespace, and
/// the TPDU length `AT+CMGS` announced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmsSubmit {
    /// Service centre part and TPDU, hex.
    pub pdu_hex: String,
    /// TPDU octets announced by `AT+CMGS=<length>`.
    pub length: u32,
}

/// The AT responder of one RIL connection.
#[derive(Debug, Clone)]
pub struct AtModem {
    creg_mode: i32,   // 27.007 <n> of +CREG
    cgreg_mode: i32,  // +CGREG
    cereg_mode: i32,  // +CEREG
    cops_format: i32, // +COPS=3,<format>: 0 long, 1 short, 2 numeric
    radio: i32,       // +CFUN
    sms_length: u32,  // TPDU octets announced by +CMGS
    message_reference: u32,
    sim: Option<SimCard>,
    unacknowledged: VecDeque<u32>, // store indexes of messages given to the RIL
    // What the RIL last heard unsolicited (registration, technology, signal).
    last_registration: i32,
    last_technology: i32,
    last_rssi: i32,
}

impl Default for AtModem {
    fn default() -> Self {
        Self::new()
    }
}

/// ASCII case-insensitive prefix test (the C++ `StartsWith`).
fn starts_with(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len() && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// `std::from_chars` for `int` in base 10: an optional `-`, then digits up to the first other
/// character. Nothing parsed or out of range: 0.
fn parse_int(field: &str) -> i32 {
    let bytes = field.as_bytes();
    let (negative, digits) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        _ => (false, bytes),
    };
    let end = digits.iter().position(|b| !b.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return 0;
    }
    let mut value: i64 = 0;
    for &digit in &digits[..end] {
        value = value * 10 + i64::from(digit - b'0');
        if value > i64::from(i32::MAX) + 1 {
            return 0;
        }
    }
    let value = if negative { -value } else { value };
    i32::try_from(value).unwrap_or(0)
}

/// The comma separated integers after the first `=` (`+CRSM=176,12258,0,0,10` -> 176 12258 0 0
/// 10). Fields that are not numbers count as 0.
#[must_use]
pub fn numbers(command: &str) -> Vec<i32> {
    let Some(equals) = command.find('=') else {
        return Vec::new();
    };
    let mut rest = &command[equals + 1..];
    let mut values = Vec::new();
    // As the C++ loop: a trailing comma adds no empty field.
    while !rest.is_empty() {
        let comma = rest.find(',');
        values.push(parse_int(&rest[..comma.unwrap_or(rest.len())]));
        match comma {
            Some(at) => rest = &rest[at + 1..],
            None => break,
        }
    }
    values
}

fn first_number(command: &str) -> i32 {
    numbers(command).first().copied().unwrap_or(0)
}

/// Up to `max` bytes of `text`, cut at a character boundary.
fn prefix_bytes(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The cell part of a registration line when `<n>` is 2 and the modem is registered.
fn cell_suffix(mode: i32, s: &ModemState) -> String {
    if mode == 2 && s.registered() {
        format!(",\"{AREA_CODE}\",\"{CELL_ID}\",{}", s.access_technology)
    } else {
        String::new()
    }
}

/// Cuttlefish's `AT+CSQ`: 22 values for every radio technology (TS 27.007 8.5 has only the first
/// two). The modem reports one RSSI; it goes to GSM, LTE and WCDMA, LTE also gets an RSRP derived
/// from it (a 20 MHz carrier: RSRP ~ RSSI - 27 dB), everything else is "unknown".
#[must_use]
pub fn signal_strength(s: &ModemState) -> String {
    const UNKNOWN: i32 = i32::MAX;
    let rssi = s.rssi;
    let rsrp = if (0..=31).contains(&rssi) {
        (113 - 2 * rssi + 27).clamp(44, 140) // dBm * -1
    } else {
        UNKNOWN
    };
    let m = UNKNOWN;
    format!("+CSQ: {rssi},99,-1,-1,-1,-1,-1,{rssi},{rsrp},{m},{m},{m},{m},{m},{rssi},99,{m},{m},{m},{m},{m},{m}")
}

impl AtModem {
    /// A responder in the state of a modem just connected (radio on, `<n>` 0 everywhere).
    #[must_use]
    pub fn new() -> Self {
        Self {
            creg_mode: 0,
            cgreg_mode: 0,
            cereg_mode: 0,
            cops_format: 0,
            radio: 1,
            sms_length: 0,
            message_reference: 0,
            sim: None,
            unacknowledged: VecDeque::new(),
            last_registration: -1,
            last_technology: -1,
            last_rssi: -1,
        }
    }

    /// The served SIM: made from the first state that needed it, kept for the session.
    fn sim(&mut self, s: &ModemState) -> &SimCard {
        self.sim.get_or_insert_with(|| SimCard::new(&s.iccid, s.mnc_length()))
    }

    fn registration(prefix: &str, mode: i32, s: &ModemState) -> String {
        format!("{prefix} {mode},{}{}", s.registration, cell_suffix(mode, s))
    }

    /// One command line from the RIL (without its terminator). A line that does not start with
    /// `AT` is noise: no reply at all.
    pub fn command<B: ModemBackend + ?Sized>(&mut self, line: &str, modem: &mut B) -> Reply {
        let mut reply = Reply::default();
        if !starts_with(line, "AT") {
            return reply;
        }
        let mut rest = &line[2..];
        // ATD...: dial, ATA: answer.
        if starts_with(rest, "D") || (starts_with(rest, "A") && rest.len() == 1) {
            reply.lines.push(NOT_SUPPORTED.to_owned());
            return reply;
        }
        if starts_with(rest, "+CMGS=") {
            // The PDU follows the prompt.
            self.sms_length = numbers(rest).first().map_or(0, |&v| v as u32);
            reply.sms_prompt = true;
            return reply;
        }
        // Commands chained with ';' ("AT+COPS=3,0;+COPS?;+COPS=3,1;+COPS?"): each answers, one
        // final result.
        loop {
            let semicolon = rest.find(';');
            let single = &rest[..semicolon.unwrap_or(rest.len())];
            match self.single(single, modem, &mut reply.unsupported) {
                Ok(lines) => reply.lines.extend(lines),
                Err(error) => {
                    reply.lines.push(error);
                    return reply;
                }
            }
            match semicolon {
                Some(at) => rest = &rest[at + 1..],
                None => break,
            }
        }
        reply.lines.push("OK".to_owned());
        reply
    }

    /// One command without "AT" (`+CREG?`, `E0Q0V1`): its lines, or the error line.
    fn single<B: ModemBackend + ?Sized>(
        &mut self,
        c: &str,
        modem: &mut B,
        unsupported: &mut Option<String>,
    ) -> Result<Vec<String>, String> {
        let fail = |error: &str| Err(error.to_owned());
        let one = |line: String| Ok(vec![line]);

        if let Some(accepted) = ACCEPTED.iter().find(|a| starts_with(c, a)) {
            match *accepted {
                "+CREG=" => self.creg_mode = first_number(c),
                "+CGREG=" => self.cgreg_mode = first_number(c),
                "+CEREG=" => self.cereg_mode = first_number(c),
                _ => {}
            }
            return Ok(Vec::new());
        }
        if c.is_empty() {
            return Ok(Vec::new()); // plain "AT"
        }

        if starts_with(c, "+CFUN?") {
            return one(format!("+CFUN: {}", self.radio));
        }
        if starts_with(c, "+CFUN=") {
            let v = numbers(c);
            self.radio = i32::from(v.first().is_some_and(|&x| x != 0));
            return Ok(Vec::new());
        }

        let s = modem.state(); // the commands below answer from the modem
        if starts_with(c, "+CPIN?") {
            return if s.sim_ready {
                one("+CPIN: READY".to_owned())
            } else {
                fail(NO_SIM)
            };
        }
        if starts_with(c, "+CIMI") {
            return if s.sim_ready { one(s.imsi) } else { fail(NO_SIM) };
        }
        if starts_with(c, "+CICCID") {
            return if s.sim_ready { one(s.iccid) } else { fail(NO_SIM) };
        }
        if starts_with(c, "+CGSN") {
            return one(s.imei);
        }
        if starts_with(c, "+CRSM=") {
            if !s.sim_ready {
                return fail(NO_SIM);
            }
            let v = numbers(c);
            if v.len() < 5 {
                return fail(NOT_SUPPORTED);
            }
            return one(self.sim(&s).command(v[0], v[1], v[2], v[3], v[4]));
        }
        if starts_with(c, "+CLCK=\"SC\",2") || starts_with(c, "+CLCK=\"FD\",2") {
            return one("+CLCK: 0".to_owned()); // no PIN lock, no FDN
        }

        if starts_with(c, "+COPS?") {
            if !s.registered() || self.radio == 0 {
                return one("+COPS: 0".to_owned());
            }
            let value = if self.cops_format == 2 {
                &s.operator_id
            } else {
                &s.operator_name
            };
            return one(format!(
                "+COPS: 0,{},\"{value}\",{}",
                self.cops_format, s.access_technology
            ));
        }
        if starts_with(c, "+COPS=?") {
            if !s.registered() {
                return one("+COPS: ".to_owned());
            }
            return one(format!(
                "+COPS: (2,\"{0}\",\"{0}\",\"{1}\",{2})",
                s.operator_name, s.operator_id, s.access_technology
            ));
        }
        if starts_with(c, "+COPS=") {
            let v = numbers(c);
            if v.first() == Some(&3) && v.len() > 1 {
                self.cops_format = v[1]; // the format of +COPS?
            } else if v.first() == Some(&1) {
                return fail(NOT_SUPPORTED); // manual selection: the PC's modem chooses
            }
            return Ok(Vec::new());
        }
        if starts_with(c, "+CREG?") {
            return one(Self::registration("+CREG:", self.creg_mode, &s));
        }
        if starts_with(c, "+CGREG?") {
            return one(Self::registration("+CGREG:", self.cgreg_mode, &s));
        }
        if starts_with(c, "+CEREG?") {
            return one(Self::registration("+CEREG:", self.cereg_mode, &s));
        }
        if starts_with(c, "+CSQ") {
            return one(signal_strength(&s));
        }
        if starts_with(c, "+CSCA?") {
            if s.smsc.is_empty() {
                return fail(NO_SMSC);
            }
            let kind = if s.smsc.starts_with('+') { 145 } else { 129 };
            return one(format!("+CSCA: \"{}\",{kind}", s.smsc));
        }
        if starts_with(c, "+CNMA") {
            let v = numbers(c);
            if let Some(index) = self.unacknowledged.pop_front() {
                if v.first() == Some(&2) {
                    modem.release(index); // refused (e.g. Android's storage is full): kept for later
                } else {
                    modem.delete(index); // Android has it
                }
            }
            return Ok(Vec::new());
        }
        if starts_with(c, "+CMUT?") {
            return one("+CMUT: 0".to_owned());
        }
        if starts_with(c, "+CLCC")
            || starts_with(c, "+CGACT?")
            || starts_with(c, "+CGDCONT?")
            || starts_with(c, "+CNUM")
        {
            return Ok(Vec::new()); // none
        }
        if starts_with(c, "+CUSATD?") {
            return one("+CUSATD: 0,0".to_owned());
        }

        // Calls, packet data, CDMA, the card's channels and anything else: not this modem.
        *unsupported = Some(prefix_bytes(c, UNSUPPORTED_LOG_BYTES).to_owned());
        fail(NOT_SUPPORTED)
    }

    /// The SMS to send for the PDU the RIL wrote after `AT+CMGS`'s prompt; `None` when it holds
    /// nothing but whitespace (then [`AtModem::sms_sent`]`(false)` answers it).
    #[must_use]
    pub fn prepare_sms(&self, pdu: &str) -> Option<SmsSubmit> {
        // The RIL writes the service centre part ("00": the default one) and the TPDU, as AT+CMGS
        // takes them; the mobile broadband API takes the same, with the TPDU's length.
        let pdu_hex: String = pdu.chars().filter(|c| !is_c_space(*c)).collect();
        (!pdu_hex.is_empty()).then_some(SmsSubmit {
            pdu_hex,
            length: self.sms_length,
        })
    }

    /// The answer once the modem took (`sent`) or refused the SMS of [`AtModem::prepare_sms`].
    pub fn sms_sent(&mut self, sent: bool) -> Reply {
        let mut reply = Reply::default();
        if sent {
            reply.lines.push(format!("+CMGS: {}", self.message_reference));
            self.message_reference = (self.message_reference + 1) % 256;
            reply.lines.push("OK".to_owned());
        } else {
            reply.lines.push(SMS_FAILED.to_owned());
        }
        reply
    }

    /// The PDU (hex) the RIL wrote after `AT+CMGS`'s prompt: sends it through `modem` and
    /// answers. Blocks as long as [`ModemBackend::send`] does.
    pub fn sms_pdu<B: ModemBackend + ?Sized>(&mut self, pdu: &str, modem: &mut B) -> Reply {
        let sent = match self.prepare_sms(pdu) {
            Some(submit) => modem.send(&submit.pdu_hex, submit.length),
            None => false,
        };
        self.sms_sent(sent)
    }

    /// An incoming SMS-DELIVER PDU (hex, with the service centre): the `+CMT` lines. `index` is
    /// deleted from the modem's store once the RIL acknowledges the message (`AT+CNMA=1`). A PDU
    /// too short to hold a TPDU is released at once and gives no lines.
    pub fn new_message<B: ModemBackend + ?Sized>(&mut self, pdu_hex: &str, index: u32, modem: &mut B) -> Vec<String> {
        // 27.005 +CMT: ,<length> with the TPDU's length (the PDU minus the service centre part).
        let bytes = pdu_hex.as_bytes();
        let smsc_octets = if bytes.len() >= 2 {
            parse_hex_prefix(&bytes[..2])
        } else {
            0
        };
        let octets = bytes.len() / 2;
        if octets <= smsc_octets + 1 {
            modem.release(index); // not a PDU Android could take
            return Vec::new();
        }
        self.unacknowledged.push_back(index);
        vec![format!("+CMT: ,{}", octets - smsc_octets - 1), pdu_hex.to_owned()]
    }

    /// Unsolicited lines for changes of registration or signal since the last ones sent.
    pub fn changes<B: ModemBackend + ?Sized>(&mut self, modem: &B) -> Vec<String> {
        let mut lines = Vec::new();
        let s = modem.state();
        if s.registration != self.last_registration || s.access_technology != self.last_technology {
            self.last_registration = s.registration;
            self.last_technology = s.access_technology;
            // The unsolicited form has no <n>: "+CREG: <stat>[,<lac>,<ci>,<AcT>]".
            for (prefix, mode) in [("+CREG:", self.creg_mode), ("+CGREG:", self.cgreg_mode)] {
                if mode != 0 {
                    lines.push(format!("{prefix} {}{}", s.registration, cell_suffix(mode, &s)));
                }
            }
        }
        if s.rssi != self.last_rssi {
            self.last_rssi = s.rssi;
            lines.push(signal_strength(&s));
        }
        lines
    }

    /// Store indexes of messages given to the RIL and not acknowledged yet, oldest first.
    #[must_use]
    pub fn unacknowledged(&self) -> Vec<u32> {
        self.unacknowledged.iter().copied().collect()
    }
}

/// C `isspace` in the "C" locale.
fn is_c_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

/// `std::from_chars` base 16 for `unsigned` over these bytes: hex digits up to the first other
/// byte; none: 0.
fn parse_hex_prefix(bytes: &[u8]) -> usize {
    let mut value = 0usize;
    for &b in bytes {
        let Some(digit) = (b as char).to_digit(16) else { break };
        value = value * 16 + digit as usize;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_chars_rules() {
        assert_eq!(parse_int("12"), 12);
        assert_eq!(parse_int("-7"), -7);
        assert_eq!(parse_int("12abc"), 12);
        assert_eq!(parse_int("+5"), 0);
        assert_eq!(parse_int(" 5"), 0);
        assert_eq!(parse_int("-"), 0);
        assert_eq!(parse_int(""), 0);
        assert_eq!(parse_int("2147483647"), i32::MAX);
        assert_eq!(parse_int("-2147483648"), i32::MIN);
        assert_eq!(parse_int("2147483648"), 0);
        assert_eq!(parse_int("99999999999999999999999"), 0);
        assert_eq!(numbers("+CRSM=176,12258,0,0,10"), vec![176, 12258, 0, 0, 10]);
        assert_eq!(numbers("+CLCK=\"SC\",2"), vec![0, 2]);
        assert_eq!(numbers("+CNMA"), Vec::<i32>::new());
        assert_eq!(numbers("+CNMA="), Vec::<i32>::new());
        assert_eq!(numbers("+X=1,"), vec![1]);
        assert_eq!(numbers("+X=,"), vec![0]);
        assert_eq!(numbers("+X=,1"), vec![0, 1]);
        assert_eq!(parse_hex_prefix(b"0G"), 0);
        assert_eq!(parse_hex_prefix(b"G0"), 0);
        assert_eq!(parse_hex_prefix(b"1f"), 31);
    }

    #[test]
    fn prefix_cut_at_char_boundary() {
        assert_eq!(prefix_bytes("abc", 40), "abc");
        assert_eq!(prefix_bytes("aé", 2), "a");
    }
}
