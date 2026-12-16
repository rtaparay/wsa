// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! bionic's system properties (`sys/system_properties.h`), as libc and libbase's
//! `android-base/properties.h` give them to the C++ daemons.
#![allow(unsafe_code)]

use std::ffi::{c_char, c_void, CStr, CString};
use std::io;
use std::time::{Duration, Instant};

extern "C" {
    fn __system_property_read_callback(
        info: *const libc::prop_info,
        callback: extern "C" fn(cookie: *mut c_void, name: *const c_char, value: *const c_char, serial: u32),
        cookie: *mut c_void,
    );
    fn __system_property_wait(
        info: *const libc::prop_info,
        old_serial: u32,
        new_serial: *mut u32,
        timeout: *const libc::timespec,
    ) -> bool;
}

/// Sets `name` to `value`; init refuses it unless the daemon's domain may set the property.
pub fn set(name: &str, value: &str) -> io::Result<()> {
    let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let value = CString::new(value).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: both pointers are NUL-terminated strings that live across the call.
    if unsafe { libc::__system_property_set(name.as_ptr(), value.as_ptr()) } != 0 {
        return Err(io::Error::other("property not set"));
    }
    Ok(())
}

/// A property's value and the serial number it had.
#[derive(Default)]
struct Current {
    value: String,
    serial: u32,
}

extern "C" fn on_read(cookie: *mut c_void, _name: *const c_char, value: *const c_char, serial: u32) {
    // SAFETY: `cookie` is the `Current` that `read` lent for the call, and nothing else uses it
    // meanwhile.
    let current = unsafe { &mut *cookie.cast::<Current>() };
    // SAFETY: bionic passes the value as a NUL-terminated string, valid during the callback.
    current.value = unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned();
    current.serial = serial;
}

/// The property's place in the property area, or null while nobody has set it.
fn find(name: &CStr) -> *const libc::prop_info {
    // SAFETY: `name` is a NUL-terminated string that lives across the call.
    unsafe { libc::__system_property_find(name.as_ptr()) }
}

/// `info` comes from [`find`] and is not null.
fn read(info: *const libc::prop_info) -> Current {
    let mut current = Current::default();
    // SAFETY: `info` came from __system_property_find, which never frees it; `current` outlives
    // the call, the only time the callback runs.
    unsafe { __system_property_read_callback(info, on_read, std::ptr::from_mut(&mut current).cast()) };
    current
}

/// The value of `name`, or `None` when it is not set (or this domain may not read it).
#[must_use]
pub fn get(name: &str) -> Option<String> {
    let info = find(&CString::new(name).ok()?);
    (!info.is_null()).then(|| read(info).value)
}

/// Blocks until `info` (null: any property) changes from `serial`, which it updates; false once
/// `deadline` has passed.
fn wait(info: *const libc::prop_info, serial: &mut u32, deadline: Option<Instant>) -> bool {
    let left = match deadline {
        None => None,
        Some(deadline) => {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            Some(libc::timespec {
                tv_sec: left.as_secs() as libc::time_t,
                tv_nsec: libc::c_long::from(left.subsec_nanos()),
            })
        }
    };
    let timeout = left.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    let old = *serial;
    // SAFETY: `info` is null or came from __system_property_find; `serial` is valid for writes and
    // `timeout` is null or a timespec that lives across the call.
    unsafe { __system_property_wait(info, old, serial, timeout) }
}

/// libbase's `WaitForProperty`: blocks until `name` is `expected`, without polling. False when
/// `timeout` passes first (`None`: no limit).
pub fn wait_for(name: &str, expected: &str, timeout: Option<Duration>) -> bool {
    let Ok(name) = CString::new(name) else { return false };
    let deadline = timeout.and_then(|t| Instant::now().checked_add(t));
    let mut any = 0;
    let info = loop {
        let info = find(&name);
        if !info.is_null() {
            break info;
        }
        if !wait(std::ptr::null(), &mut any, deadline) {
            return false;
        }
    };
    loop {
        let mut current = read(info);
        if current.value == expected {
            return true;
        }
        if !wait(info, &mut current.serial, deadline) {
            return false;
        }
    }
}
