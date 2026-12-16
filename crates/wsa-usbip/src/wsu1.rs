// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The 16-byte WSU1 preface that opens each WSUB stream, and the guest's handoff decision.
//!
//! Host side: `Session::Run` in `legacy/src/usb/Exporter.cpp` sends the preface and waits for
//! a one-byte acknowledgement. Guest side: `android/device/wsa/wsa_x86_64/usb/session.cpp`
//! validates the preface, picks a free VHCI port from `vhci_hcd.0/status`, replies, and hands
//! the same stream to VHCI with one line written to `attach`. Only USB/IP follows.

use core::time::Duration;

/// AF_HYPERV / AF_VSOCK port of the stream, `"WSUB"`.
pub const PORT: u32 = 0x5753_5542;
/// Size of the preface.
pub const PREFACE_LEN: usize = 16;
/// ASCII magic at the start of the preface.
pub const MAGIC: [u8; 4] = *b"WSU1";
/// Guest reply: ready for handoff (not yet connected).
pub const ACK_READY: u8 = 0;
/// Guest reply: request refused.
pub const ACK_REJECT: u8 = 1;
/// The guest bounds the whole preface, not each read, to this.
pub const GUEST_PREFACE_TIMEOUT: Duration = Duration::from_secs(3);
/// The host waits this long for the acknowledgement byte.
pub const HOST_ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// After the acknowledgement the guest must select a configuration within this time.
pub const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(15);
/// Bound on each blocking host send.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// The logical device id in the preface (same value as [`crate::wire::DEVICE_ID`]).
pub const DEVICE_ID: u32 = crate::wire::DEVICE_ID;

/// Linux `enum usb_device_speed` values the importer accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Speed {
    /// `USB_SPEED_FULL`.
    Full = 2,
    /// `USB_SPEED_HIGH`.
    High = 3,
    /// `USB_SPEED_SUPER`.
    Super = 5,
}

impl Speed {
    /// Maps a Linux speed number; anything else is refused.
    pub fn from_linux(value: u32) -> Option<Self> {
        match value {
            2 => Some(Speed::Full),
            3 => Some(Speed::High),
            5 => Some(Speed::Super),
            _ => None,
        }
    }

    /// Maps WinUSB's `DEVICE_SPEED` (SuperSpeed is reported as 4).
    pub fn from_winusb(value: u8) -> Option<Self> {
        Self::from_linux(u32::from(if value == 4 { 5 } else { value }))
    }

    /// The Linux speed number.
    pub fn linux(self) -> u32 {
        self as u32
    }
}

/// Encodes the host's preface: magic, device id, speed and a reserved zero, all big endian.
pub fn encode_preface(speed: Speed) -> [u8; PREFACE_LEN] {
    let mut p = [0u8; PREFACE_LEN];
    p[..4].copy_from_slice(&MAGIC);
    p[4..8].copy_from_slice(&DEVICE_ID.to_be_bytes());
    p[8..12].copy_from_slice(&speed.linux().to_be_bytes());
    p
}

/// Why the guest refused a preface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefaceError {
    /// The stream ended or timed out before 16 bytes arrived.
    Truncated(usize),
    /// Not `WSU1`.
    BadMagic,
    /// Device id is not `0x00010001`.
    WrongDevice(u32),
    /// Reserved word is not zero.
    Reserved(u32),
    /// Speed is not 2, 3 or 5.
    BadSpeed(u32),
}

impl core::fmt::Display for PrefaceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PrefaceError::Truncated(n) => write!(f, "preface truncated after {n} bytes"),
            PrefaceError::BadMagic => f.write_str("preface magic is not WSU1"),
            PrefaceError::WrongDevice(d) => write!(f, "unknown device id {d:#x}"),
            PrefaceError::Reserved(r) => write!(f, "reserved word {r:#x} is not zero"),
            PrefaceError::BadSpeed(s) => write!(f, "unsupported speed {s}"),
        }
    }
}

impl std::error::Error for PrefaceError {}

/// Validates a complete preface, in the order of `ReadRequest()` in session.cpp.
pub fn parse_preface(p: &[u8; PREFACE_LEN]) -> Result<Speed, PrefaceError> {
    let word = |i: usize| u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
    if p[..4] != MAGIC {
        return Err(PrefaceError::BadMagic);
    }
    if word(4) != DEVICE_ID {
        return Err(PrefaceError::WrongDevice(word(4)));
    }
    if word(12) != 0 {
        return Err(PrefaceError::Reserved(word(12)));
    }
    Speed::from_linux(word(8)).ok_or(PrefaceError::BadSpeed(word(8)))
}

