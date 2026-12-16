// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, SystemTime};

use wsa_rootmode::fake::Fake;

use super::step;

const STARTS: &str = "/data/adb/wsa-kernelsu/starts";
const HELD: &str = "/data/adb/wsa-kernelsu/held";
const FLAG: &str = "/data/adb/wsa-kernelsu/enabled";
const TWO_STARTS: &str = "two starts with KernelSU-Next did not complete: \
                          held off until the mode is turned off and on in WSA-Rust";
const STILL_HELD: &str = "held: two starts with KernelSU-Next did not complete; \
                          turn the mode off and on in WSA-Rust to try again";

/// An Android with the mode on.
fn android(name: &str) -> Fake {
    let fake = Fake::new(name, "x86_64");
    fake.write(FLAG, "");
    fake.write("/system_ext/etc/kernelsu/kernelsu.ko", "module");
    fake.write_apk(
        "/data/adb/wsa-kernelsu/manager.apk",
        &[("lib/x86_64/libksud.so", "ksud1"), ("lib/arm64-v8a/libksud.so", "arm")],
    );
    fake.write("/data/local/tmp/x", "");
    fake.write("/proc/modules", "kernelsu_not 1 0\n");
    fake
}

/// The end of a start: the module is gone.
fn restart(fake: &Fake) {
    fake.write("/proc/modules", "");
}

#[test]
fn a_start_loads_the_module_and_runs_ksud() {
    let fake = android("start");
    let (outcome, calls) = fake.step(step, "post-fs-data");
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        calls,
        [
            "sync",
            "unzip -o -q -j /data/adb/wsa-kernelsu/manager.apk lib/x86_64/libksud.so -d /data/adb/wsa-kernelsu/probe",
            "load /system_ext/etc/kernelsu/kernelsu.ko",
            "runcon u:r:ksu:s0 /data/adb/ksud post-fs-data",
        ]
    );
    assert_eq!(fake.read(STARTS).as_deref(), Some("1\n"));
    assert_eq!(fake.read("/data/adb/ksud").as_deref(), Some("ksud1"));
    let mode = std::fs::metadata(fake.at("/data/adb/ksud"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert!(!fake.at("/data/adb/ksud.new").exists() && !fake.at("/data/adb/wsa-kernelsu/probe").exists());

    let (outcome, calls) = fake.step(step, "services");
    assert_eq!(outcome, Ok(()));
    assert_eq!(calls, ["runcon u:r:ksu:s0 /data/adb/ksud services"]);

    // The manager is there already.
    let (outcome, calls) = fake.step(step, "boot-completed");
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        calls,
        [
            "runcon u:r:ksu:s0 /data/adb/ksud boot-completed",
            "pm path com.rifsxd.ksunext"
        ]
    );
    assert_eq!(fake.read(STARTS), None);
}

#[test]
fn nothing_without_the_flag_the_manager_or_the_module() {
    for missing in [
        FLAG,
        "/data/adb/wsa-kernelsu/manager.apk",
        "/system_ext/etc/kernelsu/kernelsu.ko",
    ] {
        let fake = android("off");
        fake.write(STARTS, "1\n");
        std::fs::remove_file(fake.at(missing)).unwrap();
        for name in ["post-fs-data", "services", "boot-completed"] {
            assert_eq!(fake.step(step, name), (Ok(()), vec![]));
        }
        assert_eq!(fake.read(STARTS).as_deref(), Some("1\n"));
    }
    let fake = android("other");
    for name in ["", "late-start"] {
        assert_eq!(fake.step(step, name), (Ok(()), vec![]));
    }
}

#[test]
fn late_steps_need_the_module() {
    let fake = android("late");
    fake.write(STARTS, "2\n");
    assert_eq!(fake.step(step, "services"), (Ok(()), vec![]));
    assert_eq!(fake.step(step, "boot-completed"), (Ok(()), vec![]));
    assert_eq!(fake.read(STARTS), None); // a start without the module completed as well
}

