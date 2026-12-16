// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSSM`: Android's storage as a drive in Windows (`wsa-smbd` and the kernel's SMB server).
//!
//! Spec: `android/device/wsa/wsa_x86_64/smb/protocol.h` (namespace `wsa::smb`); the Windows side
//! (`legacy/src/host/Share.h`, `Share.cpp:35-45,297-307`) repeats the constants. From `protocol.h`:
//!
//! Android's storage as a drive in Windows: what WSA-Rust on Windows (src/host/Share.cpp) and
//! wsa-smbd say over vsock port "WSSM". Only the Windows host may connect (peer CID 2).
//!
//! Every connection starts with a magic (uint32, little-endian):
//! - kControlMagic, then the 16-byte NT hash of the share's password and the server SID's 12 bytes
//!   (kServerSidSize; the three sub-authorities after S-1-5-21, derived on Windows apart from the
//!   password: clients see the SID, and it must say nothing of the hash): the drive is on. The
//!   daemon starts the kernel's SMB server the first time and answers kStarted or kNotStarted (a
//!   kernel without ksmbd). The host keeps the connection open while the drive is on; its end turns
//!   the account off (a newer control connection replaces an older one).
//! - kDataMagic: one SMB connection of Windows, relayed both ways to the server on `[::1]:445`
//!   until either side ends. Refused (closed) while no control connection is open.

use crate::wire::Reader;
use crate::{port, wire_magic, Error};

/// vsock port `wsa-smbd` listens on (`smb/protocol.h:20`; `Share.h:25`).
pub const PORT: u32 = port(b"WSSM");
/// `'S','M','B','C'`: a control connection (`smb/protocol.h:21`; `Share.cpp:35`).
pub const CONTROL_MAGIC: u32 = wire_magic(b"SMBC");
/// `'S','M','B','D'`: a data connection (`smb/protocol.h:22`; `Share.cpp:36`).
pub const DATA_MAGIC: u32 = wire_magic(b"SMBD");
/// Bytes of the NT hash: MD4 of the UTF-16LE password (`smb/protocol.h:25`).
pub const PASSWORD_HASH_SIZE: usize = 16;
/// Bytes of the server SID's three sub-authorities (`smb/protocol.h:26`; `Share.cpp:45`).
pub const SERVER_SID_SIZE: usize = 12;
/// The account Windows signs in with (`smb/protocol.h:29`; `Share.cpp:38`).
pub const ACCOUNT: &str = "wsa-next";
/// The share Windows maps (`smb/protocol.h:30`).
pub const SHARE: &str = "Android";
/// The bytes that open a data connection.
pub const DATA_HELLO: [u8; 4] = DATA_MAGIC.to_le_bytes();

wire_enum! {
    /// The daemon's one-byte answer to a control connection (`smb/protocol.h:23-24`; `Share.cpp:37`).
    pub enum Reply: u8 as "WSSM reply" {
        /// The kernel's SMB server runs.
        Started = b'K',
        /// Not started (a kernel without ksmbd).
        NotStarted = b'E',
    }
}

wire_enum! {
    /// What a connection is, by its first four bytes.
    pub enum ConnectionKind: u32 as "WSSM magic" {
        /// [`CONTROL_MAGIC`], a [`ControlHello`] follows.
        Control = CONTROL_MAGIC,
        /// [`DATA_MAGIC`], SMB follows.
        Data = DATA_MAGIC,
    }
}

impl ConnectionKind {
    /// Reads the magic that starts a connection.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let magic = Reader::new(bytes).u32()?;
        Self::try_from(magic).map_err(|_| Error::BadMagic {
            expected: CONTROL_MAGIC,
            found: magic,
        })
    }
}

/// host -> daemon at the start of a control connection: [`CONTROL_MAGIC`], the NT hash and the
/// server SID's sub-authorities (`Share.cpp:299-302`; `smbd.cpp:748-749`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlHello {
    /// The NT hash of the share's password.
    pub password_hash: [u8; PASSWORD_HASH_SIZE],
    /// The three sub-authorities after S-1-5-21, little-endian u32 each.
    pub server_sid: [u8; SERVER_SID_SIZE],
}

impl ControlHello {
    /// Bytes on the wire, the magic included.
    pub const SIZE: usize = 4 + PASSWORD_HASH_SIZE + SERVER_SID_SIZE;

    /// The message's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&CONTROL_MAGIC.to_le_bytes());
        out[4..4 + PASSWORD_HASH_SIZE].copy_from_slice(&self.password_hash);
        out[4 + PASSWORD_HASH_SIZE..].copy_from_slice(&self.server_sid);
        out
    }

    /// Reads the message, checking the magic.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        crate::wire::magic(CONTROL_MAGIC, r.u32()?)?;
        Ok(Self {
            password_hash: r.array()?,
            server_sid: r.array()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_534D); // android/.../smb/protocol.h:20; legacy/src/host/Share.h:25
        assert_eq!(CONTROL_MAGIC, 0x4342_4D53); // smb/protocol.h:21; Share.cpp:35
        assert_eq!(DATA_MAGIC, 0x4442_4D53); // smb/protocol.h:22; Share.cpp:36
        assert_eq!((Reply::Started.raw(), Reply::NotStarted.raw()), (b'K', b'E')); // smb/protocol.h:23-24
        assert_eq!(PASSWORD_HASH_SIZE, 16); // smb/protocol.h:25
        assert_eq!(SERVER_SID_SIZE, 12); // smb/protocol.h:26; Share.cpp:45
        assert_eq!((ACCOUNT, SHARE), ("wsa-next", "Android")); // smb/protocol.h:29-30
    }

    #[test]
    fn sizes() {
        assert_eq!(ControlHello::SIZE, 32); // Share.cpp:299: sizeof kControlMagic + 16 + kSidSize
        assert_eq!(DATA_HELLO, *b"SMBD");
    }

    #[test]
    fn round_trip() {
        let hello = ControlHello {
            password_hash: [0xAB; 16],
            server_sid: [1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0],
        };
        let bytes = hello.encode();
        assert_eq!(&bytes[..4], b"SMBC");
        assert_eq!(ControlHello::decode(&bytes), Ok(hello));
        assert_eq!(ConnectionKind::decode(&bytes), Ok(ConnectionKind::Control));
        assert_eq!(ConnectionKind::decode(&DATA_HELLO), Ok(ConnectionKind::Data));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(ConnectionKind::decode(b"SMBX"), Err(Error::BadMagic { .. })));
        assert!(matches!(ControlHello::decode(&DATA_HELLO), Err(Error::BadMagic { .. })));
        let bytes = ControlHello {
            password_hash: [0; 16],
            server_sid: [0; 12],
        }
        .encode();
        assert_eq!(
            ControlHello::decode(&bytes[..31]),
            Err(Error::Truncated {
                needed: 32,
                available: 31
            })
        );
        assert!(Reply::try_from(b'X').is_err());
    }
}
