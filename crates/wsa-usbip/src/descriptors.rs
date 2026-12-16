// WSA-Next © 2026 Marek Wesołowski - wesmar
//! USB descriptors: the synthesized FIDO HID and CDC-ACM sets, and the descriptor logic of a
//! real WinUSB device (`legacy/src/usb/WinUsbDevice.cpp` without the WinUSB calls).

use crate::wire::SetupPacket;
use crate::wsu1::Speed;

/// FIDO HID report descriptor: usage page 0xF1D0, usage 1, unnumbered 64-byte reports.
/// No report ID on the USB bus; HIDClass prepends a zero report ID to each Windows I/O.
pub const HID_REPORT: [u8; 29] = [
    0x06, 0xd0, 0xf1, 0x09, 1, 0xa1, 1, 0x09, 0x20, 0x15, 0, 0x26, 0xff, 0, 0x75, 8, 0x95, 64, 0x81, 2, 0x09, 0x21,
    0x75, 8, 0x95, 64, 0x91, 2, 0xc0,
];

/// Full-speed configuration of the synthesized FIDO interface: one HID interface with an
/// interrupt IN (0x81) and OUT (0x01) endpoint of 64 bytes.
pub const HID_CONFIG: [u8; 41] = [
    9,
    2,
    41,
    0,
    1,
    1,
    0,
    0x80,
    50,
    9,
    4,
    0,
    0,
    2,
    3,
    0,
    0,
    0,
    9,
    0x21,
    0x11,
    1,
    0,
    1,
    0x22,
    HID_REPORT.len() as u8,
    0,
    7,
    5,
    0x81,
    3,
    64,
    0,
    5,
    7,
    5,
    1,
    3,
    64,
    0,
    5,
];

/// Full-speed configuration of the synthesized CDC-ACM function: a communication interface
/// with notification endpoint 0x83, and a data interface with bulk 0x82 and 0x02.
pub const CDC_CONFIG: [u8; 67] = [
    9, 2, 67, 0, 2, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 2, 2, 1, 0, 5, 0x24, 0, 0x10, 1, 5, 0x24, 1, 0, 1, 4, 0x24, 2, 2, 5,
    0x24, 6, 0, 1, 7, 5, 0x83, 3, 16, 0, 16, 9, 4, 1, 0, 2, 0x0a, 0, 0, 0, 7, 5, 0x82, 2, 64, 0, 0, 7, 5, 2, 2, 64, 0,
    0,
];

const _: () = assert!(HID_CONFIG.len() == HID_CONFIG[2] as usize && CDC_CONFIG.len() == CDC_CONFIG[2] as usize);

/// The HID class descriptor inside [`HID_CONFIG`].
pub fn hid_class_descriptor() -> &'static [u8] {
    &HID_CONFIG[18..27]
}

const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;

/// Classes never exported raw: all HID (keyboards and mice included), storage, hubs,
/// CDC and CDC data/network, smart cards, video, USB-C Billboard and wireless controllers.
/// Safe HID and serial have their own narrow backends.
pub fn blocked_class(class: u8) -> bool {
    matches!(class, 0x02 | 0x03 | 0x08 | 0x09 | 0x0a | 0x0b | 0x0e | 0x11 | 0xe0)
}

/// Walks the descriptors after a configuration header. Every descriptor must be at least two
/// bytes and fit the buffer; `consume` may stop the walk by returning `false`.
fn walk(mut config: &[u8], mut consume: impl FnMut(&[u8]) -> bool) -> bool {
    while !config.is_empty() {
        if config.len() < 2 || config[0] < 2 || usize::from(config[0]) > config.len() {
            return false;
        }
        let (d, rest) = config.split_at(usize::from(config[0]));
        if !consume(d) {
            return false;
        }
        config = rest;
    }
    true
}

/// `WinUsbDevice::SafeConfiguration`: one well-formed configuration whose interfaces are not
/// in a [`blocked_class`] and whose endpoints are bulk or interrupt only.
pub fn safe_configuration(config: &[u8]) -> bool {
    if config.len() < 9
        || config[0] != 9
        || config[1] != CONFIGURATION
        || usize::from(u16::from_le_bytes([config[2], config[3]])) != config.len()
        || config[4] == 0
        || config[5] == 0
    {
        return false;
    }
    let mut in_interface = false;
    let mut seen = [false; 256];
    let mut interfaces = 0u32;
    walk(&config[9..], |d| match d[1] {
        INTERFACE => {
            if d.len() < 9 || blocked_class(d[5]) {
                return false;
            }
            in_interface = true;
            if d[3] == 0 {
                if seen[usize::from(d[2])] {
                    return false;
                }
                seen[usize::from(d[2])] = true;
                interfaces += 1;
            }
            true
        }
        ENDPOINT => {
            if !in_interface || d.len() < 7 || d[2] & 15 == 0 || d[2] & 0x70 != 0 {
                return false;
            }
            // Reject raw isochronous devices before exposing them.
            matches!(d[3] & 3, 2 | 3)
        }
        DEVICE | CONFIGURATION => false,
        _ => true,
    }) && interfaces == u32::from(config[4])
}

