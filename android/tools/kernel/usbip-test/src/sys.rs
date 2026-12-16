// SPDX-License-Identifier: GPL-2.0-only
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The system calls of an init that `std` does not have.
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr;

/// sysfs on `/sys`.
pub fn mount_sysfs() -> io::Result<()> {
    // SAFETY: the strings are NUL-terminated and live across the call; sysfs takes no data.
    let mounted = unsafe { libc::mount(c"sysfs".as_ptr(), c"/sys".as_ptr(), c"sysfs".as_ptr(), 0, ptr::null()) };
    if mounted != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `finit_module` without parameters.
pub fn load_module(module: &File) -> io::Result<()> {
    // SAFETY: the descriptor is open, the parameters are an empty NUL-terminated string and the
    // flags are 0.
    let loaded = unsafe { libc::syscall(libc::SYS_finit_module, module.as_raw_fd(), c"".as_ptr(), 0) };
    if loaded != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Ends the virtual machine.
pub fn power_off() -> ! {
    // SAFETY: the process is PID 1 of a virtual machine without disks: there is nothing to lose.
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
    std::process::exit(1)
}
