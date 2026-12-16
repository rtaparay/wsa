// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PDU work of the telephony bridge that needs no Windows API:
//!
//! - the MMS notices Windows' SMS router hands over, rebuilt as SMS-DELIVER PDUs carrying a WAP
//!   push (WAP-230 WSP push in SMS, 23.040 user data header): `OriginatingAddress`, `TimeStamp`
//!   and `WapPushPdus` of `legacy/src/telephony/Modem.cpp`;
//! - the 27.007 values of the modem's state: `AccessTechnology` and `Registration` of
//!   `Modem.cpp`;
//! - what `WSA-Rust.exe modem` says about a stored message: `Describe` / `DeliverInfo` of
//!   `legacy/src/app/Cli.cpp`.
//!
//! One fix against the C++: the WSP push's header length is a `uintvar` (WAP-230 8.2.4.1); the C++
//! wrote it as one byte, wrong (and truncated) for a content type of 127 characters or more.

/// Indexes of the MMS notices kept from the SMS router start here; the modem's store never uses
/// them (`kRoutedBase`).
pub const ROUTED_BASE: u32 = 0x4000_0000;

/// User data of one SMS (octets).
const USER_DATA: usize = 140;
/// Push bytes in a single message: user data minus the header length and the ports element.
const SINGLE: usize = USER_DATA - 1 - 6;
/// Push bytes in one part of a concatenated message: also minus the concatenation element.
const PART: usize = USER_DATA - 1 - 6 - 5;
/// The content type of MMS notices, sent as WSP's well-known value.
pub const MMS_CONTENT_TYPE: &str = "application/vnd.wap.mms-message";
/// The MMS client's WAP push port.
pub const MMS_PUSH_PORT: u32 = 2948;

/// A UTC time with the fields the service centre time stamp needs (`SYSTEMTIME`'s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcTime {
    /// Full year, e.g. 2026.
    pub year: u32,
    /// 1..=12.
    pub month: u32,
    /// 1..=31.
    pub day: u32,
    /// 0..=23.
    pub hour: u32,
    /// 0..=59.
    pub minute: u32,
    /// 0..=59.
    pub second: u32,
}

/// 100-nanosecond intervals between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

impl UtcTime {
    /// A `FILETIME` value (100 ns since 1601-01-01 UTC, a WinRT `DateTime`) as UTC; `None` where
    /// `FileTimeToSystemTime` fails (negative values).
    #[must_use]
    pub fn from_file_time(value: i64) -> Option<Self> {
        if value < 0 {
            return None;
        }
        Some(Self::from_unix_seconds(
            (value - FILETIME_UNIX_EPOCH).div_euclid(10_000_000),
        ))
    }

    /// The current time (`GetSystemTime`).
    #[must_use]
    pub fn now() -> Self {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        Self::from_unix_seconds(seconds)
    }

    fn from_unix_seconds(seconds: i64) -> Self {
        let days = seconds.div_euclid(86_400);
        let rest = seconds.rem_euclid(86_400);
        // Howard Hinnant's civil_from_days.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        let field = |v: i64| u32::try_from(v).unwrap_or(0);
        Self {
            year: field(year),
            month: field(month),
            day: field(day),
            hour: field(rest / 3600),
            minute: field(rest % 3600 / 60),
            second: field(rest % 60),
        }
    }
}

fn hex_byte(out: &mut String, value: u32) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    out.push(char::from(DIGITS[((value >> 4) & 0xF) as usize]));
    out.push(char::from(DIGITS[(value & 0xF) as usize]));
}

