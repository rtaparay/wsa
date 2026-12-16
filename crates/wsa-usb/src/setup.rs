// WSA-Next © 2026 Marek Wesołowski - wesmar
//! [`Setup`] on Windows' SetupAPI and newdev (`Candidate` and the Windows calls of `Change` in
//! `legacy/src/usb/DriverBinding.cpp`).
#![allow(unsafe_code)]

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DI_QUIETINSTALL, DiInstallDevice, HDEVINFO, SP_DEVINFO_DATA, SP_DEVINSTALL_PARAMS_W, SP_DRVINFO_DATA_V2_W,
    SP_DRVINFO_DETAIL_DATA_W, SPDIT_COMPATDRIVER, SetupDiBuildDriverInfoList, SetupDiCreateDeviceInfoList,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDriverInfoW, SetupDiGetDeviceInstallParamsW, SetupDiGetDriverInfoDetailW,
    SetupDiOpenDeviceInfoW, SetupDiSetDeviceInstallParamsW,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::{KEY_QUERY_VALUE, RegFlushKey};
use wsa_core::text::{Message, Result};
use wsa_lang::ids::IDS_USB_FAILED;
use wsa_win::handle::{RegKey, RegRoot};
use wsa_win::wide::{from_wide_z, to_wide_z};

use crate::device::{Device, State};
use crate::driver::{Binding, Setup, Wanted};
use crate::inventory::Pnp;
use crate::pnp::ConfigManager;
use crate::sys::last_error;

const NO_WINDOW: HWND = std::ptr::null_mut();

/// This PC.
pub(crate) struct Windows;

/// A device information set with the one device.
pub(crate) struct OpenedDevice {
    set: HDEVINFO,
    device: SP_DEVINFO_DATA,
}

impl Drop for OpenedDevice {
    fn drop(&mut self) {
        // SAFETY: the set made in `open`, destroyed once.
        unsafe { SetupDiDestroyDeviceInfoList(self.set) };
    }
}

/// `InfName`: the file name of an INF's path.
fn inf_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// Writes a key to disk now.
pub(crate) fn flush_key(root: RegRoot, path: &str) -> bool {
    RegKey::open(root, path, KEY_QUERY_VALUE).is_ok_and(|key| {
        // SAFETY: an open key.
        unsafe { RegFlushKey(key.get()) == 0 }
    })
}

impl OpenedDevice {
    /// The INF name and the install section of a compatible driver.
    fn detail(&self, info: &SP_DRVINFO_DATA_V2_W) -> Option<(String, String)> {
        const SIZE: usize = size_of::<SP_DRVINFO_DETAIL_DATA_W>();
        let mut needed = 0u32;
        // SAFETY: a size query (null buffer) for a driver of this set.
        unsafe {
            SetupDiGetDriverInfoDetailW(self.set, &self.device, info, std::ptr::null_mut(), 0, &mut needed);
        }
        if (needed as usize) < SIZE || needed > 65_536 {
            return None;
        }
        // u64: aligned for the structure, which is followed by the compatible IDs.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let detail: *mut SP_DRVINFO_DETAIL_DATA_W = buffer.as_mut_ptr().cast();
        // SAFETY: the buffer is aligned and holds at least `needed` bytes, no less than the
        // structure, all initialized; SetupAPI fills in the fields that are read.
        unsafe {
            (*detail).cbSize = SIZE as u32;
            if SetupDiGetDriverInfoDetailW(self.set, &self.device, info, detail, needed, std::ptr::null_mut()) == 0 {
                return None;
            }
            let (inf, section) = ((*detail).InfFileName, (*detail).SectionName);
            Some((inf_name(&from_wide_z(&inf)).to_owned(), from_wide_z(&section)))
        }
    }
}

impl Setup for Windows {
    type Opened = OpenedDevice;
    type Driver = SP_DRVINFO_DATA_V2_W;

    fn elevated(&self) -> bool {
        wsa_win::system::is_elevated()
    }

    fn bridge(&self) -> State {
        crate::bridge::query().state
    }

