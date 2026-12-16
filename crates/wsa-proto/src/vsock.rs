// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Addressing shared by every bridge: the Hyper-V service GUID of a vsock port and the host's CID.
//!
//! From `legacy/src/host/Guest.cpp:27-31` (`ServiceGuid`): "vsock port P of a Linux guest = Hyper-V
//! service `PPPPPPPP-FACB-11E6-BD58-64006A7986D3`". The Windows side registers and connects to that
//! service; the Android side listens on `AF_VSOCK` port P with `VMADDR_CID_ANY`.
//!
//! Several Android daemons take connections from the Windows host only: "peer CID 2"
//! (`smb/protocol.h:3`, `folders/protocol.h:3`, `elevate/protocol.h:207,285,315`).

use core::fmt;

/// The CID of the Windows host as Android's vsock sees it (`VMADDR_CID_HOST`): daemons that take
/// the host only check that the peer's CID is this.
pub const HOST_CID: u32 = 2;

/// `Data2` of every Hyper-V socket service GUID of a Linux guest's vsock port.
pub const SERVICE_DATA2: u16 = 0xFACB;
/// `Data3` of every Hyper-V socket service GUID of a Linux guest's vsock port.
pub const SERVICE_DATA3: u16 = 0x11E6;
/// `Data4` of every Hyper-V socket service GUID of a Linux guest's vsock port.
pub const SERVICE_DATA4: [u8; 8] = [0xBD, 0x58, 0x64, 0x00, 0x6A, 0x79, 0x86, 0xD3];

/// A Windows `GUID`, field by field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Guid {
    /// `Data1`.
    pub data1: u32,
    /// `Data2`.
    pub data2: u16,
    /// `Data3`.
    pub data3: u16,
    /// `Data4`.
    pub data4: [u8; 8],
}

impl Guid {
    /// The 16 bytes of the `GUID` as Windows keeps it in memory (`Data1..3` little-endian).
    #[must_use]
    pub fn to_bytes_le(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..4].copy_from_slice(&self.data1.to_le_bytes());
        out[4..6].copy_from_slice(&self.data2.to_le_bytes());
        out[6..8].copy_from_slice(&self.data3.to_le_bytes());
        out[8..].copy_from_slice(&self.data4);
        out
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = &self.data4;
        write!(
            f,
            "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            self.data1, self.data2, self.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
        )
    }
}

/// The Hyper-V socket service of vsock port `port` in WSA's Linux guest.
#[must_use]
pub const fn service_guid(port: u32) -> Guid {
    Guid {
        data1: port,
        data2: SERVICE_DATA2,
        data3: SERVICE_DATA3,
        data4: SERVICE_DATA4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    #[test]
    fn service_guid_matches_guest_cpp() {
        // legacy/src/host/Guest.cpp:31: GUID{port, 0xFACB, 0x11E6, {0xBD, 0x58, 0x64, 0x00, 0x6A, 0x79, 0x86, 0xD3}}
        let g = service_guid(crate::nfc::PORT);
        assert_eq!(g.to_string(), "57534E46-FACB-11E6-BD58-64006A7986D3");
        assert_eq!(g.to_bytes_le()[..4], [0x46, 0x4E, 0x53, 0x57]);
        assert_eq!(g.to_bytes_le()[8..], SERVICE_DATA4);
        assert_eq!(HOST_CID, 2);
    }
}
