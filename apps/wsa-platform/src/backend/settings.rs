// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands that show or change one setting, with the texts of `WN::Cli::Run` and
//! `NfcCommand` (`legacy/src/app/Cli.cpp`).
use super::status::{gles_text, vm_memory_text, vulkan_text};
use super::{done, fail, format, on_off, text};
use crate::host;
use crate::system::System;
use wsa_apk::format_bytes;
use wsa_bridges::nfc::ReaderKind;
use wsa_cli::backend::{DeveloperMode, Nfc, WindowsFolders, hello_remember_text};
use wsa_cli::{Level, Output, exit};
use wsa_core::config::PRODUCT;
use wsa_core::wsa_settings::ADB_ADDRESS;
use wsa_lang::ids::{
    IDS_LOG_DEV_MODE_OFF, IDS_LOG_DEV_MODE_ON, IDS_LOG_GLES31_OFF, IDS_LOG_GLES31_ON, IDS_LOG_MEMORY,
    IDS_LOG_MEMORY_DEFAULT, IDS_LOG_VULKAN_APPS_OFF, IDS_LOG_VULKAN_APPS_ON,
};

fn show(con: &mut dyn Output, line: &str) -> i32 {
    con.line(line);
    exit::OK
}

pub(super) fn keep_running(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let state = on_off(sys.keep_android_running());
        return show(con, &format!("Keep Android running in the background  {state}"));
    };
    let success = if on {
        "Android keeps running in the background until WSA is stopped, and WSA starts with Windows"
    } else {
        "WSA stops Android again a while after the last app closes"
    };
    done(con, host::set_keep_android_running(sys, on), success)
}

pub(super) fn auto_stop(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let state = on_off(host::stop_with_last_window(sys.store()));
        return show(con, &format!("Stop WSA with the last Android window  {state}"));
    };
    let success = if on {
        "WSA stops when the last Android window closes (the background host follows them)"
    } else {
        "WSA stops on its own again (\"As needed\": after a while without activity)"
    };
    done(con, host::set_stop_with_last_window(sys, on), success)
}

/// D#112: Android follows the proxy Windows uses.
pub(super) fn proxy(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let now = sys.windows_proxy();
        let state = on_off(host::android_proxy_enabled(sys.store()));
        con.line(&format!("Android uses the Windows proxy  {state}"));
        let now = if now.is_empty() { "none (direct)" } else { &now };
        return show(con, &format!("Windows proxy now               {now}"));
    };
    let success = if on {
        "Android follows the proxy Windows uses"
    } else {
        "Android connects directly again"
    };
    done(con, host::set_android_proxy(sys, on), success)
}

/// #90: Android's storage as a drive in Windows.
pub(super) fn android_drive(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let mut line = format!(
            "Android's storage as a drive  {}",
            on_off(host::android_drive_enabled(sys.store()))
        );
        let letter = sys.store().read(wsa_bridges::share::DRIVE_SETTING, "");
        if !letter.is_empty() {
            line += &format!("  ({letter})");
        }
        return show(con, &line);
    };
    if on && !sys.android_drive_supported() {
        let text = "Android's storage as a drive needs Windows 11 24H2 or later (SMB on a port of its own)";
        return fail(con, text, exit::FAILED);
    }
    let success = if on {
        "Android's storage is a drive in Windows while WSA runs"
    } else {
        "Android's drive is off"
    };
    done(con, host::set_android_drive(sys, on), success)
}

/// The other direction of #90: Windows drives and folders in Android.
pub(super) fn windows_folders(con: &mut dyn Output, sys: &dyn System, request: &WindowsFolders) -> i32 {
    let (result, success) = match request {
        WindowsFolders::Show => {
            let state = on_off(host::windows_drives_enabled(sys.store()));
            con.line(&format!("Windows drives in Android  {state}"));
            for (name, path) in sys.windows_shares() {
                con.line(&format!("  /sdcard/PC/{name}  =  {path}"));
            }
            return exit::OK;
        }
        WindowsFolders::Drives(on) => {
            let success = if *on {
                "the PC's drives are in Android at /sdcard/PC while WSA runs"
            } else {
                "the PC's drives are no longer in Android"
            };
            (host::set_windows_drives(sys, *on), success.to_owned())
        }
        WindowsFolders::Add(folder) => (
            host::add_windows_folder(sys, folder),
            format!("{folder} is in Android at /sdcard/PC while WSA runs"),
        ),
        WindowsFolders::Remove(folder) => (
            host::remove_windows_folder(sys, folder),
            format!("{folder} is no longer in Android"),
        ),
    };
    done(con, result, &success)
}