    fn enumerate(&self) -> Vec<Device> {
        crate::inventory::enumerate()
    }

    fn open(&self, instance: &str) -> Result<OpenedDevice> {
        // SAFETY: no class and no window: an empty set, owned by `OpenedDevice`.
        let set = unsafe { SetupDiCreateDeviceInfoList(std::ptr::null(), NO_WINDOW) };
        if set == -1 {
            return Err(Message::error(Message::Id(IDS_USB_FAILED), last_error()));
        }
        let mut opened = OpenedDevice {
            set,
            device: SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            },
        };
        let wide = to_wide_z(instance);
        let mut params = SP_DEVINSTALL_PARAMS_W {
            cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
            ..Default::default()
        };
        // SAFETY: a live set, a NUL-terminated ID and complete structures with their sizes set.
        let ok = unsafe {
            SetupDiOpenDeviceInfoW(set, wide.as_ptr(), NO_WINDOW, 0, &mut opened.device) != 0
                && SetupDiGetDeviceInstallParamsW(set, &opened.device, &mut params) != 0
                && {
                    params.Flags |= DI_QUIETINSTALL;
                    SetupDiSetDeviceInstallParamsW(set, &opened.device, &params) != 0
                }
        };
        if ok {
            Ok(opened)
        } else {
            Err(Message::Id(IDS_USB_FAILED))
        }
    }

    /// Only the driver candidates that SetupAPI itself considers compatible are eligible. In
    /// particular the inbox winusb.inf normally needs a WINUSB compatible ID. Never synthesize one,
    /// force an incompatible driver or add a new package. The existing package stays in the driver
    /// store.
    fn candidate(&self, opened: &mut OpenedDevice, wanted: Wanted<'_>) -> Option<SP_DRVINFO_DATA_V2_W> {
        // SAFETY: a live set and its device.
        if unsafe { SetupDiBuildDriverInfoList(opened.set, &mut opened.device, SPDIT_COMPATDRIVER) } == 0 {
            return None;
        }
        for index in 0.. {
            let mut info = SP_DRVINFO_DATA_V2_W {
                cbSize: size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
                ..Default::default()
            };
            // SAFETY: as above, with the driver list built; `info` has its size set.
            let more =
                unsafe { SetupDiEnumDriverInfoW(opened.set, &opened.device, SPDIT_COMPATDRIVER, index, &mut info) };
            if more == 0 {
                break;
            }
            if opened
                .detail(&info)
                .is_some_and(|(inf, section)| wanted(&inf, &section))
            {
                return Some(info);
            }
        }
        None
    }

    fn install(&self, opened: &mut OpenedDevice, driver: &SP_DRVINFO_DATA_V2_W) -> std::result::Result<bool, u32> {
        let mut restart = 0;
        // SAFETY: a live set, its device and a driver from its compatible list.
        let ok = unsafe { DiInstallDevice(NO_WINDOW, opened.set, &opened.device, driver, 0, &mut restart) };
        if ok == 0 { Err(last_error()) } else { Ok(restart != 0) }
    }

    fn binding(&self, instance: &str) -> Binding {
        let Some(node) = ConfigManager.locate(instance) else {
            return Binding::default();
        };
        let (inf, section) = crate::pnp::driver_package(node);
        Binding {
            instance: instance.to_owned(),
            inf,
            section,
            service: ConfigManager.property(node, crate::inventory::Prop::Service),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inf_names() {
        assert_eq!(inf_name(r"C:\Windows\INF\oem12.inf"), "oem12.inf");
        assert_eq!(inf_name("winusb.inf"), "winusb.inf");
    }

    #[test]
    fn an_unknown_device_cannot_be_opened() {
        assert!(
            Windows
                .open(r"USB\VID_0000&PID_0000\wsa-usb-test-no-such-device")
                .is_err()
        );
        assert_eq!(
            Windows.binding(r"USB\VID_0000&PID_0000\wsa-usb-test-no-such-device"),
            Binding::default()
        );
    }
}
