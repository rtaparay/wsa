// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The platform-independent part of `legacy/src/bluetooth/Scanner.{h,cpp}`: what an
//! advertisement looks like to the controller and how WinRT's parsed AD structures become the
//! advertising data of a legacy report. The watcher itself (WinRT
//! `BluetoothLEAdvertisementWatcher`) is the platform's, behind [`crate::LeBackend`].

/// The largest advertising data of a legacy report.
pub const LEGACY_ADV_DATA: usize = 31;

/// One received advertisement or scan response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Advertisement {
    /// 48-bit address.
    pub address: u64,
    pub random_address: bool,
    /// HCI legacy report type (`hci::ADV_IND` ...).
    pub event_type: u8,
    pub rssi: i8,
    /// AD structures: length, type, value - at most 31 bytes.
    pub data: Vec<u8>,
}

/// WinRT hands out the parsed AD structures (type, value); HCI wants them as sent: length, type,
/// value. Legacy reports carry at most 31 bytes, so whole structures that do not fit are dropped.
#[must_use]
pub fn advertising_data<'a>(sections: impl IntoIterator<Item = (u8, &'a [u8])>) -> Vec<u8> {
    let mut out = Vec::with_capacity(LEGACY_ADV_DATA);
    for (kind, value) in sections {
        if value.len() > LEGACY_ADV_DATA - 2 || out.len() + 2 + value.len() > LEGACY_ADV_DATA {
            continue;
        }
        out.push((value.len() + 1) as u8);
        out.push(kind);
        out.extend_from_slice(value);
    }
    out
}

/// The device name in advertising data (Complete or Shortened Local Name), empty when absent.
#[must_use]
pub fn advertised_name(data: &[u8]) -> Vec<u8> {
    let mut shortened = Vec::new();
    let mut i = 0;
    while i + 1 < data.len() {
        let length = usize::from(data[i]);
        if length == 0 || i + 1 + length > data.len() {
            break;
        }
        let kind = data[i + 1];
        let value = &data[i + 2..i + 1 + length];
        if kind == 0x09 {
            return value.to_vec();
        }
        if kind == 0x08 {
            shortened = value.to_vec();
        }
        i += 1 + length;
    }
    shortened
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_that_do_not_fit_are_dropped() {
        let long = [0u8; 30];
        let data = advertising_data([
            (0x01, &[0x06][..]),
            (0xFF, &long[..]),
            (0x09, b"Scale".as_slice()),
            (0x16, &[1; 20]),
        ]);
        assert_eq!(data, [2, 0x01, 0x06, 6, 0x09, b'S', b'c', b'a', b'l', b'e']);
        let full = advertising_data([(0xFF, &[7u8; 29][..])]);
        assert_eq!(full.len(), 31);
    }

    #[test]
    fn names_from_advertising_data() {
        assert_eq!(advertised_name(&[2, 1, 6, 4, 0x08, b'a', b'b', b'c']), b"abc");
        assert_eq!(advertised_name(&[3, 0x08, b'x', b'y', 3, 0x09, b'X', b'Y']), b"XY");
        assert_eq!(advertised_name(&[9, 0x09, b'x']), b""); // overlong structure
        assert_eq!(advertised_name(&[0, 0x09, b'x']), b"");
        assert_eq!(advertised_name(&[]), b"");
    }
}