/// Why a WinUSB device cannot be exported raw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawError {
    /// Device descriptor malformed, in a blocked class, or with several configurations.
    DeviceDescriptor,
    /// VID:PID differ from the selected inventory entry.
    Identity,
    /// The configuration failed [`safe_configuration`].
    Configuration,
    /// WinUSB's interfaces do not match the configuration exactly (a partial composite).
    Interfaces,
    /// Speed other than full, high or super.
    Speed,
    /// Two interfaces claim the same endpoint.
    Endpoints,
}

impl core::fmt::Display for RawError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            RawError::DeviceDescriptor => "unsupported device descriptor",
            RawError::Identity => "VID:PID changed",
            RawError::Configuration => "unsafe configuration descriptor",
            RawError::Interfaces => "interfaces do not match the configuration",
            RawError::Speed => "unsupported speed",
            RawError::Endpoints => "endpoint claimed twice",
        })
    }
}

impl std::error::Error for RawError {}

#[derive(Clone, Copy, Debug)]
struct Interface {
    number: u8,
    alternate: u8,
}

/// The exported state of a real WinUSB function: its descriptors, the current alternate
/// setting of each interface and which interface owns each endpoint. Interfaces are named by
/// `bInterfaceNumber`; the platform layer maps those to WinUSB handles.
#[derive(Clone, Debug)]
pub struct RawDevice {
    device: Vec<u8>,
    config: Vec<u8>,
    speed: Speed,
    interfaces: Vec<Interface>,
    pipes: Box<[Option<u8>; 256]>,
}

impl RawDevice {
    /// Validates what `WinUsbDevice::Open` read. `interfaces` are the interface numbers WinUSB
    /// reports, the primary (`WinUsb_Initialize`) handle first; the platform has already put
    /// every interface in alternate setting 0. `winusb_speed` is WinUSB's `DEVICE_SPEED`.
    pub fn new(
        device: &[u8],
        config: &[u8],
        vid: u16,
        pid: u16,
        winusb_speed: u8,
        interfaces: &[u8],
    ) -> Result<Self, RawError> {
        if device.len() != 18 || device[0] != 18 || device[1] != DEVICE || blocked_class(device[4]) || device[17] != 1 {
            return Err(RawError::DeviceDescriptor);
        }
        if u16::from_le_bytes([device[8], device[9]]) != vid || u16::from_le_bytes([device[10], device[11]]) != pid {
            return Err(RawError::Identity);
        }
        if !safe_configuration(config) {
            return Err(RawError::Configuration);
        }
        let mut seen = [false; 256];
        for &number in interfaces {
            if seen[usize::from(number)] {
                return Err(RawError::Interfaces);
            }
            seen[usize::from(number)] = true;
        }
        if interfaces.len() != usize::from(config[4])
            || !walk(&config[9..], |d| d[1] != INTERFACE || seen[usize::from(d[2])])
        {
            return Err(RawError::Interfaces);
        }
        let speed = Speed::from_winusb(winusb_speed).ok_or(RawError::Speed)?;
        let mut raw = Self {
            device: device.to_vec(),
            config: config.to_vec(),
            speed,
            interfaces: interfaces
                .iter()
                .map(|&number| Interface { number, alternate: 0 })
                .collect(),
            pipes: Box::new([None; 256]),
        };
        if !raw.update_pipes() {
            return Err(RawError::Endpoints);
        }
        Ok(raw)
    }

    /// The device descriptor, as read from the hardware.
    pub fn descriptor(&self) -> &[u8] {
        &self.device
    }

    /// The complete configuration descriptor, as read from the hardware.
    pub fn config_descriptor(&self) -> &[u8] {
        &self.config
    }

    /// `bConfigurationValue` of the only configuration.
    pub fn configuration(&self) -> u8 {
        self.config[5]
    }

