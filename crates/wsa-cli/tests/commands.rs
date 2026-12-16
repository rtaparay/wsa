// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The dispatch of `WN::Cli::Run` (`legacy/src/app/Cli.cpp`): parse errors, unknown commands,
//! the argument checks made before any system call (usage lines, `--yes`), exit codes, the
//! typed requests handed to the [`Backend`], and the commands without a backend (`version`,
//! `lng-check`, `lng-export`, `apk-info`, `share`). Nothing here touches the installation.

use std::cell::RefCell;
use std::path::PathBuf;
use wsa_cli::backend::{DeveloperMode, Elevation, HELLO_UNTIL_LOCKED, Hello, LaunchApp, Nfc, Usb, WindowsFolders};
use wsa_cli::exit::{CANCELED, FAILED, NOT_IN_PREVIEW, OK, USAGE};
use wsa_cli::{APP_VERSION, Args, Backend, Capture, Context, Output, PreviewBackend, run_with};

/// Records every call as text and answers 0.
#[derive(Default)]
struct Recorder {
    calls: RefCell<Vec<String>>,
}

impl Recorder {
    fn note(&self, call: String) -> i32 {
        self.calls.borrow_mut().push(call);
        OK
    }
}

impl Backend for Recorder {
    fn status(&self, _: &mut dyn Output, a: &Args) -> i32 {
        self.note(format!("status dir={} source={}", a.dir, a.source))
    }
    fn install(&self, _: &mut dyn Output, a: &Args) -> i32 {
        self.note(format!("install yes={} older={}", a.yes, a.older))
    }
    fn uninstall(&self, _: &mut dyn Output, a: &Args) -> i32 {
        self.note(format!(
            "uninstall all={} yes={} from_setup={}",
            a.all, a.yes, a.from_setup
        ))
    }
    fn nfc(&self, _: &mut dyn Output, r: &Nfc) -> i32 {
        self.note(format!("nfc {r:?}"))
    }
    fn usb(&self, _: &mut dyn Output, r: &Usb) -> i32 {
        self.note(format!("usb {r:?}"))
    }
    fn hello(&self, _: &mut dyn Output, r: Hello) -> i32 {
        self.note(format!("hello {r:?}"))
    }
    fn hello_remember_show(&self, _: &mut dyn Output) -> i32 {
        self.note("remember show".into())
    }
    fn hello_remember_set(&self, _: &mut dyn Output, minutes: u32) -> i32 {
        self.note(format!("remember {minutes}"))
    }
    fn elevation(&self, _: &mut dyn Output, r: Elevation, _: &Args) -> i32 {
        self.note(format!("elevation {r:?}"))
    }
    fn keep_running(&self, _: &mut dyn Output, v: Option<bool>) -> i32 {
        self.note(format!("keep-running {v:?}"))
    }
    fn gles31(&self, _: &mut dyn Output, v: Option<bool>) -> i32 {
        self.note(format!("gles31 {v:?}"))
    }
    fn windows_folders(&self, _: &mut dyn Output, r: &WindowsFolders) -> i32 {
        self.note(format!("windows-folders {r:?}"))
    }
    fn apps_folder(&self, _: &mut dyn Output, name: Option<&str>) -> i32 {
        self.note(format!("apps-folder {name:?}"))
    }
    fn backup(&self, _: &mut dyn Output, folder: &str, _: &Args) -> i32 {
        self.note(format!("backup {folder}"))
    }
    fn restore(&self, _: &mut dyn Output, folder: &str, a: &Args) -> i32 {
        self.note(format!("restore {folder} yes={}", a.yes))
    }
    fn developer_mode(&self, _: &mut dyn Output, r: DeveloperMode) -> i32 {
        self.note(format!("developer-mode {r:?}"))
    }
    fn memory(&self, _: &mut dyn Output, bytes: Option<u64>) -> i32 {
        self.note(format!("memory {bytes:?}"))
    }
    fn uninstall_apk(&self, _: &mut dyn Output, p: &str) -> i32 {
        self.note(format!("uninstall-apk {p}"))
    }
    fn clear_data(&self, _: &mut dyn Output, p: &str) -> i32 {
        self.note(format!("clear-data {p}"))
    }
    fn install_apk(&self, _: &mut dyn Output, f: &str, a: &Args) -> i32 {
        self.note(format!("install-apk {f} no_progress={}", a.no_progress))
    }
    fn verify(&self, _: &mut dyn Output, folder: Option<&str>) -> i32 {
        self.note(format!("verify {folder:?}"))
    }
    fn launch_app(&self, _: &mut dyn Output, r: &LaunchApp) -> i32 {
        self.note(format!("launch-app {r:?}"))
    }
    fn refresh_google_play(&self, _: &mut dyn Output) -> i32 {
        self.note("refresh-google-play".into())
    }
}

