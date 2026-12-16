// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One row of the USB inventory and what is derived from it without Windows calls: `Device.h`,
//! `PublicId`, `Label` and `ParseIds` of `legacy/src/usb/Inventory.cpp`, the protected-device
//! rules of `RawEligible`, and the command line's selection by public ID (`UsbCommand` in
//! `legacy/src/app/Cli.cpp`).

use wsa_lang::ids;
pub use wsa_usbip::host::{Kind, State, can_attach};

/// One USB interface (or a whole device that cannot be shared) as the inventory lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// What can be done with it.
    pub kind: Kind,
    /// Device interface path to open (FIDO, serial, WinUSB), the instance ID for
    /// [`Kind::NeedsDriver`], empty for [`Kind::Blocked`]. May contain a serial number: never
    /// display or log it.
    pub path: String,
    /// Display name.
    pub name: String,
    /// `DEVPKEY_Device_LocationInfo` of the USB device ("Port_#0001.Hub_#0002").
    pub location: String,
    /// Vendor ID.
    pub vid: u16,
    /// Product ID.
    pub pid: u16,
    /// PnP instance ID of the node that owns `path` (the USB device for WinUSB and
    /// driver changes, the HID or COM node otherwise).
    pub instance: String,
    /// `DEVPKEY_Device_Manufacturer` of the USB device.
    pub manufacturer: String,
    /// `DEVPKEY_Device_BusReportedDeviceDesc` of the USB device (the product string).
    pub product: String,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            kind: Kind::Blocked,
            path: String::new(),
            name: String::new(),
            location: String::new(),
            vid: 0,
            pid: 0,
            instance: String::new(),
            manufacturer: String::new(),
            product: String::new(),
        }
    }
}

/// The connection as the GUI and the command line see it (`WN::Usb::Status`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// [`State::Offline`] when no background host answers.
    pub state: State,
    /// The attached interface's path while connecting or connected, empty otherwise.
    pub path: String,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: State::Offline,
            path: String::new(),
        }
    }
}

/// `towupper` of the C locale (the CRT the C++ used): ASCII letters only.
fn ascii_upper16(c: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&c) {
        c - 32
    } else {
        c
    }
}

/// `PublicId`: a stable 16-hex-digit ID (64-bit FNV-1a over the upper-cased UTF-16 units) of
/// the instance ID (WinUSB, needs-driver and pathless rows) or of the interface path. The path
/// may contain a serial number, so it is never shown; this ID is.
#[must_use]
pub fn public_id(device: &Device) -> String {
    let physical = matches!(device.kind, Kind::WinUsb | Kind::NeedsDriver) || device.path.is_empty();
    let source = if physical { &device.instance } else { &device.path };
    let mut id: u64 = 0xcbf2_9ce4_8422_2325;
    for c in source.encode_utf16() {
        id ^= u64::from(ascii_upper16(c));
        id = id.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{id:016X}")
}

/// `Label`: the string id of a kind's label.
#[must_use]
pub fn label(kind: Kind) -> u32 {
    match kind {
        Kind::WinUsb => ids::IDS_USB_WINUSB,
        Kind::NeedsDriver => ids::IDS_USB_NEEDS_DRIVER,
        Kind::Fido => ids::IDS_USB_FIDO,
        Kind::Serial => ids::IDS_USB_SERIAL,
        Kind::Blocked => ids::IDS_USB_BLOCKED,
    }
}

/// The command line's state word (`usb --status`).
#[must_use]
pub fn state_label(state: State) -> &'static str {
    match state {
        State::Offline => "offline",
        State::Idle => "idle",
        State::Connecting => "connecting",
        State::Connected => "connected",
        State::Failed => "failed",
    }
}

/// `usb --list` line: `<id>  VVVV:PPPP  <label>  <name>`.
#[must_use]
pub fn list_line(device: &Device, label_text: &str) -> String {
    format!(
        "{}  {:04X}:{:04X}  {}  {}",
        public_id(device),
        device.vid,
        device.pid,
        label_text,
        device.name
    )
}