    /// Linux speed for the preface.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// Interface that owns endpoint address `endpoint` (with 0x80 for IN), in the current
    /// alternate settings.
    pub fn pipe(&self, endpoint: u8) -> Option<u8> {
        self.pipes[usize::from(endpoint)]
    }

    fn primary(&self) -> Option<u8> {
        self.interfaces.first().map(|i| i.number)
    }

    fn interface(&self, number: u8) -> Option<u8> {
        self.interfaces.iter().find(|i| i.number == number).map(|i| i.number)
    }

    /// The interface whose WinUSB handle carries a control request not handled locally.
    /// `wIndex` is truncated to its low byte, as the C++ does.
    pub fn control_target(&self, setup: SetupPacket) -> Option<u8> {
        match setup.request_type & 31 {
            1 => self.interface(setup.index as u8),
            2 => {
                let endpoint = setup.index as u8;
                if endpoint & 15 == 0 {
                    self.primary()
                } else {
                    self.pipe(endpoint)
                }
            }
            0 | 3 => self.primary(),
            _ => None,
        }
    }

    /// `WinUsbDevice::SetAlternate`: refuses an unknown interface or alternate setting, asks
    /// `apply` (WinUSB) to switch, then rebuilds the endpoint map. Returns `false` if any
    /// step fails; as in the C++, an `apply` success is kept even if the map then fails.
    pub fn set_alternate(&mut self, iface: u8, alternate: u8, apply: impl FnOnce(u8, u8) -> bool) -> bool {
        let Some(index) = self.interfaces.iter().position(|i| i.number == iface) else {
            return false;
        };
        let mut known = false;
        walk(&self.config[9..], |d| {
            if d[1] == INTERFACE && d[2] == iface && d[3] == alternate {
                known = true;
            }
            true
        });
        if !known || !apply(iface, alternate) {
            return false;
        }
        self.interfaces[index].alternate = alternate;
        self.update_pipes()
    }