fn ctx_with(language_folder: PathBuf) -> Context {
    Context {
        default_folder: r"C:\Program Files\WSA".to_owned(),
        language_folder,
        physical_memory: || Some(16 << 30),
        com: false,
    }
}

fn ctx() -> Context {
    ctx_with(PathBuf::from("does-not-exist"))
}

fn run_on(backend: &dyn Backend, words: &[&str]) -> (i32, Capture) {
    let mut c = Capture::new();
    let argv: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    let code = run_with(&mut c, backend, &argv, &ctx());
    (code, c)
}

/// Runs on a [`Recorder`]: exit code, output, the backend calls.
fn rec(words: &[&str]) -> (i32, Capture, Vec<String>) {
    let r = Recorder::default();
    let (code, c) = run_on(&r, words);
    (code, c, r.calls.into_inner())
}

fn help() -> String {
    wsa_cli::help::help_text(100, false, r"C:\Program Files\WSA")
}

#[test]
fn version() {
    for words in [&["version"][..], &["--version"], &["VERSION"]] {
        let (code, c, calls) = rec(words);
        assert_eq!(code, OK);
        assert_eq!(c.out, format!("WSA-Rust {APP_VERSION}\n"));
        assert!(calls.is_empty() && c.err.is_empty());
    }
}

#[test]
fn parse_errors_print_the_error_then_the_help() {
    for (words, error) in [
        (&["status", "--bogus"][..], "unknown option --bogus"),
        (&["install", "--dir"], "--dir needs a value"),
        (&["usb", "--list", "--detach"], "USB takes one operation"),
    ] {
        let (code, c, calls) = rec(words);
        assert_eq!(code, USAGE);
        assert_eq!(c.err, format!("{error}\n\n"));
        assert_eq!(c.out, help());
        assert!(calls.is_empty());
    }
}

#[test]
fn unknown_and_missing_commands() {
    let (code, c, _) = rec(&["frobnicate"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "unknown command frobnicate\n\n"));
    assert_eq!(c.out, help());
    // Help is recognised beyond the first argument (L7; the C++ answered "unknown command help").
    let (code, c, calls) = rec(&["--yes", "help"]);
    assert_eq!((code, c.err.as_str()), (OK, ""));
    assert_eq!(c.out, help());
    assert!(calls.is_empty());
    let (code, c, _) = rec(&["install", "--help"]);
    assert_eq!((code, c.out == help()), (OK, true));
    let (code, c, _) = rec(&["--yes"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "unknown command \n\n"));
    // `touch` exists in debug builds only, as in the C++.
    let (code, _) = run_on(&PreviewBackend, &["touch"]);
    assert_eq!(code, if cfg!(debug_assertions) { NOT_IN_PREVIEW } else { USAGE });
}

#[test]
fn global_options_reach_the_backend() {
    let (code, _, calls) = rec(&["Status", "--dir", r"D:\W", "--source", "mirror"]);
    assert_eq!(code, OK);
    assert_eq!(calls, [r"status dir=D:\W source=mirror"]);
    let (_, _, calls) = rec(&["install", "-y", "--older"]);
    assert_eq!(calls, ["install yes=true older=true"]);
    // uninstall's --yes check comes after its elevation check: the backend's.
    let (_, _, calls) = rec(&["uninstall", "--all"]);
    assert_eq!(calls, ["uninstall all=true yes=false from_setup=false"]);
}

