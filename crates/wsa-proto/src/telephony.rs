// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSRL` / `WSMM`: the PC's modem for Android's RIL, and MMS through it.
//!
//! Ports: `legacy/src/telephony/Protocol.h:10-11` (namespace `WN::Tel`); Android has no header:
//! `telephony/wsa-ril.rc` (`-L 0x5753524C`) and `telephony/wsa-mms.cpp:26`.
//!
//! **`WSRL`** (from `Protocol.h`): Android's RIL in WSA (Cuttlefish's AT-command RIL, listening on
//! vsock) <-> Hyper-V socket <-> the PC's modem through the Windows mobile broadband API. The bridge
//! plays the modem: it answers the AT commands the RIL sends (27.007 / 27.005, PDU mode for SMS).
//! The stream is plain AT text without framing of WSA-Rust's own: parsing it is the business of
//! `wsa-at`, not of this crate.
//!
//! **`WSMM`** (from `MmsRelay.h` and `wsa-mms.cpp`): MMS for Android through the PC's modem.
//! Android has no cellular network: its MmsService (android/patches/packages/services/Mms) hands
//! each HTTP exchange to the wsa-mms daemon, which the host reaches on vsock port "WSMM". The
//! host keeps a connection open; the daemon joins it with one MmsService connection and passes the
//! bytes through unchanged. The first line names the APN and the server; the host opens that APN on
//! the modem as a connection of its own, connects to the server through it, answers "OK" and passes
//! the bytes through. One exchange at a time: Windows opens its next connection when one ends.
//!
//! The line formats are implicit in `MmsRelay.cpp:34-92,284-306` (host) and `WsaMmsRelay.java` in
//! `android/patches/packages/services/Mms/0001-*.patch` (Android, lines 319-475 of the patch):
//!
//! - Android -> host: `"MMS\t<apn>\t<auth type>\t<user>\t<password>\t<host>\t<port>\n"`. The auth
//!   type is Android's `ApnSetting.AUTH_TYPE_*` (-1 unset, 0 none, 1 PAP, 2 CHAP, 3 PAP or CHAP).
//!   Android replaces tabs, CR and LF in each field by spaces. The host reads at most
//!   [`MMS_MAX_REQUEST`] bytes up to the newline and needs 7 fields, "MMS" first, a non-empty APN
//!   and host, and a port of 1..=65535.
//! - host -> Android: `"OK\n"`, then the HTTP exchange; or `"ERR\t<reason>\n"` and the end of the
//!   connection. Android reads at most [`MMS_MAX_ANSWER`] bytes before the newline.

use crate::wire::Writer;
use crate::{port, Error};

/// vsock port the RIL listens on (`Protocol.h:10`; `wsa-ril.rc:5`).
pub const RIL_PORT: u32 = port(b"WSRL");
/// vsock port `wsa-mms` listens on (`Protocol.h:11`; `wsa-mms.cpp:26`).
pub const MMS_PORT: u32 = port(b"WSMM");
/// The host reads the request line, newline included, in at most this many bytes
/// (`MmsRelay.cpp:34,85`: at most 2047 characters, then the newline).
pub const MMS_MAX_REQUEST: usize = 2048;
/// Android refuses an answer line longer than this, newline excluded (`WsaMmsRelay.java`,
/// `MAX_LINE`, line 336 of the patch).
pub const MMS_MAX_ANSWER: usize = 1024;
/// The first field of a request (`MmsRelay.cpp:55`).
pub const MMS_TAG: &str = "MMS";
/// The answer that starts the exchange (`MmsRelay.cpp:306`).
pub const MMS_OK: &str = "OK";
/// The first field of a refusal (`MmsRelay.cpp:290,295,301`).
pub const MMS_ERR: &str = "ERR";

/// The request line of one MMS exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmsRequest<'a> {
    /// The APN to open (not empty).
    pub apn: &'a str,
    /// `ApnSetting.AUTH_TYPE_*`; -1 when unset or unreadable.
    pub auth_type: i32,
    /// The APN's user name.
    pub user: &'a str,
    /// The APN's password.
    pub password: &'a str,
    /// The MMS proxy, or the MMS server (not empty).
    pub host: &'a str,
    /// Its port, 1..=65535.
    pub port: u16,
}