/// Whether `usb --list` shows a row: blocked rows only with `--all` or when a driver backup
/// exists for them (`has_backup` is asked only for blocked rows).
pub fn listed(device: &Device, all: bool, has_backup: impl FnOnce(&Device) -> bool) -> bool {
    device.kind != Kind::Blocked || all || has_backup(device)
}

/// The row whose public ID is `id` (case-insensitive); `None` when there is none or more than
/// one ("USB device ID not found or ambiguous").
#[must_use]
pub fn select<'a>(devices: &'a [Device], id: &str) -> Option<&'a Device> {
    let id = id.to_ascii_lowercase();
    let mut matches = devices.iter().filter(|d| public_id(d).to_ascii_lowercase() == id);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// `ParseIds`: VID and PID of `VID_vvvv&PID_pppp[&...]` (upper-case hexadecimal, as the
/// enumerator upper-cases the ID first). `None` when the part has another shape; a VID of 0 is
/// returned too (the caller treats it as "no device").
#[must_use]
pub fn parse_ids(part: &str) -> Option<(u16, u16)> {
    let units: Vec<u16> = part.encode_utf16().collect();
    let text = |from: usize, to: usize| String::from_utf16(&units[from..to]).ok();
    if units.len() < 17
        || text(0, 4).as_deref() != Some("VID_")
        || text(8, 13).as_deref() != Some("&PID_")
        || (units.len() > 17 && units[17] != u16::from(b'&'))
    {
        return None;
    }
    let digit = |c: u16| match c {
        0x30..=0x39 => Some(c - 0x30),
        0x41..=0x46 => Some(c - 0x41 + 10),
        _ => None,
    };
    let (mut vid, mut pid) = (0u16, 0u16);
    for i in 0..4 {
        vid = vid * 16 + digit(units[i + 4])?;
        pid = pid * 16 + digit(units[i + 13])?;
    }
    Some((vid, pid))
}

/// Upper-case mapping of `CompareStringOrdinal(..., TRUE)`: the simple (one-to-one) upper case
/// of each character; characters whose upper case is longer stay as they are.
fn ordinal_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// `Same`: `CompareStringOrdinal` ignoring case.
#[must_use]
pub fn same(a: &str, b: &str) -> bool {
    a.chars().map(ordinal_upper).eq(b.chars().map(ordinal_upper))
}

/// `_wcsicmp` of the C locale: equal ignoring ASCII case.
#[must_use]
pub fn equal_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Driver services never offered for a raw driver change: hubs, composite parents, storage,
/// HID and Bluetooth radios.
pub const EXCLUDED_SERVICES: [&str; 7] = [
    "USBHUB", "USBHUB3", "USBCCGP", "USBSTOR", "UASPStor", "HidUsb", "BTHUSB",
];

/// Setup classes never offered for a raw driver change.
pub const EXCLUDED_CLASSES: [&str; 11] = [
    "Keyboard",
    "Mouse",
    "DiskDrive",
    "Volume",
    "Net",
    "HIDClass",
    "Bluetooth",
    "SmartCardReader",
    "Image",
    "Camera",
    "Media",
];

/// What the compatible IDs of a USB device say about a driver change (`RawEligible`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassVerdict {
    /// A protected class (HID, storage, hub, CDC, CDC data, video, Billboard, wireless).
    Protected,
    /// Vendor-specific (`Class_FF`) or USB Test & Measurement (`Class_FE&SubClass_03`).
    Allowed,
    /// Neither: only an existing WinUSB binding makes it eligible.
    Unknown,
}