/// #51: Android apps in the Start menu and Settings > Apps, or kept out by the background host.
pub(super) fn apps_in_windows(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let state = on_off(host::apps_in_windows(sys.store()));
        return show(con, &format!("Android apps in the Start menu and Settings  {state}"));
    };
    let success = if on {
        "Android apps are in the Start menu and Settings again".to_owned()
    } else {
        format!(
            "Android apps stay out of the Start menu and Settings (still installed in Android, \
             and in {PRODUCT}'s apps panel)"
        )
    };
    done(con, host::set_apps_in_windows(sys, on), &success)
}

/// #53: the Start menu entries of Android apps in a folder of their own.
pub(super) fn apps_folder(con: &mut dyn Output, sys: &dyn System, name: Option<&str>) -> i32 {
    let Some(name) = name else {
        let name = host::apps_folder(sys.store());
        let name = if name.is_empty() { "none" } else { &name };
        return show(con, &format!("Start menu folder of Android apps  {name}"));
    };
    let success = if name.is_empty() {
        "the Start menu entries of Android apps are in the Start menu itself again".to_owned()
    } else {
        format!("the Start menu entries of Android apps go to the folder \"{name}\"")
    };
    done(con, host::set_apps_folder(sys, name), &success)
}

pub(super) fn share_folders(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let state = if sys.user_folder_sharing() {
            "on (Android shows them as /sdcard/Windows)"
        } else {
            "off"
        };
        return show(con, &format!("Share user folders  {state}"));
    };
    let success = if on {
        "Windows user folders are shared with Android from its next start (\"stop\" restarts it now)"
    } else {
        "Windows user folders are no longer shared from Android's next start (\"stop\" restarts it now)"
    };
    done(con, sys.set_user_folder_sharing(on), success)
}

/// WSA's developer mode (adb): shown, switched without restarting Android, or WSA Settings' page
/// opened (WSA's own switch, on the same setting).
pub(super) fn developer_mode(con: &mut dyn Output, sys: &dyn System, request: DeveloperMode) -> i32 {
    let enable = match request {
        DeveloperMode::Show => {
            let state = on_off(sys.developer_mode());
            return show(con, &format!("Developer mode (adb {ADB_ADDRESS}): {state}"));
        }
        DeveloperMode::Settings => return super::apps::started(con, sys.open_wsa_developer_settings()),
        DeveloperMode::Set(enable) => enable,
    };
    let live = match host::set_developer_mode(sys, enable) {
        Ok(live) => live,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    let line = if enable {
        format(IDS_LOG_DEV_MODE_ON, &[&ADB_ADDRESS])
    } else {
        text(IDS_LOG_DEV_MODE_OFF)
    };
    con.status(Level::Success, &line);
    if !live && sys.vm_running() {
        con.line("Android takes it at its next start (it is still starting, or its release predates the switch).");
    }
    exit::OK
}

pub(super) fn memory(con: &mut dyn Output, sys: &dyn System, bytes: Option<u64>) -> i32 {
    let Some(bytes) = bytes else {
        let now = vm_memory_text(sys.vm_memory());
        return show(con, &format!("Memory for Android: {now}"));
    };
    let success = if bytes == 0 {
        text(IDS_LOG_MEMORY_DEFAULT)
    } else {
        format(IDS_LOG_MEMORY, &[&format_bytes(bytes)])
    };
    done(con, sys.set_vm_memory(bytes), &success)
}

/// A setting Android takes at its next start (the window restarts a running Android itself).
fn graphics(con: &mut dyn Output, sys: &dyn System, result: wsa_core::Result<()>, id: u32) -> i32 {
    let code = done(con, result, &text(id));
    if code == exit::OK && sys.vm_running() {
        con.line("Android is running: \"stop\" restarts it now.");
    }
    code
}

pub(super) fn gles31(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        return show(con, &format!("OpenGL ES  {}", gles_text(sys.gles31())));
    };
    let id = if on { IDS_LOG_GLES31_ON } else { IDS_LOG_GLES31_OFF };
    graphics(con, sys, sys.set_gles31(on), id)
}

