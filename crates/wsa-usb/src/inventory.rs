// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The USB inventory (`Enumerate` and its helpers in `legacy/src/usb/Inventory.cpp`). Only the
//! selected interface, never the composite parent, is exported.
//!
//! The walk over the PnP tree is generic over [`Pnp`], so it is tested with a synthetic tree
//! (the C++ `InventoryTest.cpp`); [`enumerate`] runs it on Windows' configuration manager.
//! Browsing the inventory reads metadata only: it never claims a device, reads a report or
//! sends a request.

use std::collections::BTreeMap;

use crate::device::{Device, Kind, parse_ids, raw_eligible, same};

/// A device node (`DEVINST`).
pub type Node = u32;

/// `GUID_DEVINTERFACE_COMPORT`.
pub const COMPORT_INTERFACE: u128 = 0x86e0_d1e0_8089_11d0_9ce4_0800_3e30_1f73;
/// `GUID_DEVINTERFACE_USB_DEVICE`.
pub const USB_DEVICE_INTERFACE: u128 = 0xa5dc_bf10_6530_11d2_901f_00c0_4fb9_51ed;
/// The hardware ID of a FIDO HID collection (usage page 0xF1D0, usage 1).
pub const FIDO_HARDWARE_ID: &str = "HID_DEVICE_UP:F1D0_U:0001";

/// A string property of a node (`DEVPROP_TYPE_STRING`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    /// `DEVPKEY_Device_Service`.
    Service,
    /// `DEVPKEY_Device_Class`.
    Class,
    /// `DEVPKEY_Device_FriendlyName`.
    FriendlyName,
    /// `DEVPKEY_Device_Manufacturer`.
    Manufacturer,
    /// `DEVPKEY_Device_BusReportedDeviceDesc`.
    BusReportedDeviceDesc,
    /// `DEVPKEY_Device_DeviceDesc`.
    DeviceDesc,
    /// `DEVPKEY_Device_LocationInfo`.
    LocationInfo,
}

/// A string-list property of a node (`DEVPROP_TYPE_STRING_LIST`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListProp {
    /// `DEVPKEY_Device_HardwareIds`.
    HardwareIds,
    /// `DEVPKEY_Device_CompatibleIds`.
    CompatibleIds,
}

/// The configuration manager calls the inventory makes. Failures read as "absent": an empty
/// string or list, `None`.
pub trait Pnp {
    /// Present devices of the USB enumerator (`CM_Get_Device_ID_ListW("USB", FILTER_ENUMERATOR
    /// | FILTER_PRESENT)`).
    fn usb_device_ids(&self) -> Vec<String>;
    /// `CM_Locate_DevNodeW`.
    fn locate(&self, id: &str) -> Option<Node>;
    /// `CM_Get_Device_IDW`; empty on failure.
    fn id(&self, node: Node) -> String;
    /// `CM_Get_Parent`.
    fn parent(&self, node: Node) -> Option<Node>;
    /// `CM_Get_Child`.
    fn child(&self, node: Node) -> Option<Node>;
    /// `CM_Get_Sibling`.
    fn sibling(&self, node: Node) -> Option<Node>;
    /// A string property; empty when missing or of another type.
    fn property(&self, node: Node, key: Prop) -> String;
    /// A string-list property, up to its first empty string.
    fn property_list(&self, node: Node, key: ListProp) -> Vec<String>;
    /// `DEVPKEY_Device_RemovalPolicy` (`DEVPROP_TYPE_UINT32`).
    fn removal_policy(&self, node: Node) -> Option<u32>;
    /// Present interfaces of class `class` of the device `device_id`.
    fn interfaces(&self, device_id: &str, class: u128) -> Vec<String>;
    /// The interface classes the node's driver registered (`DeviceInterfaceGUIDs`, then
    /// `DeviceInterfaceGUID`, of its hardware key), in order.
    fn driver_interface_classes(&self, node: Node) -> Vec<u128>;
    /// `HidD_GetHidGuid`.
    fn hid_class(&self) -> u128;
    /// `IsFido`: the HID collection at `path` has FIDO's usage and 65-byte reports. Opens the
    /// path without access rights, metadata only.
    fn is_fido(&self, path: &str) -> bool;
}