    fn update_pipes(&mut self) -> bool {
        self.pipes.fill(None);
        let interfaces = &self.interfaces;
        let pipes = &mut self.pipes;
        let mut current = None;
        walk(&self.config[9..], |d| {
            if d[1] == INTERFACE {
                current = interfaces
                    .iter()
                    .find(|i| i.number == d[2] && i.alternate == d[3])
                    .map(|i| i.number);
            } else if d[1] == ENDPOINT
                && let Some(owner) = current
            {
                let slot = &mut pipes[usize::from(d[2])];
                if slot.is_some() {
                    return false;
                }
                *slot = Some(owner);
            }
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(vid: u16, pid: u16) -> [u8; 18] {
        let [v0, v1] = vid.to_le_bytes();
        let [p0, p1] = pid.to_le_bytes();
        [18, 1, 0, 2, 0xff, 0, 0, 64, v0, v1, p0, p1, 0, 1, 1, 2, 3, 1]
    }

    // Two interfaces; interface 1 has an alternate setting 1 that moves endpoint 0x83.
    const CONFIG: [u8; 57] = [
        9, 2, 57, 0, 2, 1, 0, 0x80, 50, //
        9, 4, 0, 0, 2, 0xff, 0, 0, 0, 7, 5, 0x81, 2, 64, 0, 0, 7, 5, 0x02, 2, 64, 0, 0, //
        9, 4, 1, 0, 0, 0xff, 0, 0, 0, //
        9, 4, 1, 1, 1, 0xff, 0, 0, 0, 7, 5, 0x83, 3, 16, 0, 4,
    ];

    #[test]
    fn synthetic_descriptors() {
        assert_eq!(HID_CONFIG[25] as usize, HID_REPORT.len());
        assert!(!safe_configuration(&HID_CONFIG)); // HID is blocked raw; it has its own backend
        assert_eq!(hid_class_descriptor()[1], 0x21);
    }

    #[test]
    fn raw_device_maps_pipes_and_alternates() {
        let mut raw = RawDevice::new(&device(1, 2), &CONFIG, 1, 2, 4, &[0, 1]).unwrap();
        assert_eq!(raw.speed(), Speed::Super);
        assert_eq!(raw.configuration(), 1);
        assert_eq!(
            (raw.pipe(0x81), raw.pipe(0x02), raw.pipe(0x83), raw.pipe(0x01)),
            (Some(0), Some(0), None, None)
        );
        assert!(!raw.set_alternate(1, 2, |_, _| true)); // unknown alternate
        assert!(!raw.set_alternate(2, 0, |_, _| true)); // unknown interface
        assert!(!raw.set_alternate(1, 1, |_, _| false)); // WinUSB refused
        assert_eq!(raw.pipe(0x83), None);
        assert!(raw.set_alternate(1, 1, |i, a| i == 1 && a == 1));
        assert_eq!(raw.pipe(0x83), Some(1));
        let to = |request_type, index| {
            raw.control_target(SetupPacket {
                request_type,
                index,
                ..Default::default()
            })
        };
        assert_eq!(to(0x41, 1), Some(1));
        assert_eq!(to(0x41, 0x101), Some(1)); // low byte only
        assert_eq!(to(0x41, 5), None);
        assert_eq!(to(0x42, 0x83), Some(1));
        assert_eq!(to(0x42, 0x80), Some(0));
        assert_eq!(to(0x42, 0x84), None);
        assert_eq!(to(0x40, 9), Some(0));
        assert_eq!(to(0x43, 9), Some(0));
        assert_eq!(to(0x44, 0), None);
    }

    #[test]
    fn raw_device_rejections() {
        let d = device(1, 2);
        assert_eq!(
            RawDevice::new(&d, &CONFIG, 1, 3, 3, &[0, 1]).unwrap_err(),
            RawError::Identity
        );
        assert_eq!(
            RawDevice::new(&d[..17], &CONFIG, 1, 2, 3, &[0, 1]).unwrap_err(),
            RawError::DeviceDescriptor
        );
        let mut hub = d;
        hub[4] = 9;
        assert_eq!(
            RawDevice::new(&hub, &CONFIG, 1, 2, 3, &[0, 1]).unwrap_err(),
            RawError::DeviceDescriptor
        );
        let mut two = d;
        two[17] = 2;
        assert_eq!(
            RawDevice::new(&two, &CONFIG, 1, 2, 3, &[0, 1]).unwrap_err(),
            RawError::DeviceDescriptor
        );
        assert_eq!(
            RawDevice::new(&d, &CONFIG, 1, 2, 3, &[0]).unwrap_err(),
            RawError::Interfaces
        );
        assert_eq!(
            RawDevice::new(&d, &CONFIG, 1, 2, 3, &[0, 0]).unwrap_err(),
            RawError::Interfaces
        );
        assert_eq!(
            RawDevice::new(&d, &CONFIG, 1, 2, 3, &[0, 2]).unwrap_err(),
            RawError::Interfaces
        );
        assert_eq!(
            RawDevice::new(&d, &CONFIG, 1, 2, 1, &[0, 1]).unwrap_err(),
            RawError::Speed
        );
        let mut config = CONFIG;
        config[14] = 8;
        assert_eq!(
            RawDevice::new(&d, &config, 1, 2, 3, &[0, 1]).unwrap_err(),
            RawError::Configuration
        );
        let mut shared = CONFIG;
        shared[27] = 0x81; // interface 0 claims 0x81 twice
        assert_eq!(
            RawDevice::new(&d, &shared, 1, 2, 3, &[0, 1]).unwrap_err(),
            RawError::Endpoints
        );
        assert_eq!(RawError::Speed.to_string(), "unsupported speed");
    }

    #[test]
    fn safe_configuration_edges() {
        assert!(safe_configuration(&CONFIG));
        assert!(!safe_configuration(&CONFIG[..8]));
        let mut c = CONFIG;
        c[2] = 56; // wTotalLength mismatch
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[4] = 3; // interface count mismatch
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[5] = 0; // configuration value 0
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[20] = 0x80; // endpoint number 0
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[20] = 0x91; // reserved bits
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[19] = 2; // embedded configuration descriptor
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[18] = 1; // descriptor shorter than its header
        assert!(!safe_configuration(&c));
        let mut c = CONFIG;
        c[18] = 6; // endpoint descriptor too short
        assert!(!safe_configuration(&c));
        // An endpoint before any interface.
        let mut early = vec![9, 2, 25, 0, 1, 1, 0, 0x80, 50, 7, 5, 0x81, 2, 64, 0, 0];
        early.extend_from_slice(&[9, 4, 0, 0, 1, 0xff, 0, 0, 0]);
        assert!(!safe_configuration(&early));
        // Two alternate-0 descriptors for one interface.
        let dup = [
            9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xff, 0, 0, 0, 9, 4, 0, 0, 0, 0xff, 0, 0, 0,
        ];
        assert!(!safe_configuration(&dup));
        // Unknown class-specific descriptors are skipped.
        let extra = [9, 2, 21, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xff, 0, 0, 0, 3, 0x24, 0];
        assert!(safe_configuration(&extra));
    }
}
