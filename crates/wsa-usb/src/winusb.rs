// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The WinUSB side of a raw export (`WinUsbDevice::Open`, the destructor, `SetAlternate` and
//! `ResetPipe` of `legacy/src/usb/WinUsbDevice.cpp`). The descriptor logic itself is
//! [`wsa_usbip::RawDevice`].
//!
//! Only the interfaces of the selected WinUSB function are opened. The real descriptors must
//! describe exactly those interfaces, not an inaccessible sibling of a composite device.
#![allow(unsafe_code)]

use windows_sys::Win32::Devices::Usb::{
    DEVICE_SPEED, USB_INTERFACE_DESCRIPTOR, WINUSB_INTERFACE_HANDLE, WinUsb_Free, WinUsb_GetAssociatedInterface,
    WinUsb_GetCurrentAlternateSetting, WinUsb_GetDescriptor, WinUsb_Initialize, WinUsb_QueryDeviceInformation,
    WinUsb_QueryInterfaceSettings, WinUsb_ResetPipe, WinUsb_SetCurrentAlternateSetting,
};
use windows_sys::Win32::Foundation::HANDLE;
use wsa_usbip::RawDevice;
use wsa_usbip::descriptors::{blocked_class, safe_configuration};

const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;

fn le16(bytes: &[u8], offset: usize) -> usize {
    usize::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
}

/// `ReadDescriptor`: exactly `out.len()` bytes of descriptor `kind`, index 0.
fn read_descriptor(handle: WINUSB_INTERFACE_HANDLE, kind: u8, out: &mut [u8]) -> bool {
    let mut done = 0u32;
    let Ok(size) = u32::try_from(out.len()) else {
        return false;
    };
    // SAFETY: an initialized WinUSB handle and a buffer of `size` bytes.
    let ok = unsafe { WinUsb_GetDescriptor(handle, kind, 0, 0, out.as_mut_ptr(), size, &mut done) } != 0;
    ok && done == size && out.get(1) == Some(&kind)
}

#[derive(Debug)]
struct Interface {
    handle: WINUSB_INTERFACE_HANDLE,
    number: u8,
    alternate: u8,
    initial: u8,
}

/// The WinUSB handles of one function: the primary interface first, then its associated
/// interfaces. On drop each interface returns to its initial alternate setting and is freed,
/// last first.
#[derive(Debug)]
pub(crate) struct WinUsb {
    interfaces: Vec<Interface>,
}

impl Drop for WinUsb {
    fn drop(&mut self) {
        for i in self.interfaces.iter().rev() {
            // SAFETY: handles from WinUsb_Initialize / WinUsb_GetAssociatedInterface, freed once.
            unsafe {
                if i.alternate != i.initial {
                    WinUsb_SetCurrentAlternateSetting(i.handle, i.initial);
                }
                WinUsb_Free(i.handle);
            }
        }
    }
}

impl WinUsb {
    /// `WinUsbDevice::Open` on the WinUSB device `file` (opened for overlapped I/O): reads and
    /// checks the descriptors, opens every interface of the only configuration and puts it in
    /// alternate setting 0. `None` when anything does not match the selection or is not safe
    /// to export.
    pub(crate) fn open(file: HANDLE, vid: u16, pid: u16) -> Option<(Self, RawDevice)> {
        let mut me = Self { interfaces: Vec::new() };
        let mut primary: WINUSB_INTERFACE_HANDLE = std::ptr::null_mut();
        // SAFETY: an open device handle; `primary` receives a handle owned by `me` below.
        if unsafe { WinUsb_Initialize(file, &mut primary) } == 0 {
            return None;
        }
        me.interfaces.push(Interface {
            handle: primary,
            number: 0,
            alternate: 0,
            initial: 0,
        });
        let mut device = [0u8; 18];
        if !read_descriptor(primary, DEVICE, &mut device)
            || device[0] != 18
            || blocked_class(device[4])
            || le16(&device, 8) != usize::from(vid)
            || le16(&device, 10) != usize::from(pid)
            || device[17] != 1
        {
            return None;
        }
        let mut config = vec![0u8; 9];
        if !read_descriptor(primary, CONFIGURATION, &mut config) || le16(&config, 2) < config.len() {
            return None;
        }
        config.resize(le16(&config, 2), 0);
        if !read_descriptor(primary, CONFIGURATION, &mut config) || !safe_configuration(&config) {
            return None;
        }
        for index in 0..config[4].saturating_sub(1) {
            let mut handle: WINUSB_INTERFACE_HANDLE = std::ptr::null_mut();
            // SAFETY: the primary handle; `handle` receives an associated handle owned by `me`.
            if unsafe { WinUsb_GetAssociatedInterface(primary, index, &mut handle) } == 0 {
                return None;
            }
            me.interfaces.push(Interface {
                handle,
                number: 0,
                alternate: 0,
                initial: 0,
            });
        }
        let mut seen = [false; 256];
        for i in &mut me.interfaces {
            let mut d = USB_INTERFACE_DESCRIPTOR::default();
            // SAFETY: an open interface handle; out-parameters.
            let ok = unsafe {
                WinUsb_QueryInterfaceSettings(i.handle, 0, &mut d) != 0
                    && !seen[usize::from(d.bInterfaceNumber)]
                    && WinUsb_GetCurrentAlternateSetting(i.handle, &mut i.initial) != 0
            };
            if !ok {
                return None;
            }
            i.alternate = i.initial;
            // SAFETY: an open interface handle.
            if i.alternate != 0 && unsafe { WinUsb_SetCurrentAlternateSetting(i.handle, 0) } == 0 {
                return None;
            }
            i.alternate = 0;
            i.number = d.bInterfaceNumber;
            seen[usize::from(i.number)] = true;
        }
        let mut speed = 0u8;
        let mut length = 1u32;
        // SAFETY: the primary handle and a one-byte buffer.
        let ok = unsafe { WinUsb_QueryDeviceInformation(primary, DEVICE_SPEED, &mut length, (&raw mut speed).cast()) };
        if ok == 0 || length != 1 {
            return None;
        }
        let numbers: Vec<u8> = me.interfaces.iter().map(|i| i.number).collect();
        let raw = RawDevice::new(&device, &config, vid, pid, speed, &numbers).ok()?;
        Some((me, raw))
    }

    /// The handle of interface `number`.
    pub(crate) fn handle(&self, number: u8) -> Option<WINUSB_INTERFACE_HANDLE> {
        self.interfaces.iter().find(|i| i.number == number).map(|i| i.handle)
    }

    /// `WinUsb_SetCurrentAlternateSetting` (the setting was validated against the descriptors).
    pub(crate) fn set_alternate(&mut self, number: u8, alternate: u8) -> bool {
        let Some(i) = self.interfaces.iter_mut().find(|i| i.number == number) else {
            return false;
        };
        // SAFETY: an open interface handle.
        if unsafe { WinUsb_SetCurrentAlternateSetting(i.handle, alternate) } == 0 {
            return false;
        }
        i.alternate = alternate;
        true
    }

    /// `WinUsb_ResetPipe` on interface `number`.
    pub(crate) fn reset_pipe(&self, number: u8, endpoint: u8) -> bool {
        // SAFETY: an open interface handle.
        self.handle(number)
            .is_some_and(|h| unsafe { WinUsb_ResetPipe(h, endpoint) } != 0)
    }
}
