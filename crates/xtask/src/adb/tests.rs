// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands against a fake WSA. `testdata` holds what its adb answers, and what the PowerShell
//! scripts wrote for the same answers (PowerShell 7.7, with an adb.exe that replayed them).

use super::appcompat::{self, Row, appcompat};
use super::collect_play::{self, collect};
use super::deploy::{self, deploy, health};
use super::file_lines;
use super::host::{Answer, Host};
use super::time::LocalTime;
use crate::error::{Result, fail};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const COLLECT: &str = include_str!("testdata/collect.txt");
const APPS: &str = include_str!("testdata/appcompat.txt");

/// 2026-12-15 11:22:07 in Peru.
const NOW: LocalTime = LocalTime {
    seconds: 1_797_351_727,
    ticks: 0,
    offset_minutes: -300,
};

/// A WSA that answers from a list and notes what it is asked.
#[derive(Default)]
struct Fake {
    answers: String,
    calls: RefCell<Vec<String>>,
    windows: Vec<&'static str>,
    clock: Cell<Duration>,
    /// How often it says that it has not started yet.
    booting: Cell<u32>,
    cannot_stop: bool,
}

impl Fake {
    fn new(answers: &str) -> Self {
        Self {
            answers: answers.to_owned(),
            ..Self::default()
        }
    }
    fn called(&self, what: &str) -> bool {
        self.calls.borrow().iter().any(|c| c.contains(what))
    }
    fn note(&self, what: String) {
        self.calls.borrow_mut().push(what);
    }
}

impl Host for Fake {
    fn adb(&self, args: &[&str]) -> Result<Answer> {
        self.note(args.join(" "));
        if args[0] == "connect" {
            return Ok(Answer::default());
        }
        assert_eq!(args[0], "-s");
        if args[2] == "pull" {
            fs::write(args[4], format!("bytes of {}\n", args[3])).unwrap();
            return Ok(Answer {
                ok: true,
                ..Answer::default()
            });
        }
        if args[2..] == ["shell", "getprop sys.boot_completed"] && self.booting.get() > 0 {
            self.booting.set(self.booting.get() - 1);
            return Ok(Answer::default());
        }
        let wanted = format!(">>> {}", args[2..].join(" "));
        let mut lines = self.answers.lines().skip_while(|line| *line != wanted);
        let ok = lines.next().is_some();
        let out = lines
            .take_while(|line| !line.starts_with(">>> "))
            .fold(String::new(), |out, line| out + line + "\n");
        Ok(Answer {
            ok,
            out,
            err: String::new(),
        })
    }
    fn stop_wsa(&self) -> Result<()> {
        self.note("stop".into());
        if self.cannot_stop {
            Err(fail("still running"))
        } else {
            Ok(())
        }
    }
    fn open(&self, uri: &str) -> Result<()> {
        self.note(format!("open {uri}"));
        Ok(())
    }
    fn window_shown(&self, package: &str) -> Result<bool> {
        Ok(self.windows.contains(&package))
    }
    fn sleep(&self, time: Duration) {
        self.clock.set(self.clock.get() + time);
    }
    fn clock(&self) -> Duration {
        self.clock.get()
    }
    fn local_time(&self) -> Result<LocalTime> {
        Ok(NOW)
    }
}

