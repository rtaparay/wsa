// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSKM`: the keymapper's touch protocol between `WSA-Rust.exe` and `wsa-touch`.
//!
//! Spec: `legacy/src/keymap/TouchProtocol.h` (namespace `WN::Keymap::Touch`) and
//! `android/device/wsa/wsa_x86_64/touch/protocol.h` (namespace `wsa::touch`), "kept identical" (and
//! they are). Receiver checks from `touch.cpp:243-283` and `TouchLink.cpp:79-92`. From the headers:
//!
//! The keymapper's touch protocol between WSA-Rust.exe and wsa-touch in Android. Little-endian,
//! over vsock port "WSKM"; the host connects.
//!
//! Every message is a Frame followed by `length` bytes of payload.
//!
//! | Direction      | Op            | Payload                                                      |
//! |----------------|---------------|--------------------------------------------------------------|
//! | host -> daemon | `kOpHello`    | uint32 protocol version                                      |
//! | daemon -> host | `kOpHello`    | HelloAnswer                                                  |
//! | host -> daemon | `kOpContacts` | `count` contacts, `Contact[count]`; one input frame in Android (one SYN_REPORT), so fingers that move together arrive together |
//! | host -> daemon | `kOpRelease`  | lifts every finger (no payload); also done when the host goes away |
//! | host -> daemon | `kOpTarget`   | the package name of the Android app in front on Windows (ASCII, no terminator, at most kMaxPackage bytes); since version 2. WSA gives every monitor an Android display of its own: Android ties the touchscreen to the display that shows this app. |
//!
//! Version 1 daemons take at most kSlots contacts (80 bytes): the host sends kOpTarget only to
//! version 2 and later. Neither side refuses another version: the daemon logs the host's, the host
//! logs the daemon's. The daemon ignores unknown ops.

use crate::wire::{Reader, Writer};
use crate::{port, wire_magic, Error};

/// vsock port `wsa-touch` listens on (`TouchProtocol.h:21`; `touch/protocol.h:36`).
pub const PORT: u32 = port(b"WSKM");
/// `'W','S','K','M'` in memory (`TouchProtocol.h:22`; `touch/protocol.h:37`).
pub const MAGIC: u32 = wire_magic(b"WSKM");
/// Protocol version (`TouchProtocol.h:23`; `touch/protocol.h:38`).
pub const VERSION: u32 = 2;
/// Fingers at once (`TouchProtocol.h:27`; `touch/protocol.h:42`).
pub const SLOTS: u8 = 10;
/// x and y: 0..65535 across the touchscreen's display (`TouchProtocol.h:28`; `touch/protocol.h:43`).
pub const MAX_COORDINATE: u16 = 0xFFFF;
/// A system property's value at most (`PROP_VALUE_MAX` - 1): the daemon publishes the package in
/// one (`TouchProtocol.h:57`; `touch/protocol.h:72`).
pub const MAX_PACKAGE: u16 = 91;
/// Largest payload (`TouchProtocol.h:61`; `touch/protocol.h:76`).
pub const MAX_PAYLOAD: u16 = 96;
/// [`Contact::flags`]: the finger is down. A slot is down from the first contact with `DOWN` until
/// one without it (`TouchProtocol.h:39`; `touch/protocol.h:54`).
pub const DOWN: u8 = 0x01;

wire_enum! {
    /// The operation of a frame (`TouchProtocol.h:25`; `touch/protocol.h:40`).
    pub enum Op: u8 as "WSKM op" {
        /// Both ways: the versions.
        Hello = 1,
        /// host -> daemon: the fingers.
        Contacts = 2,
        /// host -> daemon: lift every finger.
        Release = 3,
        /// host -> daemon: the package in front (version 2).
        Target = 4,
    }
}

/// The 8-byte header of every message (`TouchProtocol.h:30-36`; `touch/protocol.h:45-51`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// [`MAGIC`].
    pub magic: u32,
    /// [`Op`], raw.
    pub op: u8,
    /// Contacts in a `Contacts` frame.
    pub count: u8,
    /// Payload bytes, at most [`MAX_PAYLOAD`].
    pub length: u16,
}

impl Frame {
    /// Bytes on the wire.
    pub const SIZE: usize = 8;

    /// A frame header with [`MAGIC`].
    #[must_use]
    pub const fn new(op: Op, count: u8, length: u16) -> Self {
        Self {
            magic: MAGIC,
            op: op as u8,
            count,
            length,
        }
    }

    /// The header's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4] = self.op;
        out[5] = self.count;
        out[6..].copy_from_slice(&self.length.to_le_bytes());
        out
    }

    /// Reads a header with the daemon's checks (`touch.cpp:246`): magic, `length` at most
    /// [`MAX_PAYLOAD`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        crate::wire::magic(MAGIC, r.u32()?)?;
        let frame = Self {
            magic: MAGIC,
            op: r.u8()?,
            count: r.u8()?,
            length: r.u16()?,
        };
        crate::wire::at_most(usize::from(frame.length), usize::from(MAX_PAYLOAD))?;
        Ok(frame)
    }

    /// The operation.
    pub fn op(&self) -> Result<Op, Error> {
        Op::try_from(self.op)
    }
}