/// The originating address: digits (international with `+`), or up to 11 letters packed in the
/// GSM 7-bit alphabet (letters, digits and space are the same as in ASCII; any other byte is `?`).
#[must_use]
pub fn originating_address(from: &str) -> String {
    let mut out = String::new();
    let international = from.starts_with('+');
    let digits = if international { &from[1..] } else { from };
    if !digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit()) {
        let digits = digits.as_bytes();
        hex_byte(&mut out, digits.len() as u32);
        hex_byte(&mut out, if international { 0x91 } else { 0x81 });
        for pair in digits.chunks(2) {
            let low = u32::from(pair[0] - b'0');
            let high = pair.get(1).map_or(0xF, |&d| u32::from(d - b'0'));
            hex_byte(&mut out, (high << 4) | low);
        }
        return out;
    }
    let mut text: Vec<u8> = from
        .bytes()
        .take(11)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == b' ' {
                c
            } else {
                b'?'
            }
        })
        .collect();
    if text.is_empty() {
        text = b"MMS".to_vec();
    }
    let mut packed = Vec::new();
    let (mut bits, mut carry) = (0u32, 0u32);
    for &c in &text {
        carry |= u32::from(c & 0x7F) << bits;
        bits += 7;
        while bits >= 8 {
            packed.push(carry & 0xFF);
            carry >>= 8;
            bits -= 8;
        }
    }
    if bits > 0 {
        packed.push(carry & 0xFF);
    }
    hex_byte(&mut out, (text.len() * 7).div_ceil(4) as u32); // semi-octets used
    hex_byte(&mut out, 0xD0); // alphanumeric
    for o in packed {
        hex_byte(&mut out, o);
    }
    out
}

/// The service centre time stamp (UTC, zone 0) in swapped semi-octets.
#[must_use]
pub fn time_stamp(t: &UtcTime) -> String {
    let mut out = String::new();
    for v in [t.year % 100, t.month, t.day, t.hour, t.minute, t.second, 0] {
        hex_byte(&mut out, ((v % 10) << 4) | (v / 10));
    }
    out
}

/// A WSP `uintvar`: 7 bits per octet, most significant first, the top bit set on all but the last.
fn uintvar(mut value: usize, out: &mut Vec<u8>) {
    let mut octets = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        octets.push(0x80 | (value & 0x7F) as u8);
        value >>= 7;
    }
    out.extend(octets.iter().rev());
}

/// SMS-DELIVER PDUs (hex, empty service centre part) carrying a WAP push to the MMS client's port
/// 2948, split into concatenated parts (reference `reference`) when it does not fit one message.
/// Empty when it would take more than 255 parts.
#[must_use]
pub fn wap_push_pdus(from: &str, time: &UtcTime, content_type: &str, body: &[u8], reference: u8) -> Vec<String> {
    let headers: Vec<u8> = if content_type == MMS_CONTENT_TYPE {
        vec![0xBE, 0xAF, 0x84] // well-known content type 0x3E; X-Wap-Application-Id: mms.ua
    } else {
        let mut h = content_type.as_bytes().to_vec();
        h.push(0);
        h
    };
    let mut push = vec![0x00, 0x06]; // TID, push
    uintvar(headers.len(), &mut push); // header length
    push.extend_from_slice(&headers);
    push.extend_from_slice(body);

    let parts = if push.len() <= SINGLE {
        1
    } else {
        push.len().div_ceil(PART)
    };
    if parts > 255 {
        return Vec::new();
    }
    let address = originating_address(from);
    let stamp = time_stamp(time);
    let mut pdus = Vec::with_capacity(parts);
    for part in 0..parts {
        let size = if parts == 1 { SINGLE } else { PART };
        let begin = part * size;
        let end = push.len().min(begin + size);
        let mut header = vec![0x05, 0x04, 0x0B, 0x84, 0x23, 0xF0]; // ports 2948 <- 9200
        if parts > 1 {
            header.extend_from_slice(&[0x00, 0x03, reference, parts as u8, (part + 1) as u8]);
        }
        let mut pdu = String::from("00"); // no service centre
        hex_byte(&mut pdu, 0x44); // SMS-DELIVER, user data header, no more messages
        pdu += &address;
        pdu += "0004"; // protocol identifier, 8-bit data
        pdu += &stamp;
        hex_byte(&mut pdu, (1 + header.len() + (end - begin)) as u32);
        hex_byte(&mut pdu, header.len() as u32);
        for &o in &header {
            hex_byte(&mut pdu, u32::from(o));
        }
        for &o in &push[begin..end] {
            hex_byte(&mut pdu, u32::from(o));
        }
        pdus.push(pdu);
    }
    pdus
}