#[test]
fn on_off_settings() {
    assert_eq!(rec(&["keep-running"]).2, ["keep-running None"]);
    assert_eq!(rec(&["keep-running", "ON"]).2, ["keep-running Some(true)"]);
    assert_eq!(rec(&["keep-running", "off", "extra"]).2, ["keep-running Some(false)"]);
    let (code, c, calls) = rec(&["keep-running", "maybe"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "keep-running: on or off\n"));
    assert!(calls.is_empty() && c.out.is_empty());
    for command in [
        "auto-stop",
        "keymapper",
        "proxy",
        "android-drive",
        "apps-in-windows",
        "share-folders",
        "gles31",
        "vulkan-apps",
    ] {
        let (code, c, _) = rec(&[command, "1"]);
        assert_eq!((code, c.err), (USAGE, format!("{command}: on or off\n")), "{command}");
    }
    assert_eq!(rec(&["gles31", "On"]).2, ["gles31 Some(true)"]);
}

#[test]
fn placeholders_name_the_command() {
    for (words, name) in [
        (&["status"][..], "status"),
        (&["check"], "check"),
        (&["keymapper", "on"], "keymapper"),
        (&["settings"], "settings"),
        (&["hello", "--check"], "hello"),
        (&["modem"], "modem"),
    ] {
        let (code, c) = run_on(&PreviewBackend, words);
        assert_eq!(code, NOT_IN_PREVIEW);
        assert_eq!(
            c.err,
            format!("[FAIL] {name}: not available in the Rust preview yet (the C++ WSA-Next.exe still does it)\n")
        );
    }
}

#[test]
fn yes_is_required_before_any_system_call() {
    let (code, c, calls) = rec(&["uninstall-apk", "com.example"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "[FAIL] removing com.example: add --yes to confirm\n")
    );
    assert!(calls.is_empty());
    let (code, c, _) = rec(&["clear-data", "com.example"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "[FAIL] clearing the data of com.example: add --yes to confirm\n")
    );
    assert_eq!(
        rec(&["uninstall-apk", "com.example", "--yes"]).2,
        ["uninstall-apk com.example"]
    );
    assert_eq!(rec(&["clear-data", "-y", "com.example"]).2, ["clear-data com.example"]);
    let (code, c, _) = rec(&["uninstall-apk"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "uninstall-apk needs a package name (see: apps)\n")
    );
    let (code, c, _) = rec(&["clear-data", "a", "b", "--yes"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "clear-data needs a package name (see: apps)\n")
    );
}

#[test]
fn hello_remember() {
    assert_eq!(rec(&["hello", "remember"]).2, ["remember show"]);
    assert_eq!(rec(&["hello", "Remember", "off"]).2, ["remember 0"]);
    assert_eq!(rec(&["hello", "remember", "5", "--yes"]).2, ["remember 5"]);
    assert_eq!(
        rec(&["hello", "remember", "LOCK", "-y"]).2,
        [format!("remember {HELLO_UNTIL_LOCKED}")]
    );
    let (code, c, calls) = rec(&["hello", "remember", "30"]);
    assert_eq!(code, CANCELED);
    assert_eq!(
        c.out,
        concat!(
            "After one Windows Hello confirmation, Android apps that ask for a fingerprint (a bank or a broker,\n",
            "for example) get in without asking again; so does anyone using this PC meanwhile. Locking Windows,\n",
            "sleep with a sign-in and signing out end it; root for Android apps still asks every time.\n",
            "[WARN] add --yes to accept this at your own responsibility\n",
        )
    );
    assert!(calls.is_empty());
    let (code, c, _) = rec(&["hello", "remember", "10"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "hello remember: off, 5, 30 or lock\n"));
    assert_eq!(rec(&["hello"]).2, ["hello Bridge"]);
    assert_eq!(rec(&["hello", "--check"]).2, ["hello Check"]);
    assert_eq!(rec(&["hello", "--test", "--check"]).2, ["hello Check"]);
    assert_eq!(rec(&["hello", "--test"]).2, ["hello Test"]);
}

