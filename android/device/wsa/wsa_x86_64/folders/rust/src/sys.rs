// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The system calls only wsa-folders needs: mount(2), umount2(2) and the SELinux label (the
//! `security.selinux` xattr, as libselinux's getfilecon and setfilecon do). Every `unsafe` block of
//! the daemon is here.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

fn errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)
}

fn cstring(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

// ---- Mounts ----

/// mount(2): 0 or the errno.
pub fn mount(source: &str, target: &[u8], fstype: &str, flags: libc::c_ulong, data: &[u8]) -> i32 {
    let (Ok(source), Ok(target), Ok(fstype), Ok(data)) = (
        cstring(source.as_bytes()),
        cstring(target),
        cstring(fstype.as_bytes()),
        cstring(data),
    ) else {
        return libc::EINVAL;
    };
    // SAFETY: every pointer is a NUL-terminated string that outlives the call.
    let r = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            data.as_ptr().cast(),
        )
    };
    if r == 0 {
        0
    } else {
        errno()
    }
}

/// umount2(2) with MNT_DETACH: 0 or the errno.
pub fn umount_detached(target: &[u8]) -> i32 {
    let Ok(target) = cstring(target) else {
        return libc::EINVAL;
    };
    // SAFETY: `target` is a NUL-terminated string that outlives the call.
    if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) } == 0 {
        0
    } else {
        errno()
    }
}

// ---- SELinux labels ----

const SELINUX_XATTR: &CStr = c"security.selinux";

/// getfilecon(3): the context of `path` (following links), without its NUL.
pub fn file_context(path: &str) -> io::Result<Vec<u8>> {
    let path = cstring(path.as_bytes())?;
    let mut buf = vec![0u8; 256];
    loop {
        // SAFETY: `path` and the name are NUL-terminated; `buf` is valid for `buf.len()` bytes.
        let n = unsafe {
            libc::getxattr(
                path.as_ptr(),
                SELINUX_XATTR.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n >= 0 {
            buf.truncate(n as usize);
            while buf.last() == Some(&0) {
                buf.pop();
            }
            return Ok(buf);
        }
        if errno() != libc::ERANGE || buf.len() >= 4096 {
            return Err(io::Error::last_os_error());
        }
        buf.resize(buf.len() * 4, 0);
    }
}

/// setfilecon(3) of `path` (following links): the context with its NUL, as libselinux sets it.
pub fn set_file_context(path: &[u8], context: &[u8]) -> io::Result<()> {
    let path = cstring(path)?;
    let value = cstring(context)?;
    let bytes = value.as_bytes_with_nul();
    // SAFETY: `path` and the name are NUL-terminated; `bytes` is valid for its length.
    let r = unsafe {
        libc::setxattr(
            path.as_ptr(),
            SELINUX_XATTR.as_ptr(),
            bytes.as_ptr().cast(),
            bytes.len(),
            0,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// fsetfilecon(3).
pub fn set_fd_context(fd: BorrowedFd<'_>, context: &[u8]) -> io::Result<()> {
    let value = cstring(context)?;
    let bytes = value.as_bytes_with_nul();
    // SAFETY: the name is NUL-terminated; `bytes` is valid for its length; `fd` is valid.
    let r = unsafe {
        libc::fsetxattr(
            fd.as_raw_fd(),
            SELINUX_XATTR.as_ptr(),
            bytes.as_ptr().cast(),
            bytes.len(),
            0,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