/// mbnapi's `MBN_DATA_CLASS_*` bits (`mbnapi.h`).
pub mod data_class {
    /// GPRS.
    pub const GPRS: u32 = 0x1;
    /// EDGE.
    pub const EDGE: u32 = 0x2;
    /// UMTS.
    pub const UMTS: u32 = 0x4;
    /// HSDPA.
    pub const HSDPA: u32 = 0x8;
    /// HSUPA.
    pub const HSUPA: u32 = 0x10;
    /// LTE.
    pub const LTE: u32 = 0x20;
    /// 5G non-standalone.
    pub const NR_NSA: u32 = 0x40;
    /// 5G standalone.
    pub const NR_SA: u32 = 0x80;
}

/// mbnapi's `MBN_REGISTER_STATE` values (`mbnapi.h`).
pub mod register_state {
    /// Unknown.
    pub const NONE: i32 = 0;
    /// Not registered.
    pub const DEREGISTERED: i32 = 1;
    /// Searching.
    pub const SEARCHING: i32 = 2;
    /// Home network.
    pub const HOME: i32 = 3;
    /// Roaming.
    pub const ROAMING: i32 = 4;
    /// Roaming on a partner network.
    pub const PARTNER: i32 = 5;
    /// Denied.
    pub const DENIED: i32 = 6;
}

/// 27.007 `<AcT>` from the modem's current data class: 11 NR (5G SA), 7 E-UTRAN (also 5G NSA),
/// 6 HSPA, 5 HSUPA, 4 HSDPA, 2 UTRAN, 3 EDGE, 0 GSM; 7 when unknown.
#[must_use]
pub fn access_technology(class: u32) -> i32 {
    use data_class::*;
    if class & NR_SA != 0 {
        11
    } else if class & (NR_NSA | LTE) != 0 {
        7
    } else if class & HSDPA != 0 && class & HSUPA != 0 {
        6
    } else if class & HSUPA != 0 {
        5
    } else if class & HSDPA != 0 {
        4
    } else if class & UMTS != 0 {
        2
    } else if class & EDGE != 0 {
        3
    } else if class & GPRS != 0 {
        0
    } else {
        7
    }
}

/// 27.007 `<stat>` from mbnapi's registration state.
#[must_use]
pub fn registration(state: i32) -> i32 {
    use wsa_at::modem::registration as stat;
    match state {
        register_state::HOME => stat::HOME,
        register_state::SEARCHING => stat::SEARCHING,
        register_state::DENIED => stat::DENIED,
        register_state::ROAMING | register_state::PARTNER => stat::ROAMING,
        _ => stat::NOT_REGISTERED,
    }
}

/// What a stored SMS-DELIVER PDU is (`DeliverInfo` of `Cli.cpp`): its service centre time stamp
/// (`"YYYY-MM-DD hh:mm:ss"`) and its kind from the user data header - `"text"`, `"MMS notice"`
/// (WAP push to port 2948), `"port N"`, with `" part i/n"` for a piece of a longer one. Both empty
/// for other PDUs. Neither the sender nor the text is read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliverInfo {
    /// The time stamp, or empty.
    pub time: String,
    /// The kind, or empty.
    pub kind: String,
}

/// `std::from_chars(…, 16)` on two characters: the longest hex prefix, 0 when none.
fn hex_pair(pair: &[u8]) -> u32 {
    let digit = |c: u8| char::from(c).to_digit(16);
    match (digit(pair[0]), digit(pair[1])) {
        (Some(high), Some(low)) => (high << 4) | low,
        (Some(only), None) => only,
        _ => 0,
    }
}