#[test]
fn two_failed_starts_hold_it_off_until_it_is_turned_on_again() {
    let fake = android("guard");
    for start in ["1\n", "2\n"] {
        assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
        assert_eq!(fake.read(STARTS).as_deref(), Some(start));
        restart(&fake);
    }
    let (outcome, calls) = fake.step(step, "post-fs-data");
    assert_eq!((outcome, calls), (Err(TWO_STARTS.into()), vec!["sync".into()]));
    assert_eq!((fake.read(HELD).as_deref(), fake.read(STARTS)), (Some(""), None));

    // Held: nothing is tried, for as many starts as it takes.
    for _ in 0..3 {
        assert_eq!(fake.step(step, "post-fs-data"), (Err(STILL_HELD.into()), vec![]));
        assert_eq!(fake.step(step, "boot-completed"), (Ok(()), vec![]));
    }

    // The flag is made anew: two more attempts.
    let flag = std::fs::File::options().write(true).open(fake.at(FLAG)).unwrap();
    flag.set_modified(SystemTime::now() + Duration::from_secs(1)).unwrap();
    for _ in 0..2 {
        assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
        restart(&fake);
    }
    assert_eq!(fake.read(HELD), None);
    assert_eq!(fake.step(step, "post-fs-data").0, Err(TWO_STARTS.into()));
}

#[test]
fn a_start_that_completes_or_shuts_down_does_not_count() {
    let fake = android("completes");
    for shut_down in [true, false, true, true, false] {
        assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
        assert_eq!(fake.read(STARTS).as_deref(), Some("1\n"));
        if shut_down {
            std::fs::remove_file(fake.at(STARTS)).unwrap(); // wsa-kernelsu.rc, on shutdown
        } else {
            assert_eq!(fake.step(step, "boot-completed").0, Ok(()));
        }
        restart(&fake);
    }
}

#[test]
fn a_damaged_count_starts_again() {
    let fake = android("damaged");
    for text in ["", "\0\0", "x"] {
        fake.write(STARTS, text);
        assert_eq!(fake.step(step, "post-fs-data").0, Ok(()));
        assert_eq!(fake.read(STARTS).as_deref(), Some("1\n"));
        restart(&fake);
    }
}

#[test]
fn a_start_that_cannot_be_counted_goes_on_without_it() {
    let fake = android("uncounted");
    std::fs::create_dir(fake.at(STARTS)).unwrap();
    assert_eq!(
        fake.step(step, "post-fs-data"),
        (Err("cannot write /data/adb/wsa-kernelsu/starts".into()), vec![])
    );
}

#[test]
fn magisk_mode_comes_first() {
    let fake = android("both");
    fake.write("/data/adb/wsa-magisk/enabled", "");
    assert_eq!(
        fake.step(step, "post-fs-data"),
        (Err("Magisk mode is on as well: KernelSU-Next stays off".into()), vec![])
    );
    assert_eq!(fake.read(STARTS), None);
}

#[test]
fn what_fails_is_said() {
    let fake = android("fails");
    fake.fail(&["load"]);
    let (outcome, calls) = fake.step(step, "post-fs-data");
    assert_eq!(outcome, Err("cannot load /system_ext/etc/kernelsu/kernelsu.ko".into()));
    assert!(!calls.iter().any(|call| call.starts_with("runcon")));

    fake.fail(&["pm"]);
    restart(&fake);
    fake.write("/proc/modules", "kernelsu 1 0\n");
    let (outcome, calls) = fake.step(step, "boot-completed");
    assert_eq!(outcome, Err("cannot install the KernelSU-Next manager".into()));
    assert_eq!(
        calls[1..],
        [
            "pm path com.rifsxd.ksunext",
            "pm install -r -g /data/local/tmp/wsa-kernelsu-manager.apk"
        ]
    );
    assert!(!fake.at("/data/local/tmp/wsa-kernelsu-manager.apk").exists());

    fake.fail(&["pm path"]);
    assert_eq!(fake.step(step, "boot-completed").0, Ok(()));

    fake.write_apk("/data/adb/wsa-kernelsu/manager.apk", &[("lib/x86/libksud.so", "x")]);
    assert_eq!(
        fake.step(step, "post-fs-data").0,
        Err("no ksud for x86_64 in /data/adb/wsa-kernelsu/manager.apk".into())
    );
}

#[test]
fn ksud_is_replaced_by_the_delivered_one() {
    let fake = android("ksud");
    fake.write("/data/adb/ksud", "of the manager's update");
    fake.write("/proc/modules", "kernelsu 1 0\n"); // loaded already
    let (outcome, calls) = fake.step(step, "post-fs-data");
    assert_eq!(outcome, Ok(()));
    assert!(!calls.iter().any(|call| call.starts_with("load")));
    assert_eq!(fake.read("/data/adb/ksud").as_deref(), Some("ksud1"));
}