pub(super) fn vulkan_apps(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        return show(con, &format!("Vulkan for apps  {}", vulkan_text(sys.vulkan_for_apps())));
    };
    let id = if on {
        IDS_LOG_VULKAN_APPS_ON
    } else {
        IDS_LOG_VULKAN_APPS_OFF
    };
    graphics(con, sys, sys.set_vulkan_for_apps(on), id)
}

fn list_readers(con: &mut dyn Output, sys: &dyn System) -> i32 {
    let readers = match sys.nfc_readers() {
        Ok(readers) => readers,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    if readers.is_empty() {
        con.line("No PC/SC readers.");
    }
    for reader in &readers {
        let kind = match reader.kind {
            ReaderKind::Contactless => "contactless",
            ReaderKind::Excluded => "excluded",
            ReaderKind::Manual => "explicit selection only",
        };
        con.line(&format!("{} ({kind})", reader.name));
    }
    exit::OK
}

/// `nfc reader <name>`: the exact name of a reader Android may use.
fn choose_reader(con: &mut dyn Output, sys: &dyn System, name: &str) -> Result<(), i32> {
    let readers = sys.nfc_readers().map_err(|e| fail(con, e, exit::FAILED))?;
    let Some(found) = readers
        .iter()
        .find(|r| r.name == name)
        .filter(|r| r.kind != ReaderKind::Excluded)
    else {
        let text = "Reader not found or excluded. Use nfc --list-readers.";
        return Err(fail(con, text, exit::FAILED));
    };
    host::set_nfc_reader(sys, &found.name);
    // The user's call (#115); what it means is said once, when it is made.
    if found.kind != ReaderKind::Contactless {
        con.status(
            Level::Warning,
            "this is a contact reader: every Android app with NFC access can send any \
             command to the card in its slot, PIN checks too, and wrong PINs can block \
             the card. Leave only a card you want to use in Android there.",
        );
    }
    Ok(())
}

pub(super) fn nfc(con: &mut dyn Output, sys: &dyn System, request: &Nfc) -> i32 {
    match request {
        Nfc::ListReaders => return list_readers(con, sys),
        Nfc::Show => {}
        Nfc::Enable(on) => {
            if let Err(e) = host::set_nfc_enabled(sys, *on) {
                return fail(con, e, exit::FAILED);
            }
        }
        Nfc::Reader(None) => host::set_nfc_reader(sys, ""),
        Nfc::Reader(Some(name)) => {
            if let Err(code) = choose_reader(con, sys, name) {
                return code;
            }
        }
    }
    let reader = host::nfc_reader(sys.store());
    let reader = if reader.is_empty() {
        "automatic contactless reader"
    } else {
        &reader
    };
    let state = on_off(host::nfc_enabled(sys.store()));
    show(con, &format!("NFC for Android: {state} ({reader})"))
}

pub(super) fn hello_remember_show(con: &mut dyn Output, sys: &dyn System) -> i32 {
    let now = hello_remember_text(host::hello_remember_minutes(sys.store()));
    show(con, &format!("Remember Windows Hello  {now}"))
}

pub(super) fn hello_remember_set(con: &mut dyn Output, sys: &dyn System, minutes: u32) -> i32 {
    host::set_hello_remember_minutes(sys.store(), minutes);
    let line = format!("Remember Windows Hello: {}", hello_remember_text(minutes));
    con.status(Level::Success, &line);
    exit::OK
}
