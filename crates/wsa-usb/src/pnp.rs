// WSA-Next © 2026 Marek Wesołowski - wesmar
//! [`Pnp`] on Windows' configuration manager (`Id`, `List`, `Interfaces`, `Property`,
//! `RawInterfaces`' registry read and `IsFido` of `legacy/src/usb/Inventory.cpp`).
#![allow(unsafe_code)]

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Child,
    CM_Get_DevNode_PropertyW, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_Device_IDW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CM_Get_Parent, CM_Get_Sibling,
    CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_Open_DevNode_Key, CM_REGISTRY_HARDWARE, CONFIGRET,
    CR_BUFFER_SMALL, CR_SUCCESS, MAX_DEVICE_ID_LEN, RegDisposition_OpenExisting,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_GetCaps,
    PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_Class, DEVPKEY_Device_CompatibleIds,
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_DriverInfPath, DEVPKEY_Device_DriverInfSection,
    DEVPKEY_Device_FriendlyName, DEVPKEY_Device_HardwareIds, DEVPKEY_Device_LocationInfo, DEVPKEY_Device_Manufacturer,
    DEVPKEY_Device_RemovalPolicy, DEVPKEY_Device_Service, DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST,
    DEVPROP_TYPE_UINT32, DEVPROPTYPE,
};
use windows_sys::Win32::Foundation::{DEVPROPKEY, ERROR_SUCCESS, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::Com::CLSIDFromString;
use windows_sys::Win32::System::Registry::{
    HKEY, KEY_QUERY_VALUE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW,
};
use windows_sys::core::GUID;
use wsa_win::wide::to_wide_z;

use crate::inventory::{ListProp, Node, Pnp, Prop};
use crate::sys::Handle;

pub(crate) fn guid(value: u128) -> GUID {
    GUID::from_u128(value)
}

pub(crate) fn guid_value(g: &GUID) -> u128 {
    (u128::from(g.data1) << 96)
        | (u128::from(g.data2) << 80)
        | (u128::from(g.data3) << 64)
        | u128::from(u64::from_be_bytes(g.data4))
}

/// Splits a UTF-16 multi-string up to its first empty string (the C++ `for (p; *p; p += wcslen(p) + 1)`).
pub(crate) fn split_multi(units: &[u16]) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = units;
    while let Some(&first) = rest.first() {
        if first == 0 {
            break;
        }
        let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
        result.push(String::from_utf16_lossy(&rest[..end]));
        rest = rest.get(end + 1..).unwrap_or(&[]);
    }
    result
}

/// `List`: both PnP and interface lists can grow between the two calls during hot-plug.
fn list(size: impl Fn(&mut u32) -> CONFIGRET, read: impl Fn(&mut [u16], u32) -> CONFIGRET) -> Vec<String> {
    for _ in 0..3 {
        let mut chars = 0u32;
        if size(&mut chars) != CR_SUCCESS || chars == 0 {
            break;
        }
        let mut buffer = vec![0u16; chars as usize + 2];
        let rc = read(&mut buffer, chars);
        if rc == CR_BUFFER_SMALL {
            continue;
        }
        if rc == CR_SUCCESS {
            return split_multi(&buffer);
        }
        break;
    }
    Vec::new()
}

fn key(property: Prop) -> &'static DEVPROPKEY {
    match property {
        Prop::Service => &DEVPKEY_Device_Service,
        Prop::Class => &DEVPKEY_Device_Class,
        Prop::FriendlyName => &DEVPKEY_Device_FriendlyName,
        Prop::Manufacturer => &DEVPKEY_Device_Manufacturer,
        Prop::BusReportedDeviceDesc => &DEVPKEY_Device_BusReportedDeviceDesc,
        Prop::DeviceDesc => &DEVPKEY_Device_DeviceDesc,
        Prop::LocationInfo => &DEVPKEY_Device_LocationInfo,
    }
}

/// `Property`: the value of a string or string-list property without its final NUL.
fn property_units(node: Node, key: &DEVPROPKEY, expected: DEVPROPTYPE) -> Vec<u16> {
    let mut kind: DEVPROPTYPE = 0;
    let mut bytes = 0u32;
    // SAFETY: a size query (null buffer, size 0); `kind` and `bytes` are out-parameters.
    let rc = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, std::ptr::null_mut(), &mut bytes, 0) };
    if rc != CR_BUFFER_SMALL || kind != expected || bytes < 2 || !bytes.is_multiple_of(2) {
        return Vec::new();
    }
    let mut value = vec![0u16; bytes as usize / 2];
    // SAFETY: `value` holds `bytes` bytes.
    let rc = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, value.as_mut_ptr().cast(), &mut bytes, 0) };
    if rc != CR_SUCCESS || kind != expected || value.last() != Some(&0) {
        return Vec::new();
    }
    value.pop();
    value
}

