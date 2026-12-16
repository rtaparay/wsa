// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A uinput device (`linux/uinput.h`): the ioctls `touch.cpp` makes, and writes of whole input
//! frames.
#![allow(unsafe_code)]

use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem::{size_of, zeroed};
use std::os::fd::AsRawFd;

use crate::input::{self, InputEvent};

const UINPUT_IOCTL_BASE: u32 = b'U' as u32;

/// `_IOC(dir, 'U', nr, size)` of `asm-generic/ioctl.h`.
const fn ioc(dir: u32, nr: u32, size: usize) -> u32 {
    (dir << 30) | ((size as u32) << 16) | (UINPUT_IOCTL_BASE << 8) | nr
}
const WRITE: u32 = 1;

const UI_DEV_CREATE: u32 = ioc(0, 1, 0);
const UI_DEV_DESTROY: u32 = ioc(0, 2, 0);
const UI_DEV_SETUP: u32 = ioc(WRITE, 3, size_of::<libc::uinput_setup>());
const UI_ABS_SETUP: u32 = ioc(WRITE, 4, size_of::<libc::uinput_abs_setup>());
const UI_SET_EVBIT: u32 = ioc(WRITE, 100, size_of::<libc::c_int>());
const UI_SET_KEYBIT: u32 = ioc(WRITE, 101, size_of::<libc::c_int>());
const UI_SET_PHYS: u32 = ioc(WRITE, 108, size_of::<*const libc::c_char>());
const UI_SET_PROPBIT: u32 = ioc(WRITE, 110, size_of::<libc::c_int>());

/// The identity of a device (`struct input_id` and the name in `struct uinput_setup`).
#[derive(Clone, Copy, Debug)]
pub struct Identity<'a> {
    /// `BUS_*`.
    pub bustype: u16,
    /// Vendor id.
    pub vendor: u16,
    /// Product id.
    pub product: u16,
    /// Version.
    pub version: u16,
    /// Name, at most `UINPUT_MAX_NAME_SIZE - 1` bytes (longer names are cut, as `strlcpy` does).
    pub name: &'a str,
}

/// `/dev/uinput`, opened for writing. The device it created is destroyed when dropped.
#[derive(Debug)]
pub struct Device {
    file: File,
    created: bool,
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Device {
    /// Opens `/dev/uinput` (`O_WRONLY | O_CLOEXEC`).
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new().write(true).open("/dev/uinput")?;
        Ok(Self { file, created: false })
    }

    fn set(&self, request: u32, value: libc::c_int) -> io::Result<()> {
        // SAFETY: the UI_SET_*BIT requests take an int by value; the descriptor is valid.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, value) })
    }

    /// `UI_SET_EVBIT`.
    pub fn set_evbit(&self, kind: u16) -> io::Result<()> {
        self.set(UI_SET_EVBIT, libc::c_int::from(kind))
    }

    /// `UI_SET_KEYBIT`.
    pub fn set_keybit(&self, code: u16) -> io::Result<()> {
        self.set(UI_SET_KEYBIT, libc::c_int::from(code))
    }

    /// `UI_SET_PROPBIT`.
    pub fn set_propbit(&self, property: u16) -> io::Result<()> {
        self.set(UI_SET_PROPBIT, libc::c_int::from(property))
    }

    /// `UI_ABS_SETUP`: an absolute axis from 0 to `maximum`.
    pub fn abs_setup(&self, code: u16, maximum: i32) -> io::Result<()> {
        // SAFETY: uinput_abs_setup is plain old data; all zeroes is a valid value.
        let mut axis: libc::uinput_abs_setup = unsafe { zeroed() };
        axis.code = code;
        axis.absinfo.minimum = 0;
        axis.absinfo.maximum = maximum;
        // SAFETY: UI_ABS_SETUP reads a uinput_abs_setup, which `axis` is, for the call only.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), UI_ABS_SETUP as _, std::ptr::from_ref(&axis)) })
    }

    /// `UI_DEV_SETUP`.
    pub fn dev_setup(&self, id: &Identity<'_>) -> io::Result<()> {
        // SAFETY: uinput_setup is plain old data; all zeroes is a valid value.
        let mut setup: libc::uinput_setup = unsafe { zeroed() };
        setup.id.bustype = id.bustype;
        setup.id.vendor = id.vendor;
        setup.id.product = id.product;
        setup.id.version = id.version;
        // Leave the last byte NUL, like strlcpy.
        for (dst, &src) in setup
            .name
            .iter_mut()
            .zip(id.name.as_bytes())
            .take(libc::UINPUT_MAX_NAME_SIZE - 1)
        {
            *dst = src as libc::c_char;
        }
        // SAFETY: UI_DEV_SETUP reads a uinput_setup, which `setup` is, for the call only.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_SETUP as _, std::ptr::from_ref(&setup)) })
    }

    /// `UI_SET_PHYS`: the physical path (the input port a display can be tied to).
    pub fn set_phys(&self, phys: &CStr) -> io::Result<()> {
        // SAFETY: UI_SET_PHYS reads a NUL-terminated string, which `phys` is, during the call.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), UI_SET_PHYS as _, phys.as_ptr()) })
    }

    /// `UI_DEV_CREATE`.
    pub fn create(&mut self) -> io::Result<()> {
        // SAFETY: UI_DEV_CREATE takes no argument; the descriptor is valid.
        check(unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_CREATE as _) })?;
        self.created = true;
        Ok(())
    }

    /// Writes the events with one `write`, so that the kernel stamps them with one time. A short
    /// write is an error.
    pub fn write_events(&self, events: &[InputEvent]) -> io::Result<()> {
        let bytes = input::encode(events);
        let n = loop {
            match (&self.file).write(&bytes) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                other => break other?,
            }
        };
        if n != bytes.len() {
            return Err(io::Error::other("short write"));
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if self.created {
            // SAFETY: UI_DEV_DESTROY takes no argument; the descriptor is valid until `file` drops.
            unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY as _) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn requests_match_linux_uinput_h() {
        assert_eq!((UI_DEV_CREATE, UI_DEV_DESTROY), (0x5501, 0x5502));
        assert_eq!((UI_DEV_SETUP, UI_ABS_SETUP), (0x405c_5503, 0x401c_5504));
        assert_eq!((UI_SET_EVBIT, UI_SET_KEYBIT), (0x4004_5564, 0x4004_5565));
        assert_eq!((UI_SET_PHYS, UI_SET_PROPBIT), (0x4008_556c, 0x4004_556e));
    }
}
