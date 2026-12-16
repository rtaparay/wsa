// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The steps of KernelSU-Next mode.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use wsa_rootmode::{files, Device, Fail, Outcome};

/// `manager.apk` from WSA-Rust, and the flag `enabled`.
const STORE: &str = "/data/adb/wsa-kernelsu";
const MODULE: &str = "/system_ext/etc/kernelsu/kernelsu.ko";
/// Where KernelSU-Next and its manager expect ksud.
const KSUD: &str = "/data/adb/ksud";
const APP: &str = "com.rifsxd.ksunext";
/// KernelSU's own domain.
const CONTEXT: &str = "u:r:ksu:s0";
/// The starts in a row that may fail to complete before KernelSU-Next is held off.
const ATTEMPTS: u32 = 2;

/// Runs one step, or nothing when the mode is off or the step is none of them.
pub fn step(device: &Device<'_>, name: &str) -> Outcome {
    let store = device.at(STORE);
    let mode = Mode {
        device,
        enabled: store.join("enabled"),
        apk: store.join("manager.apk"),
        starts: store.join("starts"),
        held: store.join("held"),
        probe: store.join("probe"),
        module: device.at(MODULE),
        ksud: device.at(KSUD),
    };
    if ![&mode.enabled, &mode.apk, &mode.module]
        .into_iter()
        .all(|file| file.is_file())
    {
        return Ok(());
    }
    match name {
        "post-fs-data" => mode.post_fs_data(),
        "services" if mode.loaded() => mode.run_ksud("services"),
        "boot-completed" => {
            let _ = files::remove(&mode.starts); // this start completed
            if mode.loaded() {
                mode.boot_completed()
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

struct Mode<'a> {
    device: &'a Device<'a>,
    enabled: PathBuf,
    apk: PathBuf,
    /// Starts with `kernelsu.ko` that neither completed nor shut down.
    starts: PathBuf,
    /// [`ATTEMPTS`] such starts in a row: KernelSU-Next is held off.
    held: PathBuf,
    probe: PathBuf,
    module: PathBuf,
    ksud: PathBuf,
}

impl Mode<'_> {
    fn loaded(&self) -> bool {
        fs::read(self.device.at("/proc/modules")).is_ok_and(|modules| {
            modules
                .split(|&c| c == b'\n')
                .any(|line| line.starts_with(b"kernelsu "))
        })
    }

    /// Runs a step of ksud; its exit code does not matter, as in KernelSU-Next's init script.
    fn run_ksud(&self, step: &str) -> Outcome {
        self.device
            .system
            .run(Command::new("runcon").arg(CONTEXT).arg(&self.ksud).arg(step));
        Ok(())
    }

    /// ksud of the manager WSA-Rust delivered: the release of `kernelsu.ko` in this image, so the
    /// two speak the same interface. An update of the manager app does not replace it.
    fn install_ksud(&self) -> Outcome {
        let abi = self.device.abi().main;
        files::fresh_dir(&self.probe).map_err(|_| Fail::new(format!("cannot create {}", self.probe.display())))?;
        if !self
            .device
            .unzip(&self.apk, &format!("lib/{abi}/libksud.so"), &self.probe)
        {
            return Err(Fail::new(format!("no ksud for {abi} in {}", self.apk.display())));
        }
        let delivered = self.probe.join("libksud.so");
        if !files::same(&delivered, &self.ksud) {
            let new = self.device.at(&format!("{KSUD}.new"));
            files::copy(&delivered, &new, 0o755)
                .and_then(|()| fs::rename(&new, &self.ksud))
                .map_err(|_| Fail::new(format!("cannot install {}", self.ksud.display())))?;
        }
        let _ = files::remove_dir(&self.probe);
        Ok(())
    }

    /// Whether the mode was turned on after the hold.
    fn turned_on_again(&self) -> bool {
        let changed = |file| fs::metadata(file).and_then(|m| m.modified());
        matches!((changed(&self.enabled), changed(&self.held)), (Ok(on), Ok(held)) if on > held)
    }

    /// Android must not be left unable to start. If the module or a KernelSU module stops two
    /// starts in a row before boot-completed (a crash of the VM included), the next start goes on
    /// without KernelSU-Next: WSA-Rust on Windows could not turn the mode off, because Android takes
    /// that switch only once it runs. A start Android shut down on purpose does not count
    /// (`../wsa-kernelsu.rc`, on shutdown): WSA-Rust restarts Android when a setting changes, also in
    /// the middle of a start. Turning the mode off and on again in WSA-Rust makes the flag anew,
    /// newer than the hold, and the next start tries again.
    fn guard(&self) -> Outcome {
        if self.held.is_file()
            && !(self.turned_on_again() && files::remove(&self.held).is_ok() && files::remove(&self.starts).is_ok())
        {
            return Err(Fail::new(
                "held: two starts with KernelSU-Next did not complete; \
                 turn the mode off and on in WSA-Rust to try again",
            ));
        }
        // Without a number in the file (the VM died while it was written) it starts again at 0.
        let starts = fs::read_to_string(&self.starts)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .saturating_add(1);
        if starts > ATTEMPTS {
            if fs::write(&self.held, "").is_ok() && files::remove(&self.starts).is_ok() {
                self.device.system.sync();
            }
            return Err(Fail::new(
                "two starts with KernelSU-Next did not complete: \
                 held off until the mode is turned off and on in WSA-Rust",
            ));
        }
        // A start that cannot be counted (a full disk) would not be guarded.
        fs::write(&self.starts, format!("{starts}\n"))
            .map_err(|_| Fail::new(format!("cannot write {}", self.starts.display())))?;
        self.device.system.sync();
        Ok(())
    }

    fn post_fs_data(&self) -> Outcome {
        // WSA-Rust turns one of the two on at a time; both flags mean an interrupted switch.
        if self.device.at("/data/adb/wsa-magisk/enabled").is_file() {
            return Err(Fail::new("Magisk mode is on as well: KernelSU-Next stays off"));
        }
        self.guard()?;
        self.install_ksud()?;
        if !self.loaded() {
            self.device
                .system
                .load_module(&self.module)
                .map_err(|_| Fail::new(format!("cannot load {}", self.module.display())))?;
        }
        self.run_ksud("post-fs-data")
    }

    fn boot_completed(&self) -> Outcome {
        self.run_ksud("boot-completed")?;
        let copy = self.device.at("/data/local/tmp/wsa-kernelsu-manager.apk");
        if !self.device.install_app(APP, &self.apk, &copy) {
            return Err(Fail::new("cannot install the KernelSU-Next manager"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
