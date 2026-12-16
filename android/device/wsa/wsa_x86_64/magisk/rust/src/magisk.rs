// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The steps of Magisk mode.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use wsa_rootmode::{files, Device, Fail, Outcome};

/// `magisk.apk` from WSA-Rust, and the flag `enabled`.
const STORE: &str = "/data/adb/wsa-magisk";
/// Magisk's folder for its binaries and scripts.
const BIN: &str = "/data/adb/magisk";
/// Magisk's runtime folder on Android 10+ without `/sbin`.
const TMP: &str = "/debug_ramdisk";
const APP: &str = "com.topjohnwu.magisk";

/// Magisk's programs in its APK and the names Magisk itself gives them.
const PROGRAMS: [(&str, &str); 6] = [
    ("libmagisk.so", "magisk"),
    ("32/libmagisk.so", "magisk32"),
    ("libmagiskpolicy.so", "magiskpolicy"),
    ("libmagiskinit.so", "magiskinit"),
    ("libmagiskboot.so", "magiskboot"),
    ("libbusybox.so", "busybox"),
];

/// Runs one step, or nothing when the mode is off or the step is none of them.
pub fn step(device: &Device<'_>, name: &str) -> Outcome {
    let mode = Mode {
        device,
        store: device.at(STORE),
        bin: device.at(BIN),
        tmp: device.at(TMP),
    };
    if !mode.store.join("enabled").is_file() || !mode.apk().is_file() {
        return Ok(());
    }
    let started = files::executable(&mode.tmp.join("magisk"));
    match name {
        "post-fs-data" => mode.post_fs_data(),
        "service" if started => mode.magisk("--service"),
        "boot-complete" if started => mode.boot_complete(),
        "zygote-restart" if started => mode.magisk("--zygote-restart"),
        _ => Ok(()),
    }
}

struct Mode<'a> {
    device: &'a Device<'a>,
    store: PathBuf,
    bin: PathBuf,
    tmp: PathBuf,
}

