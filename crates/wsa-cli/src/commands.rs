// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WN::Cli::Run` (`legacy/src/app/Cli.cpp`): the help, the parse errors, the dispatch of every
//! command, the argument checks the C++ makes before it asks the system anything, and the
//! commands that need no backend: `version`, `lng-export`, `lng-check`, `apk-info` and the usage
//! line of `share` (with files, `share` never reaches the command line: the entry point runs it).

use crate::args::{Args, is_help, lower, parse};
use crate::backend::{self, Backend, DeveloperMode, Elevation, Hello, LaunchApp, Nfc, Usb, WindowsFolders};
use crate::exit::{CANCELED, FAILED, OK, USAGE};
use crate::help::help_text;
use crate::output::{Level, Output};
use crate::{APP_TITLE, APP_VERSION};
use std::path::{Path, PathBuf};
use wsa_lang::{Catalog, English, LangFile, Report, check, check_exit_code, code_from_path, language_file_code};

/// What the command line takes from the system before any backend: the default install folder
/// for the help, the language folder for `lng-check`, the PC's memory for `memory <GB>`.
#[derive(Debug, Clone)]
pub struct Context {
    /// `Core::DefaultFolder()`, shown by the help's `--dir` row.
    pub default_folder: String,
    /// `language\` next to the executable (`lng-check` without a file).
    pub language_folder: PathBuf,
    /// The physical memory Windows can use (`GlobalMemoryStatusEx`); `None` when unknown.
    pub physical_memory: fn() -> Option<u64>,
    /// Initialize COM (multithreaded) for the commands, as the C++ does after parsing.
    pub com: bool,
}

impl Context {
    /// The values of this PC and this executable.
    #[must_use]
    pub fn system() -> Self {
        let exe = wsa_win::system::module_path();
        Self {
            default_folder: crate::sys::default_folder().to_string_lossy().into_owned(),
            language_folder: exe.parent().map(|p| p.join("language")).unwrap_or_default(),
            physical_memory: crate::sys::total_physical_memory,
            com: true,
        }
    }
}

/// `PrintHelp`: on a console laid out for its width, in colour; a file or a pipe gets 100
/// columns, plain.
fn print_help(con: &mut dyn Output, ctx: &Context) {
    let columns = con.columns();
    let text = help_text(
        if columns > 0 { columns } else { 100 },
        con.color(),
        &ctx.default_folder,
    );
    con.out(&text);
}

/// `WN::Cli::Run` on `con`: `argv` without the program name. Returns the exit code.
pub fn run_with(con: &mut dyn Output, backend: &dyn Backend, argv: &[String], ctx: &Context) -> i32 {
    if argv.first().is_some_and(|first| is_help(first)) {
        print_help(con, ctx);
        return OK;
    }
    let args = match parse(argv) {
        Ok(args) => args,
        Err(error) => {
            con.err(&format!("{error}\n\n"));
            print_help(con, ctx);
            return USAGE;
        }
    };
    if args.help {
        print_help(con, ctx);
        return OK;
    }
    // Package manager and WMI calls need COM (multithreaded: their async operations block).
    let _com = ctx.com.then(wsa_win::com::ComApartment::mta);
    dispatch(con, backend, &args, ctx)
}

/// `on|off` as the first argument: `Ok(None)` without one; the usage line `"<name>: on or off"`
/// for anything else.
fn on_off(con: &mut dyn Output, args: &Args, name: &str) -> Result<Option<bool>, i32> {
    let Some(first) = args.positional.first() else {
        return Ok(None);
    };
    match lower(first).as_str() {
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        _ => {
            con.err(&format!("{name}: on or off\n"));
            Err(USAGE)
        }
    }
}

fn toggle(
    con: &mut dyn Output,
    args: &Args,
    name: &str,
    call: impl FnOnce(&mut dyn Output, Option<bool>) -> i32,
) -> i32 {
    match on_off(con, args, name) {
        Ok(value) => call(con, value),
        Err(code) => code,
    }
}

