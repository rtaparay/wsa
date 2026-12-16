// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! [`System`] on Android, and the system calls it needs.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr;

use crate::System;

/// The running Android.
pub struct Android;

/// Sets the mode bits that new files and folders do not get, here and in the programs started.
pub fn set_umask(mask: libc::mode_t) {
    // SAFETY: umask takes any mask and cannot fail.
    unsafe { libc::umask(mask) };
}

fn checked(result: libc::c_int) -> io::Result<()> {
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn c_path(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

impl System for Android {
    #[cfg(target_os = "android")]
    fn abi(&self) -> String {
        wsa_guest::property::get("ro.product.cpu.abi").unwrap_or_default()
    }

    #[cfg(not(target_os = "android"))]
    fn abi(&self) -> String {
        String::new()
    }

    fn run(&self, command: &mut Command) -> bool {
        command.status().is_ok_and(|status| status.success())
    }

    fn output(&self, command: &mut Command) -> Option<Vec<u8>> {
        command.stderr(Stdio::null()).output().ok().map(|output| output.stdout)
    }

    fn mount_tmpfs(&self, source: &str, target: &Path) -> io::Result<()> {
        const TMPFS: &CStr = c"tmpfs";
        const OPTIONS: &CStr = c"mode=0755";
        let (source, target) = (CString::new(source)?, c_path(target)?);
        // SAFETY: the strings are NUL-terminated and live across the call.
        checked(unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                TMPFS.as_ptr(),
                0,
                OPTIONS.as_ptr().cast(),
            )
        })
    }

    fn make_private(&self, target: &Path) -> io::Result<()> {
        let target = c_path(target)?;
        // SAFETY: `target` is NUL-terminated and lives across the call; MS_PRIVATE ignores the rest.
        checked(unsafe { libc::mount(ptr::null(), target.as_ptr(), ptr::null(), libc::MS_PRIVATE, ptr::null()) })
    }

    fn load_module(&self, module: &Path) -> io::Result<()> {
        let module = File::open(module)?;
        const PARAMETERS: &CStr = c"";
        // SAFETY: the descriptor is open, the parameters are NUL-terminated and the flags are 0.
        let loaded = unsafe { libc::syscall(libc::SYS_finit_module, module.as_raw_fd(), PARAMETERS.as_ptr(), 0) };
        checked(if loaded == 0 { 0 } else { -1 })
    }

    fn sync(&self) {
        // SAFETY: sync has no requirements and cannot fail.
        unsafe { libc::sync() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wsa-rootmode-{}-{name}", std::process::id()));
        files::fresh_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn programs_and_their_ends() {
        let shell = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        assert!(Android.run(&mut shell("exit 0")));
        assert!(!Android.run(&mut shell("exit 1")));
        assert!(!Android.run(&mut Command::new("/no/such/program")));
        assert_eq!(
            Android.output(&mut shell("echo 30200; echo no >&2; exit 1")).as_deref(),
            Some(&b"30200\n"[..])
        );
        assert!(Android.output(&mut Command::new("/no/such/program")).is_none());
    }

    #[test]
    fn what_is_not_a_module_does_not_load() {
        let dir = temp("module");
        let module = dir.join("empty.ko");
        assert!(Android.load_module(&module).is_err());
        std::fs::write(&module, "").unwrap();
        assert!(Android.load_module(&module).is_err());
        files::remove_dir(&dir).unwrap();
    }

    /// As root in a mount namespace of its own:
    /// `sudo unshare -m <test program> --ignored mounts`.
    #[test]
    #[ignore = "needs root and a mount namespace of its own"]
    fn mounts() {
        let dir = temp("mounts");
        let entry = || {
            let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
            let line = mounts.lines().find(|line| line.contains(&*dir.to_string_lossy()));
            line.map(str::to_owned)
        };
        // Below a shared mount, where a new one is shared as well.
        // SAFETY: `/` is NUL-terminated; the flags change how this namespace's mounts propagate.
        checked(unsafe {
            libc::mount(
                ptr::null(),
                c"/".as_ptr(),
                ptr::null(),
                libc::MS_SHARED | libc::MS_REC,
                ptr::null(),
            )
        })
        .unwrap();
        Android.mount_tmpfs("magisk", &dir).unwrap();
        let line = entry().unwrap();
        assert!(line.contains(" shared:") && line.contains(" - tmpfs magisk "), "{line}");
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&dir).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o755);
        Android.make_private(&dir).unwrap();
        assert!(!entry().unwrap().contains(" shared:"));
        assert!(Android.mount_tmpfs("magisk", &dir.join("missing")).is_err());
    }
}