/// `Interfaces`: the node's present interfaces of `class`.
fn interfaces(pnp: &impl Pnp, node: Node, class: u128) -> Vec<String> {
    let id = pnp.id(node);
    if id.is_empty() {
        return Vec::new();
    }
    pnp.interfaces(&id, class)
}

/// The node's children, first to last.
fn children(pnp: &impl Pnp, node: Node) -> Vec<Node> {
    let mut result = Vec::new();
    let mut next = pnp.child(node);
    while let Some(child) = next {
        result.push(child);
        next = pnp.sibling(child);
    }
    result
}

/// `RawEligible`: the node may be offered for a driver change (or exported raw if WinUSB).
fn is_raw_eligible(pnp: &impl Pnp, node: Node) -> bool {
    let service = pnp.property(node, Prop::Service);
    let class = pnp.property(node, Prop::Class);
    raw_eligible(
        &service,
        &class,
        pnp.child(node).is_some(),
        pnp.removal_policy(node),
        &pnp.property_list(node, ListProp::CompatibleIds),
    )
}

/// `RawInterfaces`: interfaces registered by the driver (WinUSB's `DeviceInterfaceGUIDs`)
/// first, then the generic USB device interface.
fn raw_interfaces(pnp: &impl Pnp, node: Node) -> Vec<String> {
    let generic = interfaces(pnp, node, USB_DEVICE_INTERFACE);
    let mut paths = Vec::new();
    for class in pnp.driver_interface_classes(node) {
        paths.extend(interfaces(pnp, node, class));
    }
    for path in generic {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// `AddSerial`: COM ports of `function` and, `depth` levels down, of its children (FTDI's COM
/// device is a child on FTDIBUS rather than a USB-enumerator node).
///
/// Children on the USB bus are other devices (behind an external hub) or functions of a composite
/// device, which the enumeration lists themselves: they are not searched. The C++ searched them
/// too, so a serial adapter behind a hub was listed with the hub's VID:PID and name, and once more
/// as a device that needs a driver change.
fn add_serial(pnp: &impl Pnp, rows: &mut Vec<Device>, parent: &Device, function: Node, depth: u32) {
    for path in interfaces(pnp, function, COMPORT_INTERFACE) {
        if rows.iter().any(|row| same(&row.path, &path)) {
            continue;
        }
        let class = pnp.property(function, Prop::Class);
        if same(&class, "Modem") || same(&class, "Net") {
            continue;
        }
        let mut row = parent.clone();
        row.path = path;
        row.instance = pnp.id(function);
        row.kind = Kind::Serial;
        let label = pnp.property(function, Prop::FriendlyName);
        if !label.is_empty() {
            row.name = label;
        }
        rows.push(row);
    }
    if depth > 0 {
        for child in children(pnp, function) {
            if pnp.id(child).get(..4).is_some_and(|bus| same(bus, "USB\\")) {
                continue;
            }
            add_serial(pnp, rows, parent, child, depth - 1);
        }
    }
}

/// `AddFunction`: the shareable interfaces of one function of the USB device `parent`.
fn add_function(pnp: &impl Pnp, rows: &mut Vec<Device>, parent: &Device, function: Node) {
    let service = pnp.property(function, Prop::Service);
    let before = rows.len();
    add_serial(pnp, rows, parent, function, 4);
    // CH340/CH341, CP210x and PL2303 drivers put the COM port on the USB node itself, which is
    // vendor-specific too. It already works through its own driver: never list it again for a
    // driver change, which would take the COM port away from Windows.
    if rows.len() != before {
        return;
    }
    if same(&service, "HidUsb") {
        let hid = pnp.hid_class();
        for child in children(pnp, function) {
            let fido = pnp
                .property_list(child, ListProp::HardwareIds)
                .iter()
                .any(|id| id.eq_ignore_ascii_case(FIDO_HARDWARE_ID));
            if !fido {
                continue;
            }
            for path in interfaces(pnp, child, hid) {
                if !pnp.is_fido(&path) {
                    continue;
                }
                let mut row = parent.clone();
                row.path = path;
                row.instance = pnp.id(child);
                row.kind = Kind::Fido;
                rows.push(row);
            }
        }
    } else if pnp.id(function) == parent.instance && is_raw_eligible(pnp, function) {
        let mut row = parent.clone();
        if same(&service, "WinUSB") {
            let paths = raw_interfaces(pnp, function);
            let Some(first) = paths.into_iter().next() else {
                return;
            };
            row.kind = Kind::WinUsb;
            row.path = first;
        } else {
            row.kind = Kind::NeedsDriver;
            row.path = row.instance.clone();
        }
        rows.push(row);
    }
}

/// `Enumerate` over any [`Pnp`]: every present USB device once, as its shareable interfaces or
/// as one [`Kind::Blocked`] row, sorted by name.
pub fn enumerate_with(pnp: &impl Pnp) -> Vec<Device> {
    let mut parents: BTreeMap<Node, Device> = BTreeMap::new();
    let mut functions: BTreeMap<Node, Vec<Node>> = BTreeMap::new();
    for id in pnp.usb_device_ids() {
        let Some(node) = pnp.locate(&id) else {
            continue;
        };
        let mut units: Vec<u16> = id.encode_utf16().collect();
        let Some(end) = units.iter().skip(4).position(|&c| c == u16::from(b'\\')).map(|p| p + 4) else {
            continue;
        };
        // PnP IDs are case-insensitive. Never use the instance suffix (often a serial) for display.
        for c in &mut units[..end] {
            if (u16::from(b'a')..=u16::from(b'z')).contains(c) {
                *c -= 32;
            }
        }
        let prefix = String::from_utf16_lossy(&units[..end]);
        let Some(part) = prefix.strip_prefix("USB\\") else {
            continue;
        };
        if part.contains("&MI_") {
            if let Some(parent) = pnp.parent(node) {
                functions.entry(parent).or_default().push(node);
            }
            continue;
        }
        let row = parents.entry(node).or_default();
        row.instance = pnp.id(node);
        row.manufacturer = pnp.property(node, Prop::Manufacturer);
        row.name = pnp.property(node, Prop::BusReportedDeviceDesc);
        row.product = row.name.clone();
        if row.name.is_empty() {
            row.name = pnp.property(node, Prop::FriendlyName);
        }
        if row.name.is_empty() {
            row.name = pnp.property(node, Prop::DeviceDesc);
        }
        if row.name.is_empty() {
            row.name = part.to_owned();
        }
        row.location = pnp.property(node, Prop::LocationInfo);
        if let Some((vid, pid)) = parse_ids(part) {
            row.vid = vid;
            row.pid = pid;
            if vid != 0 {
                functions.entry(node).or_default().push(node);
            }
        }
    }
    let mut rows = Vec::new();
    for (node, row) in parents {
        let before = rows.len();
        if row.vid != 0
            && let Some(list) = functions.get(&node)
        {
            for &function in list {
                add_function(pnp, &mut rows, &row, function);
            }
        }
        if before == rows.len() {
            rows.push(row);
        }
    }
    // std::wstring order: UTF-16 code units.
    rows.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    rows
}

/// The USB inventory of this PC (`WN::Usb::Enumerate`).
#[must_use]
pub fn enumerate() -> Vec<Device> {
    enumerate_with(&crate::pnp::ConfigManager)
}

#[cfg(test)]
mod tests {
    //! Port of `legacy/src/usb/tests/InventoryTest.cpp`: a synthetic PnP tree, no USB access.
    use super::*;
    use crate::device::public_id;
    use std::cell::Cell;

    const IDS: [&str; 14] = [
        r"USB\ROOT_HUB30\secret",
        r"USB\VID_1050&PID_0407\private",
        r"USB\VID_1050&PID_0407&MI_01\otp",
        r"USB\VID_1050&PID_0407&MI_02\fido",
        r"USB\VID_0101&PID_0102\serial",
        r"USB\VID_3303&PID_0404\keyboard",
        r"USB\VID_0505&PID_0606\wrongclass",
        r"USB\VID_0707&PID_0808\wrongservice",
        r"USB\VID_0909&PID_0A0A\storage",
        r"HID\otp",
        r"HID\fido",
        r"HID\keyboard",
        r"FTDIBUS\serial-port",
        r"USB\VID_1A86&PID_5523\ch341",
    ];
    const HID: u128 = 0x4d1e_55b2_f16f_11cf_88cb_0011_1100_0030;

    #[derive(Default)]
    struct Fake {
        wrong_caps: bool,
        /// Node 7 is an external hub with the CH341 behind it.
        hub: bool,
        opened: Cell<u32>,
    }

    impl Pnp for Fake {
        fn usb_device_ids(&self) -> Vec<String> {
            let mut ids: Vec<String> = IDS[..9].iter().map(|s| (*s).to_owned()).collect();
            ids.push(IDS[13].to_owned()); // CH341 UART: COM port on the USB node itself
            ids
        }
        fn locate(&self, id: &str) -> Option<Node> {
            IDS.iter().position(|s| *s == id).map(|i| i as Node)
        }
        fn id(&self, node: Node) -> String {
            IDS[node as usize].to_owned()
        }
        fn parent(&self, node: Node) -> Option<Node> {
            assert!(node == 2 || node == 3);
            Some(1)
        }
        fn child(&self, node: Node) -> Option<Node> {
            match node {
                2 => Some(9),
                3 => Some(10),
                4 => Some(12),
                5 => Some(11),
                7 if self.hub => Some(13),
                _ => None,
            }
        }
        fn sibling(&self, _: Node) -> Option<Node> {
            None
        }
        fn property(&self, node: Node, key: Prop) -> String {
            match key {
                Prop::Service => match node {
                    2 | 3 | 5 => "HidUsb",
                    4 => "FTDIBUS",
                    6 => "WinUSB",
                    13 => "CH341SER_A64",
                    _ => "other",
                },
                Prop::Class if node == 8 => "DiskDrive",
                _ => "",
            }
            .to_owned()
        }
        fn property_list(&self, node: Node, key: ListProp) -> Vec<String> {
            let list: &[&str] = match key {
                ListProp::HardwareIds if node == 10 => &[r"HID\test", FIDO_HARDWARE_ID],
                ListProp::HardwareIds => &["HID_DEVICE_UP:0001_U:0006"],
                ListProp::CompatibleIds if node == 6 || node == 13 => &[r"USB\Class_FF&SubClass_00"],
                ListProp::CompatibleIds => &[r"USB\Class_02&SubClass_02"],
            };
            list.iter().map(|s| (*s).to_owned()).collect()
        }
        fn removal_policy(&self, node: Node) -> Option<u32> {
            (node == 6 || node == 8 || node == 13).then_some(3)
        }
        fn interfaces(&self, device_id: &str, class: u128) -> Vec<String> {
            let path = if class == COMPORT_INTERFACE {
                if device_id == IDS[12] {
                    "test-com"
                } else if device_id == IDS[13] {
                    "test-ch341"
                } else {
                    return Vec::new();
                }
            } else if class == USB_DEVICE_INTERFACE && device_id == IDS[6] {
                "test-winusb"
            } else if class != COMPORT_INTERFACE && device_id == IDS[10] {
                "test-fido"
            } else {
                return Vec::new();
            };
            vec![path.to_owned()]
        }
        fn driver_interface_classes(&self, _: Node) -> Vec<u128> {
            Vec::new() // CM_Open_DevNode_Key fails: CR_NO_SUCH_REGISTRY_KEY
        }
        fn hid_class(&self) -> u128 {
            HID
        }
        fn is_fido(&self, path: &str) -> bool {
            assert_eq!(path, "test-fido");
            self.opened.set(self.opened.get() + 1);
            !self.wrong_caps
        }
    }

    #[test]
    fn synthetic_tree() {
        for wrong in [false, true] {
            let fake = Fake {
                wrong_caps: wrong,
                ..Fake::default()
            };
            let rows = enumerate_with(&fake);
            assert_eq!(rows.len(), 8);
            let (mut serial, mut fido, mut raw) = (0, 0, 0);
            for d in &rows {
                assert!(!d.name.contains('\\'), "{}", d.name);
                match d.kind {
                    Kind::Serial => {
                        serial += 1;
                        assert!(d.path == "test-com" || d.path == "test-ch341");
                    }
                    Kind::Fido => {
                        fido += 1;
                        assert_eq!(d.path, "test-fido");
                    }
                    Kind::WinUsb => {
                        raw += 1;
                        assert_eq!(d.path, "test-winusb");
                        assert!(!public_id(d).contains('\\'));
                    }
                    _ => assert!(d.kind == Kind::Blocked && d.path.is_empty(), "{d:?}"),
                }
            }
            assert_eq!((serial, fido, raw), (2, i32::from(!wrong), 1));
            assert_eq!(fake.opened.get(), 1, "only the FIDO-tagged collection is opened");
            // Sorted by name; the parent's description fallback is the VID/PID part, never the
            // instance suffix.
            assert!(rows.windows(2).all(|w| w[0].name <= w[1].name));
            assert!(rows.iter().any(|d| d.name == "ROOT_HUB30"));
            let ch341 = rows.iter().find(|d| d.path == "test-ch341").unwrap();
            assert_eq!((ch341.vid, ch341.pid), (0x1a86, 0x5523));
            assert_eq!(ch341.instance, IDS[13]);
        }
    }

    /// The C++ listed the adapter as part of the hub, and again as a device without its driver.
    #[test]
    fn serial_adapter_behind_a_hub() {
        let fake = Fake {
            hub: true,
            ..Fake::default()
        };
        let rows = enumerate_with(&fake);
        assert_eq!(rows.len(), 8);
        assert!(rows.iter().all(|d| d.kind != Kind::NeedsDriver));
        let ch341: Vec<_> = rows.iter().filter(|d| d.path == "test-ch341").collect();
        assert_eq!(ch341.len(), 1);
        assert_eq!(
            (ch341[0].vid, ch341[0].pid, ch341[0].instance.as_str()),
            (0x1a86, 0x5523, IDS[13])
        );
        let hub = rows.iter().find(|d| d.vid == 0x0707).unwrap();
        assert_eq!(hub.kind, Kind::Blocked);
    }

    /// A WinUSB driver interface registered in the hardware key comes before the generic one.
    #[test]
    fn driver_interfaces_come_first() {
        struct Raw;
        const OWN: u128 = 0x1111;
        impl Pnp for Raw {
            fn usb_device_ids(&self) -> Vec<String> {
                vec![r"usb\vid_abcd&pid_0001\sn".into()]
            }
            fn locate(&self, _: &str) -> Option<Node> {
                Some(7)
            }
            fn id(&self, _: Node) -> String {
                r"usb\vid_abcd&pid_0001\sn".into()
            }
            fn parent(&self, _: Node) -> Option<Node> {
                None
            }
            fn child(&self, _: Node) -> Option<Node> {
                None
            }
            fn sibling(&self, _: Node) -> Option<Node> {
                None
            }
            fn property(&self, _: Node, key: Prop) -> String {
                match key {
                    Prop::Service => "WINUSB".into(),
                    Prop::FriendlyName => "Scope".into(),
                    _ => String::new(),
                }
            }
            fn property_list(&self, _: Node, _: ListProp) -> Vec<String> {
                vec![r"USB\Class_FE&SubClass_03&Prot_01".into()]
            }
            fn removal_policy(&self, _: Node) -> Option<u32> {
                Some(3)
            }
            fn interfaces(&self, _: &str, class: u128) -> Vec<String> {
                match class {
                    OWN => vec!["own".into(), "generic".into()],
                    USB_DEVICE_INTERFACE => vec!["generic".into()],
                    _ => Vec::new(),
                }
            }
            fn driver_interface_classes(&self, _: Node) -> Vec<u128> {
                vec![OWN]
            }
            fn hid_class(&self) -> u128 {
                HID
            }
            fn is_fido(&self, _: &str) -> bool {
                unreachable!()
            }
        }
        let rows = enumerate_with(&Raw);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].kind, rows[0].path.as_str()), (Kind::WinUsb, "own"));
        assert_eq!((rows[0].vid, rows[0].pid, rows[0].name.as_str()), (0xabcd, 1, "Scope"));
        assert!(rows[0].product.is_empty());
    }
}