impl Mode<'_> {
    /// The APK WSA-Rust delivered.
    fn apk(&self) -> PathBuf {
        self.store.join("magisk.apk")
    }

    /// Runs the started Magisk; its exit code does not matter, as in a patched boot image.
    fn magisk(&self, argument: &str) -> Outcome {
        self.device
            .system
            .run(Command::new(self.tmp.join("magisk")).arg(argument));
        Ok(())
    }

    /// Magisk's version code (e.g. 31100) inside an APK: its own binary answers `magisk -V`. 0 when
    /// there is none.
    fn apk_version(&self, apk: &Path) -> i64 {
        let probe = self.store.join("probe");
        let version = (|| {
            files::fresh_dir(&probe).ok()?;
            let library = format!("lib/{}/libmagisk.so", self.device.abi().main);
            if !self.device.unzip(apk, &library, &probe) {
                return None;
            }
            let magisk = probe.join("magisk");
            fs::rename(probe.join("libmagisk.so"), &magisk).ok()?;
            files::set_mode(&magisk, 0o700).ok()?;
            let answer = self.device.system.output(Command::new(&magisk).arg("-V"))?;
            std::str::from_utf8(&answer).ok()?.trim().parse().ok()
        })();
        let _ = files::remove_dir(&probe);
        version.unwrap_or(0)
    }

    /// The APK to run Magisk from: the one WSA-Rust delivered, or the Magisk app when Magisk
    /// updated itself later - Android lets only an update signed like the installed app replace it.
    fn newest_apk(&self) -> PathBuf {
        let mut best = self.apk();
        let mut best_version = self.apk_version(&best);
        // /data/app/*/com.topjohnwu.magisk-*/base.apk
        let app = format!("{APP}-");
        for folder in files::entries(&self.device.at("/data/app")) {
            for installed in files::entries(&folder) {
                let ours = installed
                    .file_name()
                    .is_some_and(|name| name.as_bytes().starts_with(app.as_bytes()));
                let apk = installed.join("base.apk");
                if !ours || !apk.is_file() {
                    continue;
                }
                let version = self.apk_version(&apk);
                if version > best_version {
                    best = apk;
                    best_version = version;
                }
            }
        }
        best
    }

    /// Magisk's files under the names Magisk itself gives them.
    fn unpack(&self, apk: &Path) -> Outcome {
        let abi = self.device.abi();
        let new = self.device.at(&format!("{BIN}.new"));
        let cannot_unpack = || Fail::new(format!("cannot unpack {}", apk.display()));
        files::fresh_dir(&new)
            .and_then(|()| fs::create_dir(new.join("32")))
            .map_err(|_| Fail::new(format!("cannot create {}", new.display())))?;
        if !self.device.unzip(apk, &format!("lib/{}/*", abi.main), &new)
            || !self
                .device
                .unzip(apk, &format!("lib/{}/libmagisk.so", abi.secondary), &new.join("32"))
        {
            return Err(cannot_unpack());
        }
        self.device.unzip(apk, "assets/*.sh", &new);
        for (library, program) in PROGRAMS {
            fs::rename(new.join(library), new.join(program))
                .map_err(|_| Fail::new(format!("{} is not a Magisk APK", apk.display())))?;
        }
        let _ = files::remove_dir(&new.join("32"));
        for file in files::entries(&new) {
            let name = file.file_name().unwrap_or_default().as_bytes();
            if name.starts_with(b"lib") && name.ends_with(b".so") {
                let _ = files::remove(&file);
            }
        }
        for folder in [
            BIN,
            "/data/adb/modules",
            "/data/adb/post-fs-data.d",
            "/data/adb/service.d",
        ] {
            let _ = fs::create_dir_all(self.device.at(folder));
        }
        let mut updated = true;
        for file in files::entries(&new) {
            updated &= files::copy(&file, &self.bin.join(file.file_name().unwrap_or_default()), 0o755).is_ok();
        }
        if !updated {
            return Err(Fail::new(format!("cannot update {}", self.bin.display())));
        }
        for file in files::entries(&self.bin) {
            let _ = files::set_mode(&file, 0o755);
        }
        let _ = files::remove_dir(&new);
        Ok(())
    }

    fn post_fs_data(&self) -> Outcome {
        let system = self.device.system;
        self.unpack(&self.newest_apk())?;
        system
            .mount_tmpfs("magisk", &self.tmp)
            .map_err(|_| Fail::new(format!("cannot mount {}", self.tmp.display())))?;
        // From here on a missing piece does not stop the rest: Magisk does what it can with it.
        for file in ["magisk", "magisk32", "magiskpolicy"] {
            let _ = files::copy(&self.bin.join(file), &self.tmp.join(file), 0o755);
            // su runs as every app's uid
        }
        for (target, link) in [
            ("./magisk", "su"),
            ("./magisk", "resetprop"),
            ("./magiskpolicy", "supolicy"),
        ] {
            let _ = symlink(target, self.tmp.join(link));
        }
        let own = self.tmp.join(".magisk");
        let worker = own.join("worker");
        let _ = fs::create_dir_all(own.join("device"));
        let _ = fs::create_dir_all(&worker);
        let _ = system.mount_tmpfs("magisk", &worker);
        let _ = system.make_private(&worker);
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(own.join("config"));
        let quiet = |program: &str| {
            let mut command = Command::new(self.tmp.join(program));
            command.env("MAGISKTMP", &self.tmp);
            command.stdout(Stdio::null()).stderr(Stdio::null());
            command
        };
        system.run(quiet("magisk").env("MAKEDEV", "1").arg("--preinit-device"));
        // The running policy: WSA's vendor precompiled_sepolicy is Microsoft's Android 13 one, while
        // Android 15 compiled the policy that runs at boot from system, system_ext and vendor.
        let mut policy = quiet("magiskpolicy");
        policy.args(["--live", "--magisk"]);
        let rule = own.join("preinit/sepolicy.rule");
        if rule.is_file() {
            policy.arg("--apply").arg(rule);
        }
        system.run(&mut policy);
        system.run(
            Command::new(self.tmp.join("magisk"))
                .env("MAGISKTMP", &self.tmp)
                .arg("--post-fs-data"),
        );
        Ok(())
    }

    fn boot_complete(&self) -> Outcome {
        self.magisk("--boot-complete")?;
        let copy = self.device.at("/data/local/tmp/wsa-magisk.apk");
        if !self.device.install_app(APP, &self.apk(), &copy) {
            return Err(Fail::new("cannot install the Magisk app"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