/// One finger (`TouchProtocol.h:40-46`; `touch/protocol.h:55-61`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Contact {
    /// 0..[`SLOTS`].
    pub slot: u8,
    /// [`DOWN`] or 0.
    pub flags: u8,
    /// 0..=[`MAX_COORDINATE`] across the display.
    pub x: u16,
    /// 0..=[`MAX_COORDINATE`] down the display.
    pub y: u16,
    /// 0.
    pub reserved: u16,
}

impl Contact {
    /// Bytes on the wire.
    pub const SIZE: usize = 8;

    /// The contact's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[0] = self.slot;
        out[1] = self.flags;
        out[2..4].copy_from_slice(&self.x.to_le_bytes());
        out[4..6].copy_from_slice(&self.y.to_le_bytes());
        out[6..].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    /// Reads a contact (no field is checked: the daemon passes slot and flags to its touchscreen).
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        Ok(Self {
            slot: r.u8()?,
            flags: r.u8()?,
            x: r.u16()?,
            y: r.u16()?,
            reserved: r.u16()?,
        })
    }

    /// Whether [`DOWN`] is set.
    #[must_use]
    pub const fn is_down(&self) -> bool {
        self.flags & DOWN != 0
    }
}

/// daemon -> host: the payload of its `Hello` (`TouchProtocol.h:49-54`; `touch/protocol.h:64-69`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelloAnswer {
    /// The daemon's [`VERSION`].
    pub version: u32,
    /// Its [`SLOTS`].
    pub slots: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

impl Default for HelloAnswer {
    fn default() -> Self {
        Self {
            version: VERSION,
            slots: SLOTS,
            reserved: [0; 3],
        }
    }
}

impl HelloAnswer {
    /// Bytes on the wire.
    pub const SIZE: usize = 8;

    /// The answer's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&self.version.to_le_bytes());
        out[4] = self.slots;
        out[5..].copy_from_slice(&self.reserved);
        out
    }

    /// Reads an answer; the host takes a payload of at least [`HelloAnswer::SIZE`] and skips the rest
    /// (`TouchLink.cpp:85-89`).
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        Ok(Self {
            version: r.u32()?,
            slots: r.u8()?,
            reserved: r.array()?,
        })
    }
}

/// host -> daemon `Hello` with [`VERSION`].
#[must_use]
pub fn encode_hello() -> [u8; Frame::SIZE + 4] {
    let mut out = [0u8; Frame::SIZE + 4];
    out[..Frame::SIZE].copy_from_slice(&Frame::new(Op::Hello, 0, 4).encode());
    out[Frame::SIZE..].copy_from_slice(&VERSION.to_le_bytes());
    out
}

/// daemon -> host `Hello` with its [`HelloAnswer`].
#[must_use]
pub fn encode_hello_answer(answer: &HelloAnswer) -> [u8; Frame::SIZE + HelloAnswer::SIZE] {
    let mut out = [0u8; Frame::SIZE + HelloAnswer::SIZE];
    out[..Frame::SIZE].copy_from_slice(&Frame::new(Op::Hello, 0, HelloAnswer::SIZE as u16).encode());
    out[Frame::SIZE..].copy_from_slice(&answer.encode());
    out
}

/// host -> daemon `Release`.
#[must_use]
pub fn encode_release() -> [u8; Frame::SIZE] {
    Frame::new(Op::Release, 0, 0).encode()
}

/// host -> daemon `Contacts` (at most [`SLOTS`]) into `out`; the bytes written.
pub fn encode_contacts(contacts: &[Contact], out: &mut [u8]) -> Result<usize, Error> {
    crate::wire::at_most(contacts.len(), usize::from(SLOTS))?;
    let length = (contacts.len() * Contact::SIZE) as u16;
    let mut w = Writer::new(out);
    w.bytes(&Frame::new(Op::Contacts, contacts.len() as u8, length).encode())?;
    for c in contacts {
        w.bytes(&c.encode())?;
    }
    Ok(w.position())
}

/// The contacts of a `Contacts` frame, with the daemon's checks (`touch.cpp:265`): `count` at most
/// [`SLOTS`] and `length == count * 8`. Fills `out` and returns how many.
pub fn decode_contacts(frame: &Frame, payload: &[u8], out: &mut [Contact; SLOTS as usize]) -> Result<usize, Error> {
    let count = usize::from(frame.count);
    crate::wire::at_most(count, usize::from(SLOTS))?;
    if usize::from(frame.length) != count * Contact::SIZE {
        return Err(Error::Invalid("WSKM contacts length"));
    }
    let payload = payload.get(..count * Contact::SIZE).ok_or(Error::Truncated {
        needed: count * Contact::SIZE,
        available: payload.len(),
    })?;
    for (slot, chunk) in out.iter_mut().zip(payload.chunks_exact(Contact::SIZE)) {
        *slot = Contact::decode(chunk)?;
    }
    Ok(count)
}