impl<'a> MmsRequest<'a> {
    /// Parses a request line (without its newline) as `MmsRelay.cpp:47-65` does. The numbers are
    /// read as C++'s `std::from_chars` reads them: the longest run of digits at the start, the rest
    /// of the field ignored; an auth type that does not parse stays -1.
    pub fn parse(line: &'a str) -> Result<Self, Error> {
        let mut fields = line.split('\t');
        let mut next = || fields.next().ok_or(Error::Invalid("MMS request (7 fields)"));
        let tag = next()?;
        let apn = next()?;
        let auth = next()?;
        let user = next()?;
        let password = next()?;
        let host = next()?;
        let port = next()?;
        if fields.next().is_some() {
            return Err(Error::Invalid("MMS request (7 fields)"));
        }
        if tag != MMS_TAG {
            return Err(Error::Invalid("MMS request tag"));
        }
        if apn.is_empty() || host.is_empty() {
            return Err(Error::Invalid("MMS request (empty APN or host)"));
        }
        let auth_type = leading_i32(auth).unwrap_or(-1);
        let port = leading_u16(port)
            .filter(|&p| p != 0)
            .ok_or(Error::Invalid("MMS request port"))?;
        Ok(Self {
            apn,
            auth_type,
            user,
            password,
            host,
            port,
        })
    }

    /// The request line, newline included, into `out`; the bytes written. A field with a tab, CR
    /// or LF is [`Error::Invalid`] (Android replaces them by spaces first), a line above
    /// [`MMS_MAX_REQUEST`] [`Error::TooLong`].
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if self.apn.is_empty() || self.host.is_empty() || self.port == 0 {
            return Err(Error::Invalid("MMS request (empty APN or host, port 0)"));
        }
        for field in [self.apn, self.user, self.password, self.host] {
            if field.bytes().any(|c| matches!(c, b'\t' | b'\r' | b'\n')) {
                return Err(Error::Invalid("MMS request field (tab or line break)"));
            }
        }
        let mut digits = Digits::default();
        let mut port_digits = Digits::default();
        let auth = digits.i32(self.auth_type);
        let port = port_digits.i32(i32::from(self.port));
        let parts = [
            MMS_TAG,
            "\t",
            self.apn,
            "\t",
            auth,
            "\t",
            self.user,
            "\t",
            self.password,
            "\t",
            self.host,
            "\t",
            port,
            "\n",
        ];
        let total: usize = parts.iter().map(|p| p.len()).sum();
        crate::wire::at_most(total, MMS_MAX_REQUEST)?;
        let mut w = Writer::new(out);
        for p in parts {
            w.bytes(p.as_bytes())?;
        }
        Ok(w.position())
    }
}

/// The host's answer line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmsAnswer<'a> {
    /// Connected: the HTTP exchange follows.
    Ok,
    /// Refused, with the host's reason ("bad request", "APN `<apn>` not opened", "server unreachable").
    Err(&'a str),
}

impl<'a> MmsAnswer<'a> {
    /// Parses an answer line (without its newline). Android takes "OK" and treats any other line as
    /// a failure; here `"ERR\t<reason>"` is told apart and anything else is [`Error::Invalid`].
    pub fn parse(line: &'a str) -> Result<Self, Error> {
        crate::wire::at_most(line.len(), MMS_MAX_ANSWER)?;
        if line == MMS_OK {
            return Ok(Self::Ok);
        }
        match line.split_once('\t') {
            Some((MMS_ERR, reason)) => Ok(Self::Err(reason)),
            _ => Err(Error::Invalid("MMS answer")),
        }
    }

    /// The answer line, newline included, into `out`; the bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let mut w = Writer::new(out);
        match self {
            Self::Ok => {
                w.bytes(MMS_OK.as_bytes())?;
            }
            Self::Err(reason) => {
                if reason.contains('\n') {
                    return Err(Error::Invalid("MMS answer reason (line break)"));
                }
                crate::wire::at_most(MMS_ERR.len() + 1 + reason.len(), MMS_MAX_ANSWER)?;
                w.bytes(MMS_ERR.as_bytes())?.u8(b'\t')?.bytes(reason.as_bytes())?;
            }
        }
        w.u8(b'\n')?;
        Ok(w.position())
    }
}

/// `std::from_chars` on an `int`: an optional '-', at least one digit, the rest ignored.
fn leading_i32(s: &str) -> Option<i32> {
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let end = digits.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let value: i64 = digits[..end].bytes().try_fold(0i64, |v, c| {
        let v = v * 10 + i64::from(c - b'0');
        (v <= i64::from(i32::MAX) + 1).then_some(v)
    })?;
    i32::try_from(if negative { -value } else { value }).ok()
}

/// `std::from_chars` on an `unsigned short`: at least one digit, the rest ignored; out of range fails.
fn leading_u16(s: &str) -> Option<u16> {
    let end = s.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    s[..end]
        .bytes()
        .try_fold(0u16, |v, c| v.checked_mul(10)?.checked_add(u16::from(c - b'0')))
}

