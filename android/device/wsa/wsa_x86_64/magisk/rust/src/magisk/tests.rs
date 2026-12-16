// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
use std::os::unix::fs::PermissionsExt;

use wsa_rootmode::fake::Fake;
use wsa_rootmode::files;

use super::step;

const DELIVERED: &str = "/data/adb/wsa-magisk/magisk.apk";

/// A Magisk APK of this version: the program's text is what `magisk -V` answers.
fn write_magisk(fake: &Fake, path: &str, version: &str) {
    fake.write_apk(
        path,
        &[
            ("lib/x86_64/libmagisk.so", version),
            ("lib/x86_64/libmagiskpolicy.so", "policy"),
            ("lib/x86_64/libmagiskinit.so", "init"),
            ("lib/x86_64/libmagiskboot.so", "boot"),
            ("lib/x86_64/libbusybox.so", "busybox"),
            ("lib/x86_64/libinit-ld.so", "ld"),
            ("lib/x86/libmagisk.so", "32-bit"),
            ("lib/arm64-v8a/libmagisk.so", "1"),
            ("assets/util_functions.sh", "functions"),
            ("assets/boot_patch.sh", "patch"),
            ("assets/stub.apk", "stub"),
        ],
    );
}

/// An Android with the mode on and Magisk 30.2 delivered.
fn android(name: &str) -> Fake {
    let fake = Fake::new(name, "x86_64");
    fake.write("/data/adb/wsa-magisk/enabled", "");
    write_magisk(&fake, DELIVERED, "30200");
    fake.write("/data/local/tmp/x", "");
    std::fs::create_dir(fake.at("/debug_ramdisk")).unwrap();
    fake
}