/// The node's driver package: the published INF name and its install section.
pub(crate) fn driver_package(node: Node) -> (String, String) {
    let text = |key| String::from_utf16_lossy(&property_units(node, key, DEVPROP_TYPE_STRING));
    (
        text(&DEVPKEY_Device_DriverInfPath),
        text(&DEVPKEY_Device_DriverInfSection),
    )
}

/// The configuration manager of this PC.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConfigManager;

impl Pnp for ConfigManager {
    fn usb_device_ids(&self) -> Vec<String> {
        let usb = to_wide_z("USB");
        let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
        list(
            // SAFETY: NUL-terminated filter; `n` is an out-parameter.
            |n| unsafe { CM_Get_Device_ID_List_SizeW(n, usb.as_ptr(), flags) },
            // SAFETY: `p` holds at least `n` + 2 units.
            |p, n| unsafe { CM_Get_Device_ID_ListW(usb.as_ptr(), p.as_mut_ptr(), n, flags) },
        )
    }

    fn locate(&self, id: &str) -> Option<Node> {
        let wide = to_wide_z(id);
        let mut node = 0u32;
        // SAFETY: NUL-terminated ID; `node` is an out-parameter.
        (unsafe { CM_Locate_DevNodeW(&mut node, wide.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS)
            .then_some(node)
    }

    fn id(&self, node: Node) -> String {
        let mut id = [0u16; MAX_DEVICE_ID_LEN as usize];
        // SAFETY: the buffer holds MAX_DEVICE_ID_LEN units.
        if unsafe { CM_Get_Device_IDW(node, id.as_mut_ptr(), MAX_DEVICE_ID_LEN, 0) } != CR_SUCCESS {
            return String::new();
        }
        wsa_win::wide::from_wide_z(&id)
    }

    fn parent(&self, node: Node) -> Option<Node> {
        let mut parent = 0u32;
        // SAFETY: plain out-parameter.
        (unsafe { CM_Get_Parent(&mut parent, node, 0) } == CR_SUCCESS).then_some(parent)
    }

    fn child(&self, node: Node) -> Option<Node> {
        let mut child = 0u32;
        // SAFETY: plain out-parameter.
        (unsafe { CM_Get_Child(&mut child, node, 0) } == CR_SUCCESS).then_some(child)
    }

    fn sibling(&self, node: Node) -> Option<Node> {
        let mut sibling = 0u32;
        // SAFETY: plain out-parameter.
        (unsafe { CM_Get_Sibling(&mut sibling, node, 0) } == CR_SUCCESS).then_some(sibling)
    }

    fn property(&self, node: Node, property: Prop) -> String {
        String::from_utf16_lossy(&property_units(node, key(property), DEVPROP_TYPE_STRING))
    }

    fn property_list(&self, node: Node, property: ListProp) -> Vec<String> {
        let key = match property {
            ListProp::HardwareIds => &DEVPKEY_Device_HardwareIds,
            ListProp::CompatibleIds => &DEVPKEY_Device_CompatibleIds,
        };
        split_multi(&property_units(node, key, DEVPROP_TYPE_STRING_LIST))
    }

    fn removal_policy(&self, node: Node) -> Option<u32> {
        let mut removal = 0u32;
        let mut bytes = 4u32;
        let mut kind: DEVPROPTYPE = 0;
        // SAFETY: a 4-byte buffer for a DEVPROP_TYPE_UINT32 value.
        let rc = unsafe {
            CM_Get_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_RemovalPolicy,
                &mut kind,
                (&raw mut removal).cast(),
                &mut bytes,
                0,
            )
        };
        (rc == CR_SUCCESS && kind == DEVPROP_TYPE_UINT32).then_some(removal)
    }

    fn interfaces(&self, device_id: &str, class: u128) -> Vec<String> {
        let id = to_wide_z(device_id);
        let class = guid(class);
        list(
            // SAFETY: valid GUID and NUL-terminated ID; `n` is an out-parameter.
            |n| unsafe {
                CM_Get_Device_Interface_List_SizeW(n, &class, id.as_ptr(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
            },
            // SAFETY: `p` holds at least `n` + 2 units.
            |p, n| unsafe {
                CM_Get_Device_Interface_ListW(
                    &class,
                    id.as_ptr(),
                    p.as_mut_ptr(),
                    n,
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            },
        )
    }

    fn driver_interface_classes(&self, node: Node) -> Vec<u128> {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `key` receives an open key, closed below.
        let rc = unsafe {
            CM_Open_DevNode_Key(
                node,
                KEY_QUERY_VALUE,
                0,
                RegDisposition_OpenExisting,
                &mut key,
                CM_REGISTRY_HARDWARE,
            )
        };
        if rc != CR_SUCCESS {
            return Vec::new();
        }
        let mut classes = Vec::new();
        for name in ["DeviceInterfaceGUIDs", "DeviceInterfaceGUID"] {
            let name = to_wide_z(name);
            let mut value = [0u16; 4096];
            let mut bytes = (value.len() * 2) as u32;
            // SAFETY: an open key, a NUL-terminated name and a buffer of `bytes` bytes.
            let status = unsafe {
                RegGetValueW(
                    key,
                    std::ptr::null(),
                    name.as_ptr(),
                    RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    value.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status != ERROR_SUCCESS {
                continue;
            }
            for entry in split_multi(&value) {
                let wide = to_wide_z(&entry);
                let mut class = GUID::default();
                // SAFETY: NUL-terminated string; `class` is an out-parameter.
                if unsafe { CLSIDFromString(wide.as_ptr(), &mut class) } == 0 {
                    classes.push(guid_value(&class));
                }
            }
        }
        // SAFETY: the key opened above, closed once.
        unsafe { RegCloseKey(key) };
        classes
    }

    fn hid_class(&self) -> u128 {
        let mut hid = GUID::default();
        // SAFETY: plain out-parameter.
        unsafe { HidD_GetHidGuid(&mut hid) };
        guid_value(&hid)
    }

    fn is_fido(&self, path: &str) -> bool {
        let wide = to_wide_z(path);
        // Metadata only. Do not claim a device, read a report or send a feature request here.
        // SAFETY: NUL-terminated path; no security attributes or template; the handle is owned
        // by `Handle` below.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return false;
        }
        let Some(file) = Handle::new(raw) else {
            return false;
        };
        fido_caps(file.raw(), None)
    }
}

/// The HID collection on `file` reports FIDO's usage page and usage with 65-byte input and output
/// reports (`IsFido`; `FidoCollection` of `Exporter.cpp` when `identity` is given, which also
/// checks VID:PID with `HidD_GetAttributes`).
pub(crate) fn fido_caps(file: windows_sys::Win32::Foundation::HANDLE, identity: Option<(u16, u16)>) -> bool {
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{HIDD_ATTRIBUTES, HidD_GetAttributes};
    if let Some((vid, pid)) = identity {
        let mut attributes = HIDD_ATTRIBUTES {
            Size: size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        // SAFETY: an open handle and a sized out-parameter.
        if unsafe { HidD_GetAttributes(file, &mut attributes) } == 0
            || attributes.VendorID != vid
            || attributes.ProductID != pid
        {
            return false;
        }
    }
    let mut data: PHIDP_PREPARSED_DATA = 0;
    // SAFETY: an open handle; `data` receives preparsed data freed below.
    if unsafe { HidD_GetPreparsedData(file, &mut data) } == 0 {
        return false;
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: preparsed data from HidD_GetPreparsedData; `caps` is an out-parameter.
    let status = unsafe { HidP_GetCaps(data, &mut caps) };
    // SAFETY: the preparsed data above, freed once.
    unsafe { HidD_FreePreparsedData(data) };
    status == HIDP_STATUS_SUCCESS
        && caps.UsagePage == 0xf1d0
        && caps.Usage == 1
        && caps.InputReportByteLength == 65
        && caps.OutputReportByteLength == 65
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trip() {
        let value = 0x86e0_d1e0_8089_11d0_9ce4_0800_3e30_1f73u128;
        let g = guid(value);
        assert_eq!(g.data1, 0x86e0_d1e0);
        assert_eq!(g.data4, [0x9c, 0xe4, 0x08, 0x00, 0x3e, 0x30, 0x1f, 0x73]);
        assert_eq!(guid_value(&g), value);
    }

    #[test]
    fn multi_strings() {
        let units: Vec<u16> = "A\0BC\0\0D\0".encode_utf16().collect();
        assert_eq!(split_multi(&units), ["A", "BC"]);
        assert!(split_multi(&[0, 65]).is_empty());
        let unterminated: Vec<u16> = "XY".encode_utf16().collect();
        assert_eq!(split_multi(&unterminated), ["XY"]);
    }

    /// Reads the real inventory (metadata only: no device is claimed). Prints public IDs only.
    #[test]
    #[ignore = "reads this PC's USB inventory; run by hand"]
    fn lists_this_pc() {
        for d in crate::inventory::enumerate() {
            println!(
                "{:?} {:04X}:{:04X} {}",
                d.kind,
                d.vid,
                d.pid,
                crate::device::public_id(&d)
            );
        }
    }
}