fn on_off_value(value: &str) -> Option<bool> {
    match value {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

fn dispatch(con: &mut dyn Output, backend: &dyn Backend, args: &Args, ctx: &Context) -> i32 {
    let pos = &args.positional;
    match args.command.as_str() {
        "version" => {
            con.line(&format!("{APP_TITLE} {APP_VERSION}"));
            OK
        }
        "status" => backend.status(con, args),
        "check" => backend.check(con, args),
        "install" => backend.install(con, args),
        "uninstall" => backend.uninstall(con, args),
        "bluetooth" => backend.bluetooth(con, args),
        "nfc" => match nfc_request(args) {
            Ok(request) => backend.nfc(con, &request),
            Err(usage) => {
                con.err(usage);
                USAGE
            }
        },
        "usb" => match usb_request(args) {
            Some(request) => backend.usb(con, &request),
            None => {
                con.err(
                    "Usage: usb --list [--all] | --status | --attach <id> | --detach | --switch-driver <id> | --restore-driver <id>\n",
                );
                USAGE
            }
        },
        #[cfg(debug_assertions)]
        "touch" => backend.touch(con, args),
        "hello" => hello(con, backend, args),
        "elevation" => elevation(con, backend, args),
        "keep-running" => toggle(con, args, "keep-running", |c, v| backend.keep_running(c, v)),
        "auto-stop" => toggle(con, args, "auto-stop", |c, v| backend.auto_stop(c, v)),
        "keymapper" => toggle(con, args, "keymapper", |c, v| backend.keymapper(c, v)),
        "proxy" => toggle(con, args, "proxy", |c, v| backend.proxy(c, v)),
        "android-drive" => toggle(con, args, "android-drive", |c, v| backend.android_drive(c, v)),
        "windows-folders" => {
            let action = pos.first().map(|a| lower(a)).unwrap_or_default();
            let request = if action.is_empty() {
                WindowsFolders::Show
            } else {
                let value = if pos.len() == 2 { lower(&pos[1]) } else { String::new() };
                match (action.as_str(), on_off_value(&value)) {
                    ("drives", Some(on)) => WindowsFolders::Drives(on),
                    ("add", _) if pos.len() == 2 => WindowsFolders::Add(pos[1].clone()),
                    ("remove", _) if pos.len() == 2 => WindowsFolders::Remove(pos[1].clone()),
                    _ => {
                        con.err("windows-folders: drives on|off, add <folder> or remove <folder>\n");
                        return USAGE;
                    }
                }
            };
            backend.windows_folders(con, &request)
        }
        "apps-in-windows" => toggle(con, args, "apps-in-windows", |c, v| backend.apps_in_windows(c, v)),
        "apps-folder" => {
            if pos.is_empty() {
                return backend.apps_folder(con, None);
            }
            // A name with spaces may come quoted or as several words.
            let mut name = pos.join(" ");
            if lower(&name) == "off" {
                name.clear();
            }
            backend.apps_folder(con, Some(&name))
        }
        "share-folders" => toggle(con, args, "share-folders", |c, v| backend.share_folders(c, v)),
        "discard-previous" => backend.discard_previous(con, args),
        "backup" | "restore" => {
            if pos.len() != 1 {
                con.err(&format!("{} needs a folder\n", args.command));
                return USAGE;
            }
            if args.command == "restore" {
                backend.restore(con, &pos[0], args)
            } else {
                backend.backup(con, &pos[0], args)
            }
        }
        "developer-mode" => {
            let request = match pos.first().map(|v| lower(v)) {
                None => DeveloperMode::Show,
                Some(v) if v == "settings" => DeveloperMode::Settings,
                Some(v) => match on_off_value(&v) {
                    Some(on) => DeveloperMode::Set(on),
                    None => {
                        con.err("developer-mode takes on, off or settings\n");
                        return USAGE;
                    }
                },
            };
            backend.developer_mode(con, request)
        }
        "memory" => {
            let Some(value) = pos.first() else {
                return backend.memory(con, None);
            };
            match memory_bytes(value, ctx.physical_memory) {
                Some(bytes) => backend.memory(con, Some(bytes)),
                None => {
                    con.err("memory takes \"default\" or a size in GB that leaves Windows 4 GB\n");
                    USAGE
                }
            }
        }
        "gles31" => toggle(con, args, "gles31", |c, v| backend.gles31(c, v)),
        "vulkan-apps" => toggle(con, args, "vulkan-apps", |c, v| backend.vulkan_apps(c, v)),
        "apps" => backend.apps(con),
        "uninstall-apk" | "clear-data" => {
            let clear = args.command == "clear-data";
            if pos.len() != 1 {
                con.err(&format!("{} needs a package name (see: apps)\n", args.command));
                return USAGE;
            }
            if !args.yes {
                let what = if clear { "clearing the data of" } else { "removing" };
                con.status(Level::Error, &format!("{what} {}: add --yes to confirm", pos[0]));
                return USAGE;
            }
            if clear {
                backend.clear_data(con, &pos[0])
            } else {
                backend.uninstall_apk(con, &pos[0])
            }
        }
        "apk-info" => {
            if pos.len() != 1 {
                con.err("apk-info needs an .apk, .apks, .apkm or .xapk file\n");
                return USAGE;
            }
            apk_info(con, &pos[0])
        }
        "install-apk" => {
            if pos.len() != 1 {
                con.err("install-apk needs an .apk, .apks, .apkm or .xapk file\n");
                return USAGE;
            }
            backend.install_apk(con, &pos[0], args)
        }
        "modem" => backend.modem(con),
        "verify" => backend.verify(con, pos.first().map(String::as_str)),
        "stop" => backend.stop(con),
        "share" => {
            con.err("share needs one or more files: share [--package <package>] <file>...\n");
            USAGE
        }
        "launch-app" => {
            let request = match pos.first() {
                None => LaunchApp::Show,
                Some(value) if lower(value) == "default" => LaunchApp::Default,
                Some(value) if is_package_name(value) => LaunchApp::Set(value.clone()),
                Some(_) => {
                    con.err("launch-app: a package name (see apps, or the apps panel) or default\n");
                    return USAGE;
                }
            };
            backend.launch_app(con, &request)
        }
        "launch" => backend.launch(con),
        "settings" => backend.android_settings(con),
        "files" => backend.files(con),
        "refresh-google-play" => {
            if !pos.is_empty() {
                // The C++ exited without a message (legacy bug L7, fixed in both).
                con.err("refresh-google-play takes no arguments\n");
                return USAGE;
            }
            backend.refresh_google_play(con)
        }
        "register" => backend.register(con),
        "lng-export" => {
            if pos.len() != 1 {
                con.err("lng-export needs a file name\n");
                return USAGE;
            }
            lng_export(Path::new(&pos[0]))
        }
        "lng-check" => lng_check(con, pos.first().map(String::as_str), &ctx.language_folder),
        command => {
            con.err(&format!("unknown command {command}\n\n"));
            print_help(con, ctx);
            USAGE
        }
    }
}

/// `nfc`'s arguments (`NfcCommand`), or its usage line.
fn nfc_request(args: &Args) -> Result<Nfc, &'static str> {
    let pos = &args.positional;
    if args.nfc_list {
        return if pos.is_empty() {
            Ok(Nfc::ListReaders)
        } else {
            Err("Usage: nfc --list-readers\n")
        };
    }
    let action = pos.first().map(|a| lower(a)).unwrap_or_default();
    if pos.len() == 2 && action == "reader" {
        let name = &pos[1];
        return Ok(Nfc::Reader((lower(name) != "auto").then(|| name.clone())));
    }
    if pos.len() == 1
        && let Some(on) = on_off_value(&action)
    {
        return Ok(Nfc::Enable(on));
    }
    if pos.is_empty() {
        Ok(Nfc::Show)
    } else {
        Err("Usage: nfc [on|off|--list-readers|reader auto|\"reader name\"]\n")
    }
}

/// `usb`'s operation (`UsbCommand`); `None`: the usage line.
fn usb_request(args: &Args) -> Option<Usb> {
    let op = args.usb_op.as_str();
    if !args.positional.is_empty() || (args.all && op != "--list") || op.is_empty() {
        return None;
    }
    let id = args.usb_id.clone();
    Some(match op {
        "--list" => Usb::List { all: args.all },
        "--status" => Usb::Status,
        "--detach" => Usb::Detach,
        "--attach" => Usb::Attach(id),
        "--switch-driver" => Usb::SwitchDriver(id),
        _ => Usb::RestoreDriver(id),
    })
}

/// `Hello` and `HelloRemember`: `hello remember` is checked here up to the `--yes` question.
fn hello(con: &mut dyn Output, backend: &dyn Backend, args: &Args) -> i32 {
    let pos = &args.positional;
    if pos.first().is_some_and(|p| lower(p) == "remember") {
        let Some(value) = pos.get(1) else {
            return backend.hello_remember_show(con);
        };
        let minutes = match lower(value).as_str() {
            "off" => 0,
            "5" => 5,
            "30" => 30,
            "lock" => backend::HELLO_UNTIL_LOCKED,
            _ => {
                con.err("hello remember: off, 5, 30 or lock\n");
                return USAGE;
            }
        };
        if minutes != 0 && !args.yes {
            con.line(concat!(
                "After one Windows Hello confirmation, Android apps that ask for a fingerprint (a bank or a broker,\n",
                "for example) get in without asking again; so does anyone using this PC meanwhile. Locking Windows,\n",
                "sleep with a sign-in and signing out end it; root for Android apps still asks every time.",
            ));
            con.status(Level::Warning, "add --yes to accept this at your own responsibility");
            return CANCELED;
        }
        return backend.hello_remember_set(con, minutes);
    }
    let request = if args.hello_check {
        Hello::Check
    } else if args.hello_test {
        Hello::Test
    } else {
        Hello::Bridge
    };
    backend.hello(con, request)
}

/// `Elevation`'s arguments.
fn elevation(con: &mut dyn Output, backend: &dyn Backend, args: &Args) -> i32 {
    let pos = &args.positional;
    let Some(first) = pos.first() else {
        return backend.elevation(con, Elevation::Show, args);
    };
    let sub = lower(first);
    let request = match sub.as_str() {
        "kernelsu" | "magisk" | "su" => {
            let value = pos.get(1).map(|v| lower(v)).unwrap_or_default();
            let Some(on) = on_off_value(&value) else {
                con.err(&format!("elevation {sub}: on or off\n"));
                return USAGE;
            };
            match sub.as_str() {
                "kernelsu" => Elevation::KernelSu(on),
                "magisk" => Elevation::Magisk(on),
                _ => Elevation::Su(on),
            }
        }
        _ => {
            let Some(on) = on_off_value(&sub) else {
                con.err("elevation: on or off\n");
                return USAGE;
            };
            Elevation::Root(on)
        }
    };
    backend.elevation(con, request, args)
}

/// `memory <value>`: `"default"` (case-sensitive, as in the C++) is 0; a number of GB from 2 up
/// that leaves Windows 4 GB is that many bytes. `None`: the usage line.
///
/// Legacy bug L6, fixed in both on 2026-12-13: `default` in any case; digits only, at most 6
/// (`wcstoull` also took a sign and leading spaces); the limit compared in GB, so nothing wraps
/// (`(gb << 30) + 4 GiB` overflowed and `memory 17179869184` was taken as 0 bytes).
fn memory_bytes(value: &str, physical: fn() -> Option<u64>) -> Option<u64> {
    if lower(value) == "default" {
        return Some(0);
    }
    if value.is_empty() || value.len() > 6 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let gb: u64 = value.parse().ok()?;
    if gb < 2 {
        return None;
    }
    let total = physical()?;
    (gb + 4 <= total >> 30).then_some(gb << 30)
}

/// `Install::AndroidPackageName` (`IsPackageName`, `legacy/src/install/Traces.cpp`): 1-255
/// letters, digits, `_` and dots, with a dot, not at either end, never two together.
#[must_use]
pub fn is_package_name(name: &str) -> bool {
    if name.is_empty()
        || name.encode_utf16().count() > 255
        || name.starts_with('.')
        || name.ends_with('.')
        || !name.contains('.')
    {
        return false;
    }
    let mut previous = '\0';
    for c in name.chars() {
        let allowed = c.is_ascii_alphanumeric() || c == '_' || c == '.';
        if !allowed || (c == '.' && previous == '.') {
            return false;
        }
        previous = c;
    }
    true
}

/// `Apk::Bundle::Open` for the command line (`apk-info`, `install-apk`): the app file opened, or
/// the message the C++ shows.
pub fn open_app_file(file: &str) -> Result<wsa_apk::Bundle<std::fs::File>, String> {
    let path = Path::new(file);
    let opened = std::fs::File::open(path).map_err(|e| {
        // Zip::Open: ErrorText(Format(IDS_APK_CTX_READ, the file name), GetLastError()).
        let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let what = Catalog::english_only(English::builtin()).format(wsa_lang::ids::IDS_APK_CTX_READ, &[&name]);
        wsa_win::error_text(&what, e.raw_os_error().map_or(0, |c| c as u32))
    })?;
    wsa_apk::Bundle::open(opened, wsa_apk::HostArch::current()).map_err(|e| e.to_string())
}

/// `apk-info <file>`: the app, its APKs and OBBs (`wsa_apk::apk_info_text`).
fn apk_info(con: &mut dyn Output, file: &str) -> i32 {
    match open_app_file(file) {
        Ok(bundle) => {
            con.out(&wsa_apk::apk_info_text(bundle.info()));
            OK
        }
        Err(text) => {
            con.status(Level::Error, &text);
            FAILED
        }
    }
}

/// `lng-export <file>` (`Text::ExportTemplate`): the English strings as a language file; no
/// message either way, the exit code says it.
fn lng_export(path: &Path) -> i32 {
    match std::fs::write(path, wsa_lang::export(English::builtin())) {
        Ok(()) => OK,
        Err(_) => FAILED,
    }
}

fn read_lng(path: &Path) -> Option<LangFile> {
    let bytes = std::fs::read(path).ok()?;
    Some(LangFile::parse_bytes(&code_from_path(path), &bytes))
}

/// `lng-check [file]` (`Text::Check`): one line per file, exit code 1 when a file has unknown ids
/// or broken placeholders. Without a file, every `<code>.lng` in `folder` (directory order: NTFS
/// sorts names case-insensitively). A file that cannot be read gives no line and no error, as in
/// the C++ (legacy bug L3, kept for parity).
fn lng_check(con: &mut dyn Output, file: Option<&str>, folder: &Path) -> i32 {
    let english = English::builtin();
    let reports: Vec<Report> = match file {
        Some(file) => read_lng(Path::new(file))
            .map(|f| check(file, &f, english))
            .into_iter()
            .collect(),
        None => {
            let mut names: Vec<_> = std::fs::read_dir(folder)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                        .map(|e| e.file_name())
                        .filter(|name| language_file_code(Path::new(name)).is_some())
                        .collect()
                })
                .unwrap_or_default();
            names.sort_by_cached_key(|n| n.to_string_lossy().to_uppercase());
            names
                .iter()
                .filter_map(|name| {
                    let path = folder.join(name);
                    read_lng(&path).map(|f| check(&path.to_string_lossy(), &f, english))
                })
                .collect()
        }
    };
    for report in &reports {
        con.line(&report.line());
    }
    check_exit_code(&reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names() {
        for good in ["com.example", "a.b", "com.Example_1.app2", "x._"] {
            assert!(is_package_name(good), "{good}");
        }
        for bad in [
            "",
            "example",
            ".com.x",
            "com.x.",
            "com..x",
            "com.ex-ample",
            "com.exämple",
            "com. x",
        ] {
            assert!(!is_package_name(bad), "{bad}");
        }
        assert!(is_package_name(&format!("a.{}", "b".repeat(253))));
        assert!(!is_package_name(&format!("a.{}", "b".repeat(254))));
    }

    #[test]
    fn memory_values() {
        fn sixteen() -> Option<u64> {
            Some(16 << 30)
        }
        fn unknown() -> Option<u64> {
            None
        }
        assert_eq!(memory_bytes("default", sixteen), Some(0));
        assert_eq!(memory_bytes("Default", sixteen), Some(0)); // any case since the L6 fix
        assert_eq!(memory_bytes("2", sixteen), Some(2 << 30));
        assert_eq!(memory_bytes("12", sixteen), Some(12 << 30));
        assert_eq!(memory_bytes("13", sixteen), None);
        assert_eq!(memory_bytes("1", sixteen), None);
        assert_eq!(memory_bytes("", sixteen), None);
        assert_eq!(memory_bytes("8", unknown), None);
        // L6: no wrap-around, no sign, no spaces, no absurd lengths.
        assert_eq!(memory_bytes("17179869184", sixteen), None);
        assert_eq!(memory_bytes("99999999999999999999", sixteen), None);
        assert_eq!(memory_bytes("-2", sixteen), None);
        assert_eq!(memory_bytes("+2", sixteen), None);
        assert_eq!(memory_bytes(" 2", sixteen), None);
        assert_eq!(memory_bytes("1000000", sixteen), None);
    }
}