/// Collects exactly [`PREFACE_LEN`] bytes and never consumes a byte beyond them: VHCI owns
/// everything after the preface.
#[derive(Clone, Debug, Default)]
pub struct PrefaceReader {
    bytes: [u8; PREFACE_LEN],
    len: usize,
}

impl PrefaceReader {
    /// An empty reader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes bytes from `input` and returns how many were consumed (at most what is missing).
    pub fn push(&mut self, input: &[u8]) -> usize {
        let n = input.len().min(PREFACE_LEN - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&input[..n]);
        self.len += n;
        n
    }

    /// Bytes still missing.
    pub fn missing(&self) -> usize {
        PREFACE_LEN - self.len
    }

    /// The verdict. Call when complete, or at EOF or timeout to get [`PrefaceError::Truncated`].
    pub fn finish(&self) -> Result<Speed, PrefaceError> {
        if self.len < PREFACE_LEN {
            return Err(PrefaceError::Truncated(self.len));
        }
        parse_preface(&self.bytes)
    }
}

/// Number of VHCI ports: eight high-speed ports, then eight SuperSpeed ports.
pub const VHCI_PORTS: u32 = 16;
const VDEV_ST_NULL: u32 = 4;
const STATUS_LINE_MAX: usize = 127; // fgets(row, 128): a longer row has no '\n' in the buffer

/// Parses `vhci_hcd.0/status` and returns the port to attach to, or `None` unless the one
/// controller is completely idle (a second device is refused even while the first one is
/// still enumerating or disconnecting). SuperSpeed uses port 8, the others port 0.
pub fn free_port(status: &str, speed: Speed) -> Option<u32> {
    let mut lines = status.split_inclusive('\n');
    let header = lines.next()?;
    if !header.starts_with("hub port sta ") || header.len() > STATUS_LINE_MAX {
        return None;
    }
    for i in 0..VHCI_PORTS {
        let row = lines.next()?;
        if !row.ends_with('\n') || row.len() > STATUS_LINE_MAX {
            return None;
        }
        let (hub, port, state) = scan_row(row)?;
        if hub != if i < 8 { "hs" } else { "ss" } || port != i || state != VDEV_ST_NULL {
            return None;
        }
    }
    if lines.next().is_some() {
        return None;
    }
    Some(if speed == Speed::Super { 8 } else { 0 })
}

/// `sscanf(row, "%2s %4u %3u", ...)`, digits only (no sign).
fn scan_row(row: &str) -> Option<(&str, u32, u32)> {
    let row = row.trim_start();
    let hub_len = row
        .char_indices()
        .take_while(|(_, c)| !c.is_whitespace())
        .take(2)
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let (hub, rest) = row.split_at(hub_len);
    let (port, rest) = scan_unsigned(rest, 4)?;
    let (state, _) = scan_unsigned(rest, 3)?;
    Some((hub, port, state))
}

fn scan_unsigned(s: &str, width: usize) -> Option<(u32, &str)> {
    let s = s.trim_start();
    let digits = s.bytes().take(width).take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    Some((s[..digits].parse().ok()?, &s[digits..]))
}

/// The line written to VHCI's `attach` file: port, stream descriptor, device id and speed.
pub fn attach_line(port: u32, fd: i32, speed: Speed) -> String {
    format!("{port} {fd} {DEVICE_ID} {}\n", speed.linux())
}

/// What the guest does with one stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handoff {
    /// Byte to send back: [`ACK_READY`] or [`ACK_REJECT`]. It is queued before the attach
    /// write, because VHCI may send its first URB from inside that write.
    pub reply: u8,
    /// Port and speed to attach, when ready.
    pub attach: Option<(u32, Speed)>,
}

/// Decides the handoff from the preface and the VHCI status text (`None` if it could not be
/// read). The caller must still send [`ACK_REJECT`] instead if it cannot open the `attach`
/// file (`O_WRONLY | O_CLOEXEC | O_NOFOLLOW`). After [`ACK_READY`] a failure of the attach
/// write itself is signalled by EOF, not by another reply.
pub fn decide(preface: Result<Speed, PrefaceError>, status: Option<&str>) -> Handoff {
    let port = preface.ok().and_then(|speed| Some((free_port(status?, speed)?, speed)));
    Handoff {
        reply: if port.is_some() { ACK_READY } else { ACK_REJECT },
        attach: port,
    }
}