/// A folder of its own for a test, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("xtask-adb-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    /// Every file below, with `/` in its name.
    fn files(&self) -> Vec<String> {
        fn walk(folder: &Path, prefix: &str, out: &mut Vec<String>) {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
                if entry.path().is_dir() {
                    walk(&entry.path(), &format!("{name}/"), out);
                } else {
                    out.push(name);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, "", &mut out);
        out.sort();
        out
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// --- collect-play ----------------------------------------------------------------------------

fn collect_options(out: &Folder) -> collect_play::Options {
    collect_play::Options {
        serial: "fake:1".into(),
        out: out.0.clone(),
        dry_run: false,
        min_languages: 3,
    }
}

#[test]
fn collects_as_the_script() {
    let folder = Folder::new("collect");
    let fake = Fake::new(COLLECT);
    collect(&fake, &collect_options(&folder)).unwrap();
    let report = folder.read("20261215-1122/play-apps.json");
    // Only the time differs.
    let without_time = |text: &str| {
        let lines: Vec<&str> = text.lines().filter(|l| !l.contains("\"collected\"")).collect();
        lines.join("\n")
    };
    assert_eq!(
        without_time(&report),
        without_time(include_str!("testdata/play-apps.json"))
    );
    assert_eq!(report, file_lines(&report));
    assert!(report.contains("\"collected\": \"2026-12-15T11:22:07.0000000-05:00\""));
    assert_eq!(folder.files().len(), 10);
    assert_eq!(
        folder.read("20261215-1122/com.google.android.gms/lib/x86/libgms.so"),
        "bytes of /data/app/~~Wk1_a-==/com.google.android.gms-Zz9==/lib/x86/libgms.so\n"
    );
    // What the integration reads.
    let json = wsa_manifest::json::parse(report.as_bytes()).unwrap();
    assert_eq!(json.get("apps").items().len(), 4);
}

#[test]
fn a_dry_run_pulls_nothing() {
    let folder = Folder::new("dry");
    let fake = Fake::new(COLLECT);
    let options = collect_play::Options {
        dry_run: true,
        ..collect_options(&folder)
    };
    collect(&fake, &options).unwrap();
    assert!(!fake.called("pull"));
    assert!(folder.files().is_empty());
}

#[test]
fn collecting_refuses_an_unready_android() {
    let folder = Folder::new("unready");
    let refused = |answers: &str, min_languages: usize| {
        let options = collect_play::Options {
            min_languages,
            ..collect_options(&folder)
        };
        let error = collect(&Fake::new(answers), &options).unwrap_err().to_string();
        assert!(folder.files().is_empty());
        error
    };
    assert!(refused(COLLECT, 4).starts_with("The device lists 3 languages;"));
    assert!(refused("", 3).starts_with("adb shell getprop sys.boot_completed"));
    let starting = COLLECT.replacen("boot_completed\n1\n", "boot_completed\n\n", 1);
    assert_eq!(refused(&starting, 3), "Android at fake:1 has not finished starting.");
    let fresh = COLLECT.replace("/data/app/", "/product/app/");
    assert!(refused(&fresh, 3).starts_with("No updated system apps"));
    let odd = COLLECT.replace("codePath=/product/app/Chrome", "codePath=/apex/x/Chrome");
    assert_eq!(
        refused(&odd, 3),
        "com.android.chrome: unexpected place in the image: /apex/x/Chrome"
    );
    let cut = COLLECT.replace("    </privapp-permissions>\n</permissions>", "");
    assert!(refused(&cut, 3).contains("privapp-permissions-google.xml: "));
}

#[test]
fn the_newest_of_two_library_versions_counts() {
    let library = "  Package [com.google.android.trichromelibrary_700000000] (9):
    codePath=/data/app/~~old==/com.google.android.trichromelibrary_700000000-t==
    versionCode=700000000 minSdk=29 targetSdk=36
    versionName=140
";
    let at = COLLECT.find("  Package [com.android.vending]").unwrap();
    let folder = Folder::new("library");
    collect(
        &Fake::new(&format!("{}{library}{}", &COLLECT[..at], &COLLECT[at..])),
        &collect_options(&folder),
    )
    .unwrap();
    let report = folder.read("20261215-1122/play-apps.json");
    assert_eq!(report.matches("trichromelibrary").count(), 1);
    assert!(report.contains("\"versionCode\": 710000033"));
    assert!(!report.contains("700000000,"));
}

// --- appcompat -------------------------------------------------------------------------------

#[test]
fn reports_apps_as_the_script() {
    let folder = Folder::new("appcompat");
    let options = appcompat::Options {
        packages: vec![],
        wait: 15,
        serial: "fake:1".into(),
        out: folder.0.clone(),
    };
    let mut fake = Fake::new(APPS);
    fake.windows = vec!["com.works", "com.arm", "com.arm32", "com.crash.dies"];
    appcompat(&fake, &options).unwrap();
    assert_eq!(
        folder.read("20261215-112207/appcompat.md"),
        file_lines(include_str!("testdata/appcompat.md"))
    );
    assert_eq!(folder.files().len(), 7);
    assert!(
        folder
            .read("20261215-112207/com.java.log")
            .starts_with("12-15 10:00:00.000")
    );
    assert_eq!(fake.clock(), Duration::from_secs(2 + 6 * 15));
    let steps = [
        "-s fake:1 shell am force-stop com.java; logcat -c; logcat -b crash -c",
        "-s fake:1 shell monkey -p com.java -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1",
        "-s fake:1 shell pidof com.java",
    ];
    let calls = fake.calls.borrow();
    let first = calls.iter().position(|c| c == steps[0]).unwrap();
    assert_eq!(calls[first..first + 3], steps);
    assert_eq!(calls.last().unwrap(), "-s fake:1 shell am force-stop com.crash.dies");
    drop(calls);

    // Crashes; only the package asked for.
    let crashing = APPS.replacen("'FATAL EXCEPTION'\n0", "'FATAL EXCEPTION'\n2", 1);
    let one = Folder::new("appcompat-one");
    let options = appcompat::Options {
        packages: vec!["com.works".into()],
        out: one.0.clone(),
        ..options
    };
    appcompat(&Fake::new(&crashing), &options).unwrap();
    let report = one.read("20261215-112207/appcompat.md");
    assert!(
        report.contains("| com.works | 1.2.3 | x86_64 | native | crashes |"),
        "{report}"
    );
    assert_eq!(one.files().len(), 2);

    // Nobody answers.
    let options = appcompat::Options {
        packages: vec![],
        ..options
    };
    assert!(appcompat(&Fake::new(""), &options).is_err());
}

#[test]
fn says_what_runs_native_code() {
    let cases = [
        ("x86_64", "/system/lib64/arm64/", true, "native"),
        ("", "", true, "Java only"),
        (
            "arm64-v8a",
            "/system/lib64/arm64/libc.so /libhoudini.so",
            true,
            "ndk_translation",
        ),
        ("arm64-v8a", "/vendor/lib64/libhoudini.so", true, "Houdini"),
        ("arm64-v8a", "", false, "not running"),
        ("arm64-v8a", "/data/app/x.so", true, "?"),
    ];
    for (abi, maps, running, expected) in cases {
        assert_eq!(appcompat::runs(abi, maps, running), expected, "{abi} {maps}");
    }
}

#[test]
fn the_console_table_is_powershells() {
    let row = |package: &str, version: &str, runs, state, native_crashes: &str| Row {
        package: package.into(),
        version: version.into(),
        abi: "x86_64".into(),
        runs,
        state,
        java_crashes: "0".into(),
        native_crashes: native_crashes.into(),
    };
    let table = appcompat::table(&[
        row("com.a", "", "native", "works", "0"),
        row("com.abcdefghij.klm", "1.0", "ndk_translation", "runs, no window", "12"),
    ]);
    let expected = "
Package            Version ABI    Runs            State           JavaCrashes NativeCrashes
-------            ------- ---    ----            -----           ----------- -------------
com.a                      x86_64 native          works           0           0
com.abcdefghij.klm 1.0     x86_64 ndk_translation runs, no window 0           12
";
    assert_eq!(table, expected);
}

// --- deploy ----------------------------------------------------------------------------------

const BOOTED: &str = ">>> shell getprop sys.boot_completed
1
>>> shell getprop
[ro.build.type]: [userdebug]
>>> logcat -d -b all
I WSA     : WSA System Service started
E AndroidRuntime: FATAL EXCEPTION: main
>>> shell dmesg
[1.0] avc:  denied { read }
>>> shell getprop ro.build.fingerprint
WSA/x
>>> shell getenforce
Enforcing
";

/// An installation, new images and a folder for backups.
fn installation(name: &str) -> (Folder, deploy::Options) {
    let folder = Folder::new(name);
    for disk in ["system", "system_ext", "product", "vendor"] {
        folder.write(&format!("wsa/{disk}.vhdx"), &format!("old {disk}"));
        folder.write(&format!("new/{disk}.vhdx"), &format!("new {disk}"));
    }
    folder.write("wsa/Tools/kernel", "old kernel");
    folder.write("wsa/Tools/initrd.img", "old initrd");
    folder.write("new/bzImage", "new kernel");
    folder.write("data/LocalCache/userdata.2.vhdx", "user's data");
    folder.write("data/LocalState/diagnostics/a/log.txt", "why");
    let options = deploy::Options {
        images: folder.0.join("new"),
        wsa: folder.0.join("wsa"),
        backup: folder.0.join("backup"),
        vendor: None,
        kernel: None,
        initrd: None,
        fresh_data: false,
        boot_timeout: 180,
        data: folder.0.join("data"),
    };
    (folder, options)
}

#[test]
fn deploys_and_keeps_every_replaced_file() {
    let (folder, options) = installation("deploy");
    let options = deploy::Options {
        vendor: Some(folder.0.join("new/vendor.vhdx")),
        kernel: Some(folder.0.join("new/bzImage")),
        fresh_data: true,
        ..options
    };
    let fake = Fake::new(BOOTED);
    fake.booting.set(3);
    deploy(&fake, &options).unwrap();
    assert_eq!(fake.clock(), Duration::from_secs(9));
    for disk in ["system", "system_ext", "product", "vendor"] {
        assert_eq!(folder.read(&format!("wsa/{disk}.vhdx")), format!("new {disk}"));
        assert_eq!(
            folder.read(&format!("backup/20261215-112207/{disk}.vhdx")),
            format!("old {disk}")
        );
        assert_eq!(folder.read(&format!("new/{disk}.vhdx")), format!("new {disk}"));
    }
    assert_eq!(folder.read("wsa/Tools/kernel"), "new kernel");
    assert_eq!(folder.read("backup/20261215-112207/kernel"), "old kernel");
    assert_eq!(folder.read("wsa/Tools/initrd.img"), "old initrd");
    assert_eq!(
        folder.read("data/LocalCache/userdata.2.vhdx.before-20261215-112207"),
        "user's data"
    );
    assert!(!folder.0.join("data/LocalCache/userdata.2.vhdx").exists());
    let log = "I WSA     : WSA System Service started\nE AndroidRuntime: FATAL EXCEPTION: main\n";
    assert_eq!(folder.read("backup/20261215-112207/logs/logcat.txt"), file_lines(log));
    let calls = fake.calls.borrow();
    assert_eq!(
        calls[..3],
        ["stop", "open wsa://com.android.settings", "connect 127.0.0.1:58526"]
    );
}

#[test]
fn touches_nothing_without_every_input() {
    let (folder, options) = installation("refuse");
    let before = folder.files();
    let missing = folder.0.join("missing");
    let refused = [
        deploy::Options {
            images: missing.clone(),
            ..options.clone()
        },
        deploy::Options {
            vendor: Some(missing.clone()),
            ..options.clone()
        },
        deploy::Options {
            initrd: Some(missing.clone()),
            ..options.clone()
        },
        deploy::Options {
            wsa: missing,
            ..options.clone()
        },
        // The disk in use as the new one.
        deploy::Options {
            vendor: Some(folder.0.join("wsa/../wsa/vendor.vhdx")),
            ..options.clone()
        },
    ];
    for options in refused {
        let fake = Fake::new(BOOTED);
        assert!(deploy(&fake, &options).is_err());
        assert!(fake.calls.borrow().is_empty());
        assert_eq!(folder.files(), before);
        assert!(!folder.0.join("backup").exists());
    }
    // WSA goes on running.
    let fake = Fake {
        cannot_stop: true,
        ..Fake::new(BOOTED)
    };
    assert!(deploy(&fake, &options).is_err());
    assert_eq!(folder.files(), before);
    assert!(!fake.called("open"));
}

#[test]
fn a_second_deploy_never_overwrites_a_backup() {
    let (folder, options) = installation("twice");
    deploy(&Fake::new(BOOTED), &options).unwrap();
    // The same second: the same folder.
    assert!(deploy(&Fake::new(BOOTED), &options).is_err());
    assert_eq!(folder.read("backup/20261215-112207/system.vhdx"), "old system");
    assert_eq!(folder.read("wsa/system.vhdx"), "new system");
}

#[test]
fn a_failed_boot_keeps_the_diagnostics() {
    let (folder, options) = installation("no-boot");
    let fake = Fake::new("");
    assert!(deploy(&fake, &options).is_err());
    assert_eq!(fake.clock(), Duration::from_secs(180));
    assert_eq!(folder.read("backup/20261215-112207/logs/diagnostics/a/log.txt"), "why");
    assert_eq!(folder.read("data/LocalCache/userdata.2.vhdx"), "user's data");
}

#[test]
fn health_as_the_script() {
    let lines = health(
        include_str!("testdata/health.txt"),
        "[1.0] avc:  denied { read }\n[2.0] init: Resolved SCSI address 0\n",
        "Enforcing",
    );
    assert_eq!(lines.join("\n") + "\n", include_str!("testdata/health-summary.txt"));
}
