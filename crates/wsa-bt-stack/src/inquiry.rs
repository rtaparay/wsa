// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The platform-independent part of `legacy/src/bluetooth/Inquiry.{h,cpp}`: a classic device as
//! Windows' device watcher reports it, the address text it carries and the class of device built
//! from its property bits. The watcher itself is the platform's, behind
//! [`crate::ClassicBackend`]; the HCI side (inquiry results) is in [`crate::Controller`].

/// A classic device found by Windows' inquiry or paired with Windows and in reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub address: u64,
    pub class_of_device: u32,
    /// Windows does not always know it (-70 then).
    pub rssi: i8,
    /// UTF-8.
    pub name: Vec<u8>,
    pub paired: bool,
}

impl Default for DiscoveredDevice {
    fn default() -> Self {
        Self {
            address: 0,
            class_of_device: 0,
            rssi: -70,
            name: Vec::new(),
            paired: false,
        }
    }
}

/// The service class bits of the class of device, by bit position, with the WinRT property that
/// carries each (System.Devices.Aep.Bluetooth.Cod.Services.*).
pub const SERVICE_BITS: [(u32, &str); 9] = [
    (13, "LimitedDiscovery"),
    (16, "Positioning"),
    (17, "Networking"),
    (18, "Rendering"),
    (19, "Capturing"),
    (20, "ObjectXfer"),
    (21, "Audio"),
    (22, "Telephony"),
    (23, "Information"),
];

/// "24:d3:37:65:60:a3" (or with '-') -> 0x24D3376560A3; `None` when it is not an address.
#[must_use]
pub fn parse_address(text: &str) -> Option<u64> {
    let mut value = 0u64;
    let mut digits = 0;
    for c in text.chars() {
        if c == ':' || c == '-' {
            continue;
        }
        let digit = c.to_digit(16)?;
        value = (value << 4) | u64::from(digit);
        digits += 1;
        if digits > 12 {
            return None;
        }
    }
    (digits == 12 && value != 0).then_some(value)
}

/// The class of device from its major and minor class and the service bits that are set
/// (positions as in [`SERVICE_BITS`]).
#[must_use]
pub fn class_of_device(major: u16, minor: u16, services: impl IntoIterator<Item = u32>) -> u32 {
    let mut cod = (u32::from(major & 0x1F) << 8) | (u32::from(minor & 0x3F) << 2);
    for bit in services {
        if bit < 24 {
            cod |= 1 << bit;
        }
    }
    cod
}

/// What Windows reports as signal strength, as an HCI RSSI.
#[must_use]
pub fn clamp_rssi(signal: i32) -> i8 {
    signal.clamp(-127, 20) as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse_address("24:d3:37:65:60:a3"), Some(0x24D3_3765_60A3));
        assert_eq!(parse_address("24-D3-37-65-60-A3"), Some(0x24D3_3765_60A3));
        assert_eq!(parse_address("24:d3:37:65:60"), None);
        assert_eq!(parse_address("24:d3:37:65:60:a3:00"), None);
        assert_eq!(parse_address("zz:d3:37:65:60:a3"), None);
        assert_eq!(parse_address("00:00:00:00:00:00"), None);
    }

    #[test]
    fn class_bits() {
        // Phone (major 2), smartphone (minor 3), telephony and networking services.
        assert_eq!(class_of_device(2, 3, [22, 17]), 0x42020C);
        assert_eq!(class_of_device(0xFF, 0xFF, [30]), 0x1FFC);
        assert_eq!(clamp_rssi(-200), -127);
        assert_eq!(clamp_rssi(50), 20);
    }
}