#[test]
fn elevation() {
    assert_eq!(rec(&["elevation"]).2, ["elevation Show"]);
    assert_eq!(rec(&["elevation", "on"]).2, ["elevation Root(true)"]);
    assert_eq!(rec(&["elevation", "SU", "off"]).2, ["elevation Su(false)"]);
    assert_eq!(rec(&["elevation", "magisk", "on"]).2, ["elevation Magisk(true)"]);
    assert_eq!(rec(&["elevation", "kernelsu", "Off"]).2, ["elevation KernelSu(false)"]);
    for (words, usage) in [
        (&["elevation", "maybe"][..], "elevation: on or off\n"),
        (&["elevation", "magisk"], "elevation magisk: on or off\n"),
        (&["elevation", "KernelSU", "x"], "elevation kernelsu: on or off\n"),
        (&["elevation", "su"], "elevation su: on or off\n"),
    ] {
        let (code, c, calls) = rec(words);
        assert_eq!((code, c.err.as_str()), (USAGE, usage));
        assert!(calls.is_empty());
    }
}

#[test]
fn nfc() {
    assert_eq!(rec(&["nfc"]).2, ["nfc Show"]);
    assert_eq!(rec(&["nfc", "--list-readers"]).2, ["nfc ListReaders"]);
    assert_eq!(rec(&["nfc", "ON"]).2, ["nfc Enable(true)"]);
    assert_eq!(rec(&["nfc", "reader", "AUTO"]).2, ["nfc Reader(None)"]);
    assert_eq!(
        rec(&["nfc", "reader", "ACS ACR122 0"]).2,
        [r#"nfc Reader(Some("ACS ACR122 0"))"#]
    );
    let (code, c, _) = rec(&["nfc", "--list-readers", "x"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "Usage: nfc --list-readers\n"));
    for words in [&["nfc", "maybe"][..], &["nfc", "reader"], &["nfc", "on", "off"]] {
        let (code, c, _) = rec(words);
        assert_eq!(
            (code, c.err.as_str()),
            (
                USAGE,
                "Usage: nfc [on|off|--list-readers|reader auto|\"reader name\"]\n"
            )
        );
    }
}

#[test]
fn usb() {
    assert_eq!(rec(&["usb", "--list"]).2, ["usb List { all: false }"]);
    assert_eq!(rec(&["usb", "--list", "--all"]).2, ["usb List { all: true }"]);
    assert_eq!(rec(&["usb", "--status"]).2, ["usb Status"]);
    assert_eq!(rec(&["usb", "--detach"]).2, ["usb Detach"]);
    assert_eq!(rec(&["usb", "--attach", "1-2"]).2, [r#"usb Attach("1-2")"#]);
    assert_eq!(rec(&["usb", "--switch-driver", "a"]).2, [r#"usb SwitchDriver("a")"#]);
    assert_eq!(rec(&["usb", "--restore-driver", "a"]).2, [r#"usb RestoreDriver("a")"#]);
    let usage = "Usage: usb --list [--all] | --status | --attach <id> | --detach | --switch-driver <id> | --restore-driver <id>\n";
    for words in [&["usb"][..], &["usb", "--status", "--all"], &["usb", "--list", "extra"]] {
        let (code, c, calls) = rec(words);
        assert_eq!((code, c.err.as_str()), (USAGE, usage));
        assert!(calls.is_empty());
    }
}

#[test]
fn folders_backup_and_apps() {
    assert_eq!(rec(&["windows-folders"]).2, ["windows-folders Show"]);
    assert_eq!(
        rec(&["windows-folders", "DRIVES", "On"]).2,
        ["windows-folders Drives(true)"]
    );
    assert_eq!(
        rec(&["windows-folders", "add", r"C:\Data"]).2,
        [r#"windows-folders Add("C:\\Data")"#]
    );
    assert_eq!(
        rec(&["windows-folders", "remove", "X"]).2,
        [r#"windows-folders Remove("X")"#]
    );
    for words in [
        &["windows-folders", "drives"][..],
        &["windows-folders", "add"],
        &["windows-folders", "x", "y"],
    ] {
        let (code, c, _) = rec(words);
        assert_eq!(
            (code, c.err.as_str()),
            (
                USAGE,
                "windows-folders: drives on|off, add <folder> or remove <folder>\n"
            )
        );
    }
    assert_eq!(rec(&["apps-folder"]).2, ["apps-folder None"]);
    assert_eq!(rec(&["apps-folder", "OFF"]).2, [r#"apps-folder Some("")"#]);
    assert_eq!(
        rec(&["apps-folder", "My", "Games"]).2,
        [r#"apps-folder Some("My Games")"#]
    );
    assert_eq!(rec(&["backup", r"D:\B"]).2, [r"backup D:\B"]);
    assert_eq!(rec(&["restore", r"D:\B"]).2, [r"restore D:\B yes=false"]);
    for command in ["backup", "restore"] {
        let (code, c, _) = rec(&[command]);
        assert_eq!((code, c.err), (USAGE, format!("{command} needs a folder\n")));
        let (code, _, _) = rec(&[command, "a", "b"]);
        assert_eq!(code, USAGE);
    }
    assert_eq!(
        rec(&["install-apk", "a.apk", "--no-progress"]).2,
        ["install-apk a.apk no_progress=true"]
    );
    let (code, c, _) = rec(&["install-apk"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "install-apk needs an .apk, .apks, .apkm or .xapk file\n")
    );
    let (code, c, _) = rec(&["apk-info", "a", "b"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "apk-info needs an .apk, .apks, .apkm or .xapk file\n")
    );
    assert_eq!(rec(&["verify"]).2, ["verify None"]);
    assert_eq!(rec(&["verify", r"E:\WSA"]).2, [r#"verify Some("E:\\WSA")"#]);
}

#[test]
fn developer_mode_memory_launch_app() {
    assert_eq!(rec(&["developer-mode"]).2, ["developer-mode Show"]);
    assert_eq!(rec(&["developer-mode", "Settings"]).2, ["developer-mode Settings"]);
    assert_eq!(rec(&["developer-mode", "on"]).2, ["developer-mode Set(true)"]);
    let (code, c, _) = rec(&["developer-mode", "x"]);
    assert_eq!(
        (code, c.err.as_str()),
        (USAGE, "developer-mode takes on, off or settings\n")
    );

    assert_eq!(rec(&["memory"]).2, ["memory None"]);
    assert_eq!(rec(&["memory", "default"]).2, ["memory Some(0)"]);
    assert_eq!(rec(&["memory", "Default"]).2, ["memory Some(0)"]); // any case since the L6 fix
    assert_eq!(rec(&["memory", "8"]).2, [format!("memory Some({})", 8u64 << 30)]);
    for value in ["1", "13", "8GB", "x", "", "+8", " 8", "17179869184"] {
        let (code, c, calls) = rec(&["memory", value]);
        assert_eq!(
            (code, c.err.as_str()),
            (
                USAGE,
                "memory takes \"default\" or a size in GB that leaves Windows 4 GB\n"
            ),
            "{value}"
        );
        assert!(calls.is_empty());
    }

    assert_eq!(rec(&["launch-app"]).2, ["launch-app Show"]);
    assert_eq!(rec(&["launch-app", "DEFAULT"]).2, ["launch-app Default"]);
    assert_eq!(
        rec(&["launch-app", "app.lawnchair"]).2,
        [r#"launch-app Set("app.lawnchair")"#]
    );
    let (code, c, _) = rec(&["launch-app", "not a package"]);
    assert_eq!(
        (code, c.err.as_str()),
        (
            USAGE,
            "launch-app: a package name (see apps, or the apps panel) or default\n"
        )
    );
}

#[test]
fn small_usage_cases() {
    // refresh-google-play with an argument: exit 2 with a message (L7; the C++ said nothing).
    let (code, c, calls) = rec(&["refresh-google-play", "x"]);
    assert_eq!(code, USAGE);
    assert_eq!(c.err, "refresh-google-play takes no arguments\n");
    assert!(c.out.is_empty() && calls.is_empty());
    assert_eq!(rec(&["refresh-google-play"]).2, ["refresh-google-play"]);
    let (code, c, _) = rec(&["share"]);
    assert_eq!(
        (code, c.err.as_str()),
        (
            USAGE,
            "share needs one or more files: share [--package <package>] <file>...\n"
        )
    );
    let (code, c, _) = rec(&["lng-export"]);
    assert_eq!((code, c.err.as_str()), (USAGE, "lng-export needs a file name\n"));
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wsa-cli-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn lng_export_and_check() {
    let dir = temp_dir("lng");
    let file = dir.join("template.lng");
    let (code, c, _) = rec(&["lng-export", &file.to_string_lossy()]);
    assert_eq!((code, c.out.as_str(), c.err.as_str()), (OK, "", ""));
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, wsa_lang::export(wsa_lang::English::builtin()));
    // A folder that cannot be written: exit 1, no message.
    let (code, c, _) = rec(&[
        "lng-export",
        &dir.join("no").join("such").join("x.lng").to_string_lossy(),
    ]);
    assert_eq!((code, c.err.as_str()), (FAILED, ""));

    // The exported English checks clean.
    let path = file.to_string_lossy().into_owned();
    let (code, c, _) = rec(&["lng-check", &path]);
    assert_eq!(code, OK);
    assert_eq!(
        c.out,
        format!("{path} (English): 100% translated, 0 missing, 0 unknown, 0 broken placeholders\n")
    );

    // A file with an unknown id fails; an unreadable one gives nothing (legacy L3).
    let languages = dir.join("language");
    std::fs::create_dir_all(&languages).unwrap();
    std::fs::write(languages.join("zz.lng"), "#name=Zed\n999999=x\n").unwrap();
    std::fs::write(languages.join("Aa.LNG"), text.replace("#name=English", "#name=Aa")).unwrap();
    std::fs::write(languages.join("en.lng"), "#name=Skipped\n").unwrap();
    std::fs::write(languages.join("notes.txt"), "x").unwrap();
    let mut c = Capture::new();
    let code = run_with(
        &mut c,
        &PreviewBackend,
        &["lng-check".to_owned()],
        &ctx_with(languages.clone()),
    );
    assert_eq!(code, FAILED);
    let lines: Vec<&str> = c.out.lines().collect();
    assert_eq!(lines.len(), 2, "{}", c.out);
    assert_eq!(
        lines[0],
        format!(
            "{} (Aa): 100% translated, 0 missing, 0 unknown, 0 broken placeholders",
            languages.join("Aa.LNG").display()
        )
    );
    assert!(lines[1].starts_with(&format!(
        "{} (Zed): 0% translated, ",
        languages.join("zz.lng").display()
    )));
    assert!(lines[1].ends_with(" missing, 1 unknown, 0 broken placeholders"));
    let (code, c, _) = rec(&["lng-check", &dir.join("missing.lng").to_string_lossy()]);
    assert_eq!((code, c.out.as_str(), c.err.as_str()), (OK, "", ""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apk_info() {
    let dir = temp_dir("apk");
    let missing = dir.join("missing.apk");
    let (code, c, _) = rec(&["apk-info", &missing.to_string_lossy()]);
    assert_eq!(code, FAILED);
    assert!(c.err.starts_with("[FAIL] Reading missing.apk: "), "{}", c.err);
    assert!(c.err.ends_with(" (code 2)\n"), "{}", c.err);
    let junk = dir.join("junk.apk");
    std::fs::write(&junk, b"not a zip at all").unwrap();
    let (code, c, _) = rec(&["apk-info", &junk.to_string_lossy()]);
    assert_eq!(code, FAILED);
    assert_eq!(
        c.err,
        "[FAIL] The file is not an Android app or it is damaged (not a readable ZIP archive).\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