/// `Describe` of `Cli.cpp`: the PDU is hex with the service centre part.
#[must_use]
pub fn describe(hex: &str) -> DeliverInfo {
    let octets: Vec<u32> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| hex_pair(pair))
        .collect();
    let at = |i: usize| octets.get(i).copied().unwrap_or(0);
    let mut pos = 1 + at(0) as usize; // past the service centre
    let first = at(pos);
    if first & 0x03 != 0 {
        return DeliverInfo::default(); // not an SMS-DELIVER
    }
    pos += 1;
    pos += 2 + (at(pos) as usize).div_ceil(2); // the sender: its length in digits, its type, its digits
    pos += 2; // protocol identifier, data coding
    if pos + 8 > octets.len() {
        return DeliverInfo::default();
    }
    let field = |i: usize| {
        let o = at(pos + i);
        (o & 0x0F) * 10 + (o >> 4) // swapped semi-octets
    };
    let time = format!(
        "20{:02}-{:02}-{:02} {:02}:{:02}:{:02}",
        field(0),
        field(1),
        field(2),
        field(3),
        field(4),
        field(5)
    );
    pos += 7 + 1; // the time stamp, the user data length
    let mut kind = String::from("text");
    if first & 0x40 != 0 {
        // A user data header: information elements (23.040 9.2.3.24).
        let end = pos + 1 + at(pos) as usize;
        let mut part = String::new();
        let mut ie = pos + 1;
        while ie + 1 < end && ie + 1 < octets.len() {
            match at(ie) {
                0x00 => part = format!(" part {}/{}", at(ie + 4), at(ie + 3)), // 8-bit reference
                0x08 => part = format!(" part {}/{}", at(ie + 5), at(ie + 4)), // 16-bit reference
                0x05 => {
                    let port = (at(ie + 2) << 8) | at(ie + 3);
                    kind = if port == MMS_PUSH_PORT {
                        "MMS notice".to_owned()
                    } else {
                        format!("port {port}")
                    };
                }
                0x04 => kind = format!("port {}", at(ie + 2)),
                _ => {}
            }
            ie += 2 + at(ie + 1) as usize;
        }
        kind += &part;
    }
    DeliverInfo { time, kind }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIME: UtcTime = UtcTime {
        year: 2026,
        month: 12,
        day: 13,
        hour: 9,
        minute: 5,
        second: 7,
    };

    #[test]
    fn numeric_address() {
        assert_eq!(originating_address("+48601234567"), "0B918406214365F7");
        assert_eq!(originating_address("1234"), "04812143");
        // Too many digits: letters instead (11 bytes).
        assert!(originating_address(&"1".repeat(21)).starts_with("14D0"));
    }

    #[test]
    fn alphanumeric_address() {
        // "Play": 4 letters, 28 bits -> 7 semi-octets, packed GSM 7-bit.
        assert_eq!(originating_address("Play"), "07D05076380F");
        assert_eq!(originating_address(""), originating_address("MMS"));
        // Non-ASCII bytes become '?', one per byte (as the C++ isalnum in the C locale).
        assert_eq!(originating_address("é"), originating_address("??"));
        // At most 11 bytes.
        assert_eq!(
            originating_address("ABCDEFGHIJKLMNOP"),
            originating_address("ABCDEFGHIJK")
        );
    }

    #[test]
    fn stamp() {
        assert_eq!(time_stamp(&TIME), "62213190507000");
    }

    #[test]
    fn file_time() {
        // 2026-12-13 09:05:07 UTC.
        let unix = 1_797_152_707i64;
        let ft = unix * 10_000_000 + FILETIME_UNIX_EPOCH;
        assert_eq!(UtcTime::from_file_time(ft), Some(TIME));
        assert_eq!(
            UtcTime::from_file_time(0).map(|t| (t.year, t.month, t.day)),
            Some((1601, 1, 1))
        );
        assert_eq!(UtcTime::from_file_time(-1), None);
        assert!(UtcTime::now().year >= 2026);
    }

    #[test]
    fn single_mms_notice() {
        let body = [0x8C, 0x82, 0x98, b'x'];
        let pdus = wap_push_pdus("+48601234567", &TIME, MMS_CONTENT_TYPE, &body, 7);
        assert_eq!(pdus.len(), 1);
        let expected = String::from("0044")
            + "0B918406214365F7"
            + "0004"
            + "62213190507000"
            + "11" // 1 + 6 + 10 push bytes
            + "0605040B8423F0"
            + "000603BEAF84"
            + "8C829878";
        assert_eq!(pdus[0], expected);
        let info = describe(&pdus[0]);
        assert_eq!(info.time, "2026-12-13 09:05:07");
        assert_eq!(info.kind, "MMS notice");
    }

    #[test]
    fn concatenated_mms_notice() {
        let body = vec![0x55u8; 300];
        let pdus = wap_push_pdus("Operator", &TIME, MMS_CONTENT_TYPE, &body, 0x21);
        // 2 + 1 + 3 + 300 = 306 push bytes, 128 per part.
        assert_eq!(pdus.len(), 3);
        for (i, pdu) in pdus.iter().enumerate() {
            assert!(pdu.contains(&format!("0B05040B8423F0000321030{}", i + 1)), "{pdu}");
            assert_eq!(describe(pdu).kind, format!("MMS notice part {}/3", i + 1));
        }
        // The last part has 306 - 256 = 50 push bytes: user data 1 + 11 + 50 = 62 (0x3E).
        assert!(pdus[2].contains("3E0B05040B8423F0"));
        // Exactly at the single-message limit: one message.
        assert_eq!(
            wap_push_pdus("1", &TIME, MMS_CONTENT_TYPE, &[0; SINGLE - 6], 0).len(),
            1
        );
        assert_eq!(
            wap_push_pdus("1", &TIME, MMS_CONTENT_TYPE, &[0; SINGLE - 5], 0).len(),
            2
        );
        // More than 255 parts: nothing.
        assert!(wap_push_pdus("1", &TIME, MMS_CONTENT_TYPE, &vec![0; PART * 256], 0).is_empty());
    }

    #[test]
    fn other_content_type_and_uintvar_header_length() {
        let pdus = wap_push_pdus("1", &TIME, "text/x", &[], 0);
        // "text/x" and its NUL: 7 header octets.
        assert!(pdus[0].ends_with("000607746578742F7800"), "{}", pdus[0]);
        // 200 header octets: uintvar 0x81 0x48 (the C++ wrote 0xC8).
        let long = "a".repeat(199);
        let pdus = wap_push_pdus("1", &TIME, &long, &[], 0);
        assert!(pdus[0].contains("00068148616161"), "{}", pdus[0]);
        let mut v = Vec::new();
        uintvar(127, &mut v);
        uintvar(128, &mut v);
        uintvar(16_384, &mut v);
        assert_eq!(v, [0x7F, 0x81, 0x00, 0x81, 0x80, 0x00]);
    }

    #[test]
    fn technology_and_registration() {
        use data_class::*;
        assert_eq!(access_technology(NR_SA | LTE), 11);
        assert_eq!(access_technology(NR_NSA), 7);
        assert_eq!(access_technology(LTE | UMTS), 7);
        assert_eq!(access_technology(HSDPA | HSUPA), 6);
        assert_eq!(access_technology(HSUPA), 5);
        assert_eq!(access_technology(HSDPA | UMTS), 4);
        assert_eq!(access_technology(UMTS | EDGE), 2);
        assert_eq!(access_technology(EDGE | GPRS), 3);
        assert_eq!(access_technology(GPRS), 0);
        assert_eq!(access_technology(0), 7);
        assert_eq!(registration(register_state::HOME), 1);
        assert_eq!(registration(register_state::SEARCHING), 2);
        assert_eq!(registration(register_state::DENIED), 3);
        assert_eq!(registration(register_state::ROAMING), 5);
        assert_eq!(registration(register_state::PARTNER), 5);
        assert_eq!(registration(register_state::DEREGISTERED), 0);
        assert_eq!(registration(register_state::NONE), 0);
    }

    #[test]
    fn constants_match_mbnapi() {
        use windows::Win32::NetworkManagement::MobileBroadband as mbn;
        assert_eq!(data_class::GPRS, mbn::MBN_DATA_CLASS_GPRS.0 as u32);
        assert_eq!(data_class::EDGE, mbn::MBN_DATA_CLASS_EDGE.0 as u32);
        assert_eq!(data_class::UMTS, mbn::MBN_DATA_CLASS_UMTS.0 as u32);
        assert_eq!(data_class::HSDPA, mbn::MBN_DATA_CLASS_HSDPA.0 as u32);
        assert_eq!(data_class::HSUPA, mbn::MBN_DATA_CLASS_HSUPA.0 as u32);
        assert_eq!(data_class::LTE, mbn::MBN_DATA_CLASS_LTE.0 as u32);
        assert_eq!(data_class::NR_NSA, mbn::MBN_DATA_CLASS_5G_NSA.0 as u32);
        assert_eq!(data_class::NR_SA, mbn::MBN_DATA_CLASS_5G_SA.0 as u32);
        assert_eq!(register_state::NONE, mbn::MBN_REGISTER_STATE_NONE.0);
        assert_eq!(register_state::DEREGISTERED, mbn::MBN_REGISTER_STATE_DEREGISTERED.0);
        assert_eq!(register_state::SEARCHING, mbn::MBN_REGISTER_STATE_SEARCHING.0);
        assert_eq!(register_state::HOME, mbn::MBN_REGISTER_STATE_HOME.0);
        assert_eq!(register_state::ROAMING, mbn::MBN_REGISTER_STATE_ROAMING.0);
        assert_eq!(register_state::PARTNER, mbn::MBN_REGISTER_STATE_PARTNER.0);
        assert_eq!(register_state::DENIED, mbn::MBN_REGISTER_STATE_DENIED.0);
    }

    #[test]
    fn describe_text_ports_and_junk() {
        // A plain text SMS-DELIVER from +48601234567 with the default service centre part.
        let text = String::from("00") + "04" + "0B918406214365F7" + "0000" + "62213190507000" + "02" + "C834";
        assert_eq!(
            describe(&text),
            DeliverInfo {
                time: "2026-12-13 09:05:07".into(),
                kind: "text".into()
            }
        );
        // 16-bit concatenation and an 8-bit port.
        let udh = String::from("00")
            + "44"
            + "04812143"
            + "0004"
            + "62213190507000"
            + "0D"
            + "0A"
            + "0804ABCD0302"
            + "040205"
            + "00";
        assert_eq!(describe(&udh).kind, "port 5 part 2/3");
        // A 16-bit port that is not the MMS client's.
        let port =
            String::from("00") + "44" + "04812143" + "0004" + "62213190507000" + "08" + "06" + "05040B8523F0" + "00";
        assert_eq!(describe(&port).kind, "port 2949");
        // SMS-SUBMIT, too short, junk.
        assert_eq!(describe("0001000B918406214365F70000"), DeliverInfo::default());
        assert_eq!(describe("0004"), DeliverInfo::default());
        assert_eq!(describe(""), DeliverInfo::default());
        assert_eq!(describe("zz"), DeliverInfo::default());
        // from_chars: "A?" reads 0xA.
        assert_eq!(hex_pair(b"A?"), 0xA);
        assert_eq!(hex_pair(b"?A"), 0);
    }
}
