// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What `wsa-magisk` and `wsa-kernelsu` share: root for apps through Magisk or KernelSU-Next,
//! started by init as root before zygote (ports of `wsa_x86_64/magisk/wsa-magisk.sh` and
//! `wsa_x86_64/kernelsu/wsa-kernelsu.sh`).
//!
//! Both run one step per call (the first argument), do nothing without the files WSA-Rust on
//! Windows puts into `/data/adb`, and say in the kernel's log why a step failed. What they do with
//! files is in the two programs and in [`files`], below a root folder that the tests put somewhere
//! else; everything else they ask of Android goes through [`System`], which the tests replace.
//!
//! They use the tools the scripts used - `unzip`, `pm`, `runcon` - as processes. What the shell
//! did itself or through toybox (copies, mounts, the kernel module) is done here.
#![deny(unsafe_code)]
#![cfg(any(target_os = "android", target_os = "linux"))]

#[cfg(feature = "fake")]
pub mod fake;
pub mod files;
mod sys;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// Why a step ends with exit code 1: the text for the kernel's log.
#[derive(Debug, PartialEq, Eq)]
pub struct Fail(String);

impl Fail {
    /// A step that stops with `why`.
    pub fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }

    /// The text for the kernel's log, without the program's name.
    #[must_use]
    pub fn why(&self) -> &str {
        &self.0
    }
}

/// How a step ends.
pub type Outcome = Result<(), Fail>;

/// What a step asks of Android besides files.
pub trait System {
    /// `ro.product.cpu.abi`; empty when it is not set.
    fn abi(&self) -> String;
    /// Runs the command to its end; whether it ended with exit code 0.
    fn run(&self, command: &mut Command) -> bool;
    /// Runs the command and gives what it wrote to its standard output, without its errors.
    /// `None` when it did not start.
    fn output(&self, command: &mut Command) -> Option<Vec<u8>>;
    /// Mounts a new tmpfs of mode 0755 with the name `source` on the folder `target`.
    fn mount_tmpfs(&self, source: &str, target: &Path) -> io::Result<()>;
    /// Makes the mount at `target` private (`mount --make-private`): mounts below it stay in this
    /// mount namespace and its copies.
    fn make_private(&self, target: &Path) -> io::Result<()>;
    /// Loads a kernel module without parameters (`insmod`).
    fn load_module(&self, module: &Path) -> io::Result<()>;
    /// `sync`: what was written is on the disk when the VM dies.
    fn sync(&self);
}

/// The names of the processor's families in an APK's `lib` folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abi {
    /// This processor's.
    pub main: &'static str,
    /// Its 32-bit one.
    pub secondary: &'static str,
}

/// Android, seen by a step.
pub struct Device<'a> {
    root: &'a Path,
    /// What is not a file.
    pub system: &'a dyn System,
}

impl<'a> Device<'a> {
    /// `root` is `/`, or a folder that stands for it in the tests.
    #[must_use]
    pub fn new(root: &'a Path, system: &'a dyn System) -> Self {
        Self { root, system }
    }

    /// Where the absolute path `path` is.
    #[must_use]
    pub fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    /// The processor's family.
    #[must_use]
    pub fn abi(&self) -> Abi {
        if self.system.abi().starts_with("arm64") {
            Abi {
                main: "arm64-v8a",
                secondary: "armeabi-v7a",
            }
        } else {
            Abi {
                main: "x86_64",
                secondary: "x86",
            }
        }
    }

    /// Unpacks the files of `apk` that match `pattern` into `to`, without their folders.
    pub fn unzip(&self, apk: &Path, pattern: &str, to: &Path) -> bool {
        self.system.run(
            Command::new("unzip")
                .args(["-o", "-q", "-j"])
                .args([apk, Path::new(pattern), Path::new("-d"), to])
                .stderr(Stdio::null()),
        )
    }

    /// Installs the manager app from `apk` if `package` is not installed; `false` when that
    /// failed. The package manager reads the APK itself, and from adb's folder it may: a copy
    /// goes to `copy` there, for as long as it takes.
    #[must_use]
    pub fn install_app(&self, package: &str, apk: &Path, copy: &Path) -> bool {
        let pm = |args: &[&Path]| {
            self.system.run(
                Command::new("pm")
                    .args(args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            )
        };
        if pm(&["path".as_ref(), package.as_ref()]) {
            return true;
        }
        let installed =
            files::copy(apk, copy, 0o644).is_ok() && pm(&["install".as_ref(), "-r".as_ref(), "-g".as_ref(), copy]);
        let _ = files::remove(copy);
        installed
    }
}

/// The program `name`: runs `step` with the first argument and gives its exit code - 0, or 1 with
/// the reason in the kernel's log.
pub fn main(name: &str, step: fn(&Device<'_>, &str) -> Outcome) -> ExitCode {
    let argument = std::env::args_os().nth(1).unwrap_or_default();
    let _ = std::env::set_current_dir("/");
    // init's 077 would leave su and the folders of Magisk and KernelSU closed to the apps that use
    // them.
    sys::set_umask(0o022);
    match step(
        &Device::new(Path::new("/"), &sys::Android),
        argument.to_str().unwrap_or_default(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(fail) => {
            if let Ok(mut log) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
                // One write is one line of the kernel's log.
                let _ = log.write_all(format!("{name}: {}\n", fail.why()).as_bytes());
            }
            ExitCode::FAILURE
        }
    }
}