/// `RawEligible`'s compatible-ID loop, in order: a protected class ends it at once.
#[must_use]
pub fn class_verdict<S: AsRef<str>>(compatible_ids: &[S]) -> ClassVerdict {
    let mut allowed = false;
    for id in compatible_ids {
        let id = id.as_ref();
        let units: Vec<u16> = id.encode_utf16().collect();
        let sub = |from: usize, to: usize| String::from_utf16_lossy(&units[from..to]);
        if units.len() < 12 || !same(&sub(0, 10), "USB\\Class_") {
            continue;
        }
        let code = sub(10, 12);
        if ["03", "08", "09", "02", "0A", "0E", "11", "E0"]
            .iter()
            .any(|c| same(&code, c))
        {
            return ClassVerdict::Protected;
        }
        if same(&code, "FF") || (units.len() >= 24 && same(&sub(0, 24), "USB\\Class_FE&SubClass_03")) {
            allowed = true;
        }
    }
    if allowed {
        ClassVerdict::Allowed
    } else {
        ClassVerdict::Unknown
    }
}

/// The parts of `RawEligible` that read the node's properties: service and setup class not
/// excluded, no child node, surprise removal expected, and an allowed class or WinUSB already.
#[must_use]
pub fn raw_eligible<S: AsRef<str>>(
    service: &str,
    class: &str,
    has_child: bool,
    removal_policy: Option<u32>,
    compatible_ids: &[S],
) -> bool {
    /// `CM_REMOVAL_POLICY_EXPECT_SURPRISE_REMOVAL`.
    const SURPRISE_REMOVAL: u32 = 3;
    if EXCLUDED_SERVICES.iter().any(|s| same(service, s)) || EXCLUDED_CLASSES.iter().any(|c| same(c, class)) {
        return false;
    }
    if has_child || removal_policy != Some(SURPRISE_REMOVAL) {
        return false;
    }
    match class_verdict(compatible_ids) {
        ClassVerdict::Protected => false,
        ClassVerdict::Allowed => true,
        ClassVerdict::Unknown => same(service, "WinUSB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: Kind, path: &str, instance: &str) -> Device {
        Device {
            kind,
            path: path.into(),
            instance: instance.into(),
            ..Device::default()
        }
    }

    #[test]
    fn public_id_hashes_the_right_source() {
        // FNV-1a of "" is the offset basis.
        assert_eq!(public_id(&row(Kind::Blocked, "", "")), "CBF29CE484222325");
        let winusb = row(
            Kind::WinUsb,
            r"\\?\usb#vid_1234&pid_5678#serial#{guid}",
            r"USB\VID_1234&PID_5678\SERIAL",
        );
        let same_instance = row(Kind::NeedsDriver, "other", r"usb\vid_1234&pid_5678\serial");
        assert_eq!(
            public_id(&winusb),
            public_id(&same_instance),
            "instance, case-insensitive"
        );
        let fido = row(Kind::Fido, r"\\?\hid#a", r"HID\A");
        let fido_upper = row(Kind::Fido, r"\\?\HID#A", r"other");
        assert_eq!(public_id(&fido), public_id(&fido_upper), "path, case-insensitive");
        assert_ne!(public_id(&fido), public_id(&row(Kind::Fido, r"\\?\hid#b", r"HID\A")));
        let id = public_id(&winusb);
        assert_eq!(id.len(), 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        assert!(!id.contains('\\'));
    }

    #[test]
    fn public_id_matches_the_cpp_value() {
        // FNV-1a 64 over UTF-16 units of "A": (basis ^ 0x41) * prime.
        let expected = (0xcbf2_9ce4_8422_2325u64 ^ 0x41).wrapping_mul(0x0000_0100_0000_01b3);
        assert_eq!(public_id(&row(Kind::Serial, "a", "")), format!("{expected:016X}"));
        // Only ASCII is upper-cased, as towupper in the C locale.
        assert_ne!(
            public_id(&row(Kind::Serial, "é", "")),
            public_id(&row(Kind::Serial, "É", ""))
        );
    }

    #[test]
    fn parse_ids_shapes() {
        assert_eq!(parse_ids("VID_1050&PID_0407"), Some((0x1050, 0x0407)));
        assert_eq!(parse_ids("VID_1A86&PID_5523&REV_0264"), Some((0x1a86, 0x5523)));
        assert_eq!(parse_ids("VID_0000&PID_0001"), Some((0, 1)));
        assert_eq!(parse_ids("VID_1050&PID_0407X"), None);
        assert_eq!(parse_ids("VID_1050&PID_040"), None);
        assert_eq!(parse_ids("VID_105G&PID_0407"), None);
        assert_eq!(parse_ids("vid_1050&pid_0407"), None, "the enumerator upper-cases first");
        assert_eq!(parse_ids("VID_1050&PID_04a7"), None);
        assert_eq!(parse_ids("ROOT_HUB30"), None);
    }

    #[test]
    fn compatible_ids_decide_driver_changes() {
        assert_eq!(class_verdict(&["USB\\Class_FF&SubClass_00"]), ClassVerdict::Allowed);
        assert_eq!(
            class_verdict(&["USB\\Class_FE&SubClass_03&Prot_01"]),
            ClassVerdict::Allowed
        );
        assert_eq!(class_verdict(&["USB\\Class_FE&SubClass_01"]), ClassVerdict::Unknown);
        assert_eq!(
            class_verdict(&["USB\\Class_FF", "USB\\Class_08&SubClass_06"]),
            ClassVerdict::Protected,
            "a protected class wins even after an allowed one"
        );
        assert_eq!(class_verdict(&["usb\\class_0a"]), ClassVerdict::Protected);
        assert_eq!(class_verdict(&["USB\\Class_F"]), ClassVerdict::Unknown, "too short");
        assert_eq!(class_verdict::<&str>(&[]), ClassVerdict::Unknown);
    }

    #[test]
    fn raw_eligibility() {
        let ff = ["USB\\Class_FF&SubClass_00"];
        assert!(raw_eligible("CH341SER", "Ports", false, Some(3), &ff));
        assert!(
            !raw_eligible("usbstor", "", false, Some(3), &ff),
            "excluded service, any case"
        );
        assert!(!raw_eligible("x", "DiskDrive", false, Some(3), &ff));
        assert!(!raw_eligible("x", "", true, Some(3), &ff), "has a child");
        assert!(!raw_eligible("x", "", false, Some(2), &ff), "internal device");
        assert!(!raw_eligible("x", "", false, None, &ff));
        assert!(!raw_eligible("x", "", false, Some(3), &["USB\\Class_00"]));
        assert!(raw_eligible("WinUSB", "USBDevice", false, Some(3), &["USB\\Class_00"]));
        assert!(!raw_eligible("WinUSB", "", false, Some(3), &["USB\\Class_03"]));
    }

    #[test]
    fn same_is_ordinal_ignore_case() {
        assert!(same("HidUsb", "HIDUSB"));
        assert!(same("winusb", "WinUSB"));
        assert!(!same("WinUSB", "WinUSB2"));
        assert!(same("straße", "STRAßE"), "ß has no one-to-one upper case");
        assert!(equal_ignore_case("winusb.inf", "WINUSB.INF"));
        assert!(!equal_ignore_case("é", "É"));
    }

    #[test]
    fn cli_helpers() {
        let mut d = row(Kind::Serial, "p", "i");
        d.vid = 0x1a86;
        d.pid = 0x7523;
        d.name = "USB-SERIAL CH340 (COM3)".into();
        assert_eq!(
            list_line(&d, "Serial"),
            format!("{}  1A86:7523  Serial  USB-SERIAL CH340 (COM3)", public_id(&d))
        );
        let blocked = row(Kind::Blocked, "", "x");
        assert!(listed(&d, false, |_| panic!("asked only for blocked rows")));
        assert!(!listed(&blocked, false, |_| false));
        assert!(listed(&blocked, false, |_| true));
        assert!(listed(&blocked, true, |_| false));
        let devices = vec![d.clone(), blocked.clone(), blocked.clone()];
        assert_eq!(select(&devices, &public_id(&d).to_ascii_lowercase()), Some(&devices[0]));
        assert_eq!(select(&devices, &public_id(&blocked)), None, "ambiguous");
        assert_eq!(select(&devices, "0000000000000000"), None);
        assert_eq!(state_label(State::Connecting), "connecting");
        assert_eq!(label(Kind::Blocked), ids::IDS_USB_BLOCKED);
    }
}