fn names(fake: &Fake, dir: &str) -> Vec<String> {
    files::entries(&fake.at(dir))
        .iter()
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn mode(fake: &Fake, path: &str) -> u32 {
    std::fs::metadata(fake.at(path)).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_start_unpacks_and_runs_magisk() {
    let fake = android("start");
    fake.write("/data/adb/magisk/busybox", "old");
    fake.write("/data/adb/magisk/kept", "kept");
    let (outcome, calls) = fake.step(step, "post-fs-data");
    assert_eq!(outcome, Ok(()));
    let unzip = "unzip -o -q -j /data/adb/wsa-magisk/magisk.apk";
    assert_eq!(
        calls,
        [
            format!("{unzip} lib/x86_64/libmagisk.so -d /data/adb/wsa-magisk/probe").as_str(),
            "/data/adb/wsa-magisk/probe/magisk -V",
            &format!("{unzip} lib/x86_64/* -d /data/adb/magisk.new"),
            &format!("{unzip} lib/x86/libmagisk.so -d /data/adb/magisk.new/32"),
            &format!("{unzip} assets/*.sh -d /data/adb/magisk.new"),
            "mount tmpfs magisk /debug_ramdisk",
            "mount tmpfs magisk /debug_ramdisk/.magisk/worker",
            "make private /debug_ramdisk/.magisk/worker",
            "MAGISKTMP=/debug_ramdisk MAKEDEV=1 /debug_ramdisk/magisk --preinit-device",
            "MAGISKTMP=/debug_ramdisk /debug_ramdisk/magiskpolicy --live --magisk",
            "MAGISKTMP=/debug_ramdisk /debug_ramdisk/magisk --post-fs-data",
        ]
    );
    assert_eq!(
        names(&fake, "/data/adb/magisk"),
        [
            "boot_patch.sh",
            "busybox",
            "kept",
            "magisk",
            "magisk32",
            "magiskboot",
            "magiskinit",
            "magiskpolicy",
            "util_functions.sh"
        ]
    );
    assert_eq!(fake.read("/data/adb/magisk/busybox").as_deref(), Some("busybox"));
    assert_eq!(fake.read("/data/adb/magisk/magisk32").as_deref(), Some("32-bit"));
    assert_eq!(mode(&fake, "/data/adb/magisk/kept"), 0o755);
    assert_eq!(names(&fake, "/data/adb/wsa-magisk"), ["enabled", "magisk.apk"]);
    assert_eq!(
        names(&fake, "/data/adb"),
        ["magisk", "modules", "post-fs-data.d", "service.d", "wsa-magisk"]
    );
    assert_eq!(
        names(&fake, "/debug_ramdisk"),
        ["magisk", "magisk32", "magiskpolicy", "resetprop", "su", "supolicy"]
    );
    let link = |name: &str| std::fs::read_link(fake.at("/debug_ramdisk").join(name)).unwrap();
    assert_eq!(link("su").to_str(), Some("./magisk"));
    assert_eq!(link("resetprop").to_str(), Some("./magisk"));
    assert_eq!(link("supolicy").to_str(), Some("./magiskpolicy"));
    assert_eq!(mode(&fake, "/debug_ramdisk/su"), 0o755);
    assert_eq!(names(&fake, "/debug_ramdisk/.magisk"), ["config", "device", "worker"]);

    // The later steps run the Magisk that was started.
    for (name, argument) in [("service", "--service"), ("zygote-restart", "--zygote-restart")] {
        assert_eq!(
            fake.step(step, name),
            (Ok(()), vec![format!("/debug_ramdisk/magisk {argument}")])
        );
    }
}

#[test]
fn the_rules_of_the_modules_are_applied() {
    let fake = android("rules");
    fake.write("/debug_ramdisk/.magisk/preinit/sepolicy.rule", "allow");
    let (_, calls) = fake.step(step, "post-fs-data");
    assert!(calls.contains(
        &"MAGISKTMP=/debug_ramdisk /debug_ramdisk/magiskpolicy --live --magisk \
          --apply /debug_ramdisk/.magisk/preinit/sepolicy.rule"
            .to_owned()
    ));
}

#[test]
fn the_newest_magisk_runs() {
    // (delivered, installed app, what runs)
    for (delivered, installed, runs) in [
        ("30200", "30300", "30300"),
        ("30200", "30200\n", "30200"), // the delivered one stays at the same version
        ("30200", "29000", "30200"),
        ("30200", "not a version", "30200"),
        ("broken", "1", "1"),
    ] {
        let fake = android("newest");
        write_magisk(&fake, DELIVERED, delivered);
        write_magisk(
            &fake,
            "/data/app/~~a==/com.topjohnwu.magisk-b==/base.apk",
            installed.trim(),
        );
        // Neither of these is the Magisk app.
        write_magisk(&fake, "/data/app/~~a==/com.topjohnwu.magiskfake/base.apk", "99999");
        write_magisk(&fake, "/data/app/~~c==/com.example-x==/base.apk", "99999");
        std::fs::create_dir_all(fake.at("/data/app/~~d==/com.topjohnwu.magisk-e==/base.apk")).unwrap();
        assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
        assert_eq!(
            fake.read("/data/adb/magisk/magisk").as_deref(),
            Some(runs),
            "{installed}"
        );
    }
}

#[test]
fn nothing_while_it_is_off_or_not_started() {
    let fake = android("off");
    for name in ["service", "boot-complete", "zygote-restart", "", "other"] {
        assert_eq!(fake.step(step, name), (Ok(()), vec![]));
    }
    fake.write("/debug_ramdisk/magisk", "");
    assert_eq!(fake.step(step, "service"), (Ok(()), vec![])); // not executable
    std::fs::remove_file(fake.at(DELIVERED)).unwrap();
    assert_eq!(fake.step(step, "post-fs-data"), (Ok(()), vec![]));
    write_magisk(&fake, DELIVERED, "30200");
    std::fs::remove_file(fake.at("/data/adb/wsa-magisk/enabled")).unwrap();
    assert_eq!(fake.step(step, "post-fs-data"), (Ok(()), vec![]));
}

#[test]
fn what_fails_is_said() {
    let fake = android("fails");
    let outcome = |failing: &'static str| {
        fake.fail(&[failing]);
        fake.step(step, "post-fs-data").0.unwrap_err()
    };
    let cannot_unpack = "cannot unpack /data/adb/wsa-magisk/magisk.apk";
    assert_eq!(outcome("unzip"), cannot_unpack);
    assert_eq!(
        outcome("unzip -o -q -j /data/adb/wsa-magisk/magisk.apk lib/x86/"),
        cannot_unpack
    );
    assert_eq!(
        outcome("mount tmpfs magisk /debug_ramdisk"),
        "cannot mount /debug_ramdisk"
    );
    fake.write_apk(
        DELIVERED,
        &[("lib/x86_64/libmagisk.so", "1"), ("lib/x86/libmagisk.so", "1")],
    );
    assert_eq!(outcome("none"), "/data/adb/wsa-magisk/magisk.apk is not a Magisk APK");
    // Not a reason to stop: an APK without scripts, and a worker that is not mounted.
    write_magisk(&fake, DELIVERED, "30200");
    fake.fail(&["unzip -o -q -j /data/adb/wsa-magisk/magisk.apk assets", "make private"]);
    assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
}

#[test]
fn the_app_is_installed_when_it_is_missing() {
    let fake = android("app");
    assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
    let run = "/debug_ramdisk/magisk --boot-complete";
    let path = "pm path com.topjohnwu.magisk";
    let install = "pm install -r -g /data/local/tmp/wsa-magisk.apk";
    let calls = |calls: &[&str]| calls.iter().map(|&call| call.to_owned()).collect::<Vec<_>>();
    assert_eq!(fake.step(step, "boot-complete"), (Ok(()), calls(&[run, path])));
    fake.fail(&["pm path"]);
    assert_eq!(fake.step(step, "boot-complete"), (Ok(()), calls(&[run, path, install])));
    fake.fail(&["pm"]);
    assert_eq!(
        fake.step(step, "boot-complete"),
        (
            Err("cannot install the Magisk app".into()),
            calls(&[run, path, install])
        )
    );
    assert!(!fake.at("/data/local/tmp/wsa-magisk.apk").exists());
}