/// Decimal text of an `i32` without allocation.
#[derive(Default)]
struct Digits {
    buf: [u8; 11],
}

impl Digits {
    fn i32(&mut self, v: i32) -> &str {
        let mut n = v.unsigned_abs();
        let mut at = self.buf.len();
        loop {
            at -= 1;
            self.buf[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        if v < 0 {
            at -= 1;
            self.buf[at] = b'-';
        }
        // ASCII digits and '-': always UTF-8.
        core::str::from_utf8(&self.buf[at..]).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(RIL_PORT, 0x5753_524C); // legacy/src/telephony/Protocol.h:10; android/.../telephony/wsa-ril.rc:5
        assert_eq!(MMS_PORT, 0x5753_4D4D); // Protocol.h:11; android/.../telephony/wsa-mms.cpp:26
        assert_eq!(MMS_MAX_REQUEST, 2048); // legacy/src/telephony/MmsRelay.cpp:34
        assert_eq!(MMS_MAX_ANSWER, 1024); // Mms 0001 patch:336, WsaMmsRelay.MAX_LINE
        assert_eq!((MMS_TAG, MMS_OK, MMS_ERR), ("MMS", "OK", "ERR")); // MmsRelay.cpp:55,290,306
    }

    #[test]
    fn sizes() {
        let r = MmsRequest {
            apn: "mms",
            auth_type: -1,
            user: "",
            password: "",
            host: "10.0.0.1",
            port: 8080,
        };
        let mut buf = [0u8; 64];
        assert_eq!(r.encode(&mut buf), Ok("MMS\tmms\t-1\t\t\t10.0.0.1\t8080\n".len()));
        assert_eq!(MmsAnswer::Ok.encode(&mut buf), Ok(3));
    }

    #[test]
    fn round_trip() {
        let r = MmsRequest {
            apn: "mms.carrier",
            auth_type: 1,
            user: "u",
            password: "p w",
            host: "mmsc.example",
            port: 80,
        };
        let mut buf = [0u8; 128];
        let n = r.encode(&mut buf).unwrap();
        let line = core::str::from_utf8(&buf[..n]).unwrap();
        assert_eq!(line, "MMS\tmms.carrier\t1\tu\tp w\tmmsc.example\t80\n");
        assert_eq!(MmsRequest::parse(line.trim_end_matches('\n')), Ok(r));

        for a in [MmsAnswer::Ok, MmsAnswer::Err("server unreachable")] {
            let n = a.encode(&mut buf).unwrap();
            let line = core::str::from_utf8(&buf[..n - 1]).unwrap();
            assert_eq!(MmsAnswer::parse(line), Ok(a));
        }
        // from_chars semantics: an unreadable auth type stays -1, digits before junk count.
        let r = MmsRequest::parse("MMS\tapn\tx\t\t\th\t443abc").unwrap();
        assert_eq!((r.auth_type, r.port), (-1, 443));
        assert_eq!(MmsRequest::parse("MMS\tapn\t-1\t\t\th\t1").unwrap().auth_type, -1);
        assert_eq!(leading_i32("-2147483648"), Some(i32::MIN));
        assert_eq!(leading_i32("2147483648"), None);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\th").is_err()); // 6 fields
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\th\t80\tx").is_err()); // 8 fields
        assert!(MmsRequest::parse("SMS\tapn\t0\t\t\th\t80").is_err());
        assert!(MmsRequest::parse("MMS\t\t0\t\t\th\t80").is_err());
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\t\t80").is_err());
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\th\t0").is_err());
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\th\t65536").is_err());
        assert!(MmsRequest::parse("MMS\tapn\t0\t\t\th\t+80").is_err());
        let mut buf = [0u8; 4096];
        let bad = MmsRequest {
            apn: "a\tb",
            auth_type: 0,
            user: "",
            password: "",
            host: "h",
            port: 1,
        };
        assert!(bad.encode(&mut buf).is_err());
        let long = "x".repeat(2100);
        let big = MmsRequest {
            apn: &long,
            auth_type: 0,
            user: "",
            password: "",
            host: "h",
            port: 1,
        };
        assert!(matches!(big.encode(&mut buf), Err(Error::TooLong { .. })));
        assert!(MmsAnswer::parse("ERR").is_err());
        assert!(MmsAnswer::parse("NO\tx").is_err());
        assert!(matches!(
            MmsAnswer::parse(&"x".repeat(1025)),
            Err(Error::TooLong { .. })
        ));
    }
}