/// host -> daemon `Target`: the package in front (ASCII, at most [`MAX_PACKAGE`] bytes) into `out`;
/// the bytes written.
pub fn encode_target(package: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    crate::wire::at_most(package.len(), usize::from(MAX_PACKAGE))?;
    if !package.is_ascii() {
        return Err(Error::Invalid("WSKM package (ASCII)"));
    }
    let mut w = Writer::new(out);
    w.bytes(&Frame::new(Op::Target, 0, package.len() as u16).encode())?
        .bytes(package)?;
    Ok(w.position())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4B4D); // legacy/src/keymap/TouchProtocol.h:21; android/.../touch/protocol.h:36
        assert_eq!(MAGIC, 0x4D4B_5357); // TouchProtocol.h:22; touch/protocol.h:37
        assert_eq!(VERSION, 2); // TouchProtocol.h:23; touch/protocol.h:38
                                // TouchProtocol.h:25; touch/protocol.h:40
        assert_eq!(
            [Op::Hello.raw(), Op::Contacts.raw(), Op::Release.raw(), Op::Target.raw()],
            [1, 2, 3, 4]
        );
        assert_eq!(SLOTS, 10); // TouchProtocol.h:27; touch/protocol.h:42
        assert_eq!(MAX_COORDINATE, 0xFFFF); // TouchProtocol.h:28; touch/protocol.h:43
        assert_eq!(DOWN, 0x01); // TouchProtocol.h:39; touch/protocol.h:54
        assert_eq!(MAX_PACKAGE, 91); // TouchProtocol.h:57; touch/protocol.h:72
        assert_eq!(MAX_PAYLOAD, 96); // TouchProtocol.h:61; touch/protocol.h:76
                                     // static_assert, TouchProtocol.h:62
        assert!(usize::from(MAX_PAYLOAD) >= usize::from(SLOTS) * Contact::SIZE && MAX_PAYLOAD >= MAX_PACKAGE);
    }

    #[test]
    fn sizes() {
        // static_asserts: TouchProtocol.h:36,47,54; touch/protocol.h:51,62,69
        assert_eq!(core::mem::size_of::<Frame>(), Frame::SIZE);
        assert_eq!(core::mem::size_of::<Contact>(), Contact::SIZE);
        assert_eq!(core::mem::size_of::<HelloAnswer>(), HelloAnswer::SIZE);
        assert_eq!((Frame::SIZE, Contact::SIZE, HelloAnswer::SIZE), (8, 8, 8));
    }

    #[test]
    fn round_trip() {
        let hello = encode_hello();
        let f = Frame::decode(&hello).unwrap();
        assert_eq!((f.op(), f.length), (Ok(Op::Hello), 4));
        assert_eq!(&hello[..4], b"WSKM");

        let answer = encode_hello_answer(&HelloAnswer::default());
        assert_eq!(HelloAnswer::decode(&answer[8..]), Ok(HelloAnswer::default()));

        let contacts = [
            Contact {
                slot: 0,
                flags: DOWN,
                x: 100,
                y: 65535,
                reserved: 0,
            },
            Contact {
                slot: 3,
                flags: 0,
                x: 0,
                y: 1,
                reserved: 0,
            },
        ];
        let mut buf = [0u8; 128];
        let n = encode_contacts(&contacts, &mut buf).unwrap();
        assert_eq!(n, 8 + 16);
        let f = Frame::decode(&buf).unwrap();
        let mut out = [Contact::default(); 10];
        assert_eq!(decode_contacts(&f, &buf[8..n], &mut out), Ok(2));
        assert_eq!(&out[..2], &contacts);
        assert!(out[0].is_down() && !out[1].is_down());

        let n = encode_target(b"com.example.game", &mut buf).unwrap();
        assert_eq!(Frame::decode(&buf[..n]).unwrap().op(), Ok(Op::Target));
        assert_eq!(Frame::decode(&encode_release()).unwrap().op(), Ok(Op::Release));
    }

    #[test]
    fn rejects_bad_input() {
        let mut h = encode_release();
        h[0] = 0;
        assert!(matches!(Frame::decode(&h), Err(Error::BadMagic { .. })));
        let long = Frame::new(Op::Target, 0, 97).encode();
        assert_eq!(Frame::decode(&long), Err(Error::TooLong { length: 97, max: 96 }));
        let mut buf = [0u8; 256];
        assert!(encode_contacts(&[Contact::default(); 11], &mut buf).is_err());
        assert!(encode_target(&[b'a'; 92], &mut buf).is_err());
        assert!(encode_target("é".as_bytes(), &mut buf).is_err());
        let mut out = [Contact::default(); 10];
        assert!(decode_contacts(&Frame::new(Op::Contacts, 2, 8), &[0; 16], &mut out).is_err());
        assert!(decode_contacts(&Frame::new(Op::Contacts, 11, 88), &[0; 88], &mut out).is_err());
        assert!(matches!(
            decode_contacts(&Frame::new(Op::Contacts, 2, 16), &[0; 8], &mut out),
            Err(Error::Truncated { .. })
        ));
        assert!(matches!(
            Frame::decode(&encode_release()[..7]),
            Err(Error::Truncated { .. })
        ));
    }
}
