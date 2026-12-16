// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands of the menus, the buttons and the keyboard: port of
//! `legacy/src/gui/MainWindowCommands.cpp` (the jobs among them are in [`crate::jobs`]).
use crate::ids::*;
use crate::menus::language_name;
use crate::model;
use crate::sys::AndroidWatch;
use crate::window::{LAUNCH_TIMER, MainWindow, WM_ANDROID_SHOWN};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
use wsa_apk::format_bytes;
use wsa_app::host::{self, KERNELSU, MAGISK, RootMode};
use wsa_bridges::registration::ID_KNOWN_SETTING;
use wsa_cli::help::{HelpKind, help_rows, help_text};
use wsa_core::config::{APP_VERSION, EXE_NAME, INSTALL_FOLDER, PRODUCT, STATE_FILE};
use wsa_core::wsa_settings::{ADB_ADDRESS, shared_user_folder};
use wsa_core::{Level, Message, Result};
use wsa_gui::dialogs::{self, Choice, DialogField, DialogSpec, HelpEntry};
use wsa_gui::shell::{Pick, pick};
use wsa_gui::theme::{self, ThemeMode};
use wsa_gui::{sys, text};
use wsa_host::settings::HELLO_UNTIL_LOCKED;
use wsa_lang::ids::*;
use wsa_manifest::sources;

/// `Config::kCopyright`.
const COPYRIGHT: &str = "© 2026 Marek Wesołowski - wesmar";
/// How long Android has to show a window after a Launch.
const LAUNCH_WAIT: Duration = Duration::from_secs(20);
/// A key map is a few kilobytes.
const KEY_MAP_LIMIT: u64 = 256 * 1024;

impl MainWindow {
    /// A command, if it is possible now.
    #[allow(clippy::too_many_lines)] // one arm per command
    pub fn on_command(&self, id: u32) {
        match id {
            LANGUAGE_AUTO..=LANGUAGE_LAST => return self.set_language(id),
            WINDOWS_FOLDER_FIRST..=WINDOWS_FOLDER_LAST => return self.remove_windows_folder(id),
            _ if !self.can(id) => return,
            _ => {}
        }
        if let Some(action) = app_action(id) {
            return self.apps.run(action);
        }
        if let Some(bytes) = memory_of(id) {
            return self.set_memory(bytes);
        }
        let platform = &*self.platform;
        let (sys, store) = (platform.system(), self.store());
        let hwnd = self.hwnd.get();
        match id {
            // The release.
            INSTALL => self.start_install(),
            CANCEL => {
                if let Some(worker) = &*self.worker.borrow() {
                    worker.request_stop();
                }
                self.set_status(Level::Warning, text::get(IDS_STATUS_CANCELING));
            }
            CHECK => self.refresh(false),
            UNINSTALL => self.uninstall(),
            UPDATE_APP => self.update_app(),
            UPDATE_CHECK => {
                let _ = store.write_dword("UpdateCheck", u32::from(store.read_dword("UpdateCheck", 1) == 0));
            }
            SOURCE_MENU => {
                let r = sys::window_rect(self.child(SOURCE_MENU));
                let below = (r.left, r.bottom + self.fonts.get().s(2));
                self.menu.track_context(hwnd, self.menus.get().source, below);
            }
            SOURCE_GITHUB => self.set_source("github"),
            SOURCE_MIRROR => self.set_source("mirror"),
            SOURCE_LOCAL => self.set_source("local"),
            SOURCE_CUSTOM => self.edit_custom_source(),
            OPEN_FOLDER => {
                let folder = self.model.borrow().folder.display().to_string();
                platform.open(hwnd, &folder);
            }
            CHANGE_FOLDER => self.change_folder(),
            EXIT => self.close_later(),

            // Android.
            LAUNCH => self.launch(),
            STOP_WSA => {
                self.stop_wsa();
            }
            ANDROID_SETTINGS => self.started(sys.launch_android_settings()),
            ANDROID_FILES => self.started(sys.launch_android_files()),
            SCREEN_LOCK => {
                // The lock itself is Android's own setting; this explains how it works with Windows.
                let explained = text::get(IDS_SCREEN_LOCK_TEXT);
                if self.confirm(IDS_SCREEN_LOCK_HEADING, &explained, IDS_SCREEN_LOCK_OK, false) {
                    self.started(sys.launch_android_settings());
                }
            }
            INSTALL_APK => self.pick_app_files(),
            BACKUP => {
                if let Some(parent) = self.pick_folder(IDS_BACKUP_PICK, None) {
                    self.back_up(parent);
                }
            }
            RESTORE => {
                if let Some(folder) = self.pick_folder(IDS_RESTORE_PICK, None) {
                    self.restore(&folder);
                }
            }
            DISCARD_PREVIOUS => self.discard_previous_data(),
            USB_DEVICES => platform.usb_devices(hwnd),
            REGISTER => self.register_with_google(),
            REFRESH_GOOGLE_PLAY => self.refresh_google_play(),

            // The background host's bridges.
            BT_START => self.start_bluetooth(),
            BT_STOP => self.stop_bluetooth(),
            BT_TOGGLE if self.model.borrow().bluetooth.running => self.stop_bluetooth(),
            BT_TOGGLE => self.start_bluetooth(),
            BT_AUTOSTART => self.toggle_autostart(),
            BT_LOG => {
                if let Some(log) = wsa_host::log::path() {
                    platform.open(hwnd, &log.display().to_string());
                }
            }
            NFC => {
                let on = !host::nfc_enabled(store);
                if on && !self.confirm(IDS_NFC_HEADING, &text::get(IDS_NFC_TEXT), IDS_NFC_OK, true) {
                    return;
                }
                if let Err(e) = host::set_nfc_enabled(sys, on) {
                    self.log(Level::Warning, text::render(&e));
                }
            }
            TRAY => self.done(host::set_tray_enabled(sys, !host::tray_enabled(store))),
            STOP_WITH_LAST_WINDOW => {
                let on = !host::stop_with_last_window(store);
                self.done(host::set_stop_with_last_window(sys, on));
            }
            KEEP_RUNNING => {
                let on = !sys.keep_android_running();
                let said = if on {
                    IDS_LOG_KEEP_RUNNING_ON
                } else {
                    IDS_LOG_KEEP_RUNNING_OFF
                };
                self.done_saying(host::set_keep_android_running(sys, on), said);
            }
            ANDROID_DRIVE => self.done(host::set_android_drive(sys, !host::android_drive_enabled(store))),
            ANDROID_PROXY => {
                let on = !host::android_proxy_enabled(store);
                let said = if on { IDS_LOG_PROXY_ON } else { IDS_LOG_PROXY_OFF };
                self.done_saying(host::set_android_proxy(sys, on), said);
            }
            WINDOWS_DRIVES => {
                let on = !host::windows_drives_enabled(store);
                let said = if on {
                    IDS_LOG_WINDOWS_DRIVES_ON
                } else {
                    IDS_LOG_WINDOWS_DRIVES_OFF
                };
                self.done_saying(host::set_windows_drives(sys, on), said);
            }
            WINDOWS_FOLDER_ADD => self.add_windows_folder(),
            APPS_IN_WINDOWS => self.done(host::set_apps_in_windows(sys, !host::apps_in_windows(store))),
            APPS_FOLDER => self.edit_apps_folder(),
            KEYMAPPER => self.done(host::set_keymapper(sys, !host::keymapper_enabled(store))),
            KEYMAPPER_HELP => self.inform(IDS_KEYMAPPER_HELP_HEADING, &text::get(IDS_KEYMAPPER_HELP_TEXT)),
            KEYMAP_IMPORT => self.import_key_map(),
            KEYMAP_FOLDER => {
                if let Some(folder) = wsa_keymap::profile::profile_folder() {
                    let _ = std::fs::create_dir_all(&folder);
                    platform.open(hwnd, &folder.display().to_string());
                }
            }

            // Root and Windows Hello.
            ELEVATION => self.toggle_root(),
            ELEVATION_SU => {
                let on = !host::elevation_su_enabled(store);
                match host::set_elevation_su_enabled(sys, on) {
                    Ok(()) if on => self.log(Level::Success, text::get(IDS_LOG_ELEVATION_SU_ON)),
                    Ok(()) => self.log(Level::Success, text::get(IDS_LOG_ELEVATION_SU_OFF)),
                    Err(e) => self.fail(&e),
                }
            }
            ELEVATION_MAGISK => self.toggle_root_mode(MAGISK),
            ELEVATION_KERNELSU => self.toggle_root_mode(KERNELSU),
            HELLO_REMEMBER_OFF => self.remember_hello(0, IDS_MI_HELLO_REMEMBER_OFF),
            HELLO_REMEMBER_5 => self.remember_hello(5, IDS_MI_HELLO_REMEMBER_5),
            HELLO_REMEMBER_30 => self.remember_hello(30, IDS_MI_HELLO_REMEMBER_30),
            HELLO_REMEMBER_LOCK => self.remember_hello(HELLO_UNTIL_LOCKED, IDS_MI_HELLO_REMEMBER_LOCK),

            // WSA's own settings.
            SHARE_FOLDERS => self.toggle_shared_folder(),
            OPEN_SHARED_FOLDER => platform.open(hwnd, &shared_user_folder().display().to_string()),
            DEVELOPER_MODE => self.toggle_developer_mode(),
            COPY_ADB => {
                if sys::copy_to_clipboard(hwnd, ADB_ADDRESS) {
                    self.log(Level::Success, text::format(IDS_LOG_ADB_COPIED, &[&ADB_ADDRESS]));
                }
            }
            MEMORY_DEFAULT => self.set_memory(0),
            GLES31 => self.toggle_gles31(),
            VULKAN_APPS => self.toggle_vulkan(),

            // The window.
            APPS => self.apps.open(!self.apps.is_open()),
            VIEW_LOG | EXPAND => self.set_log_visible(!self.log_visible.get()),
            COPY_LOG => {
                sys::copy_to_clipboard(hwnd, &self.log.text());
            }
            CLEAR_LOG => self.clear_log(),
            THEME_AUTO => self.set_theme(ThemeMode::Automatic),
            THEME_LIGHT => self.set_theme(ThemeMode::Light),
            THEME_DARK => self.set_theme(ThemeMode::Dark),
            RELEASES => platform.browse(&sources::releases_page_url()),
            SUPPORT => platform.browse(sources::SUPPORT_URL),
            HELP_CLI => self.show_command_line_help(),
            ABOUT => self.inform(
                IDS_ABOUT_HEADING,
                &text::format(
                    IDS_ABOUT_TEXT,
                    &[&PRODUCT, &APP_VERSION, &COPYRIGHT, &sources::GITHUB_REPO],
                ),
            ),
            _ => {}
        }
    }

    /// Closes the window once the message being handled is over.
    pub fn close_later(&self) {
        sys::post(self.hwnd.get(), WM_CLOSE, 0, 0);
    }

    /// A setting was changed, or the log says why not.
    fn done(&self, result: Result<()>) {
        if let Err(e) = result {
            self.log(Level::Error, text::render(&e));
        }
    }

    fn done_saying(&self, result: Result<()>, said: u32) {
        match result {
            Ok(()) => self.log(Level::Success, text::get(said)),
            Err(e) => self.log(Level::Error, text::render(&e)),
        }
    }

    /// Something of Android was opened, or why not.
    fn started(&self, result: Result<()>) {
        if let Err(e) = result {
            self.fail(&e);
        }
    }

    fn pick_folder(&self, title: u32, start: Option<&Path>) -> Option<PathBuf> {
        let picked = pick(self.hwnd.get(), Pick::Folder, &text::get(title), &[], start);
        picked.into_iter().next()
    }
}

// ---------------------------------------------------------------------------------------------
// Launch
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    pub fn launch(&self) {
        let (platform, sys) = (&*self.platform, self.platform.system());
        self.log(Level::Info, text::get(IDS_LOG_LAUNCH));
        // The app chosen for Launch (#150) is gone meanwhile: said, and Android starts as before.
        let chosen = sys.launch_button_app();
        if !chosen.is_empty() && !sys.android_app_listed(&chosen) {
            self.log(Level::Warning, text::format(IDS_LOG_LAUNCH_APP_GONE, &[&chosen]));
        }
        // WSA running with no Android window: Android sleeps, and Microsoft's side wakes it for the app.
        let asleep = sys.vm_running() && !platform.android_window_shown();
        if let Err(e) = sys.launch_android() {
            self.fail(&e);
            if platform.virtualization_off() {
                self.inform(IDS_VIRT_OFF_TITLE, &text::render(&e));
            }
            return;
        }
        if asleep {
            self.watch_launch();
        }
    }

    /// A woken Android shows the app within a second or two. Once (2026-12-06, an Android that had
    /// slept for half an hour) it stayed asleep with the app started inside, and nothing showed until
    /// WSA was restarted. Success is the window's own appearance; only its absence needs the clock: one
    /// timer, after which the user is asked, as a slow PC (Android's memory paged out after a long idle)
    /// may only need more time.
    fn watch_launch(&self) {
        self.end_launch_watch();
        let watch = AndroidWatch::start(self.hwnd.get(), WM_ANDROID_SHOWN);
        if watch.is_some() {
            sys::set_timer(self.hwnd.get(), LAUNCH_TIMER, LAUNCH_WAIT);
        }
        self.launch_watch.replace(watch);
    }

    pub fn end_launch_watch(&self) {
        sys::kill_timer(self.hwnd.get(), LAUNCH_TIMER);
        drop(self.launch_watch.take());
    }

    /// No window came: an offer to restart Android.
    pub fn on_launch_silent(&self) {
        self.end_launch_watch();
        let platform = &*self.platform;
        if platform.android_window_shown() || self.busy() || !platform.system().vm_running() {
            return; // it came after all, or another job runs
        }
        self.log(Level::Warning, text::get(IDS_LOG_LAUNCH_SILENT));
        let question = text::get(IDS_LAUNCH_SILENT);
        if !self.confirm(IDS_LAUNCH_SILENT_TITLE, &question, IDS_LAUNCH_RESTART, false) {
            return;
        }
        if platform.android_window_shown() || self.busy() {
            return; // it came while the question was open
        }
        self.launch_after_stop.set(true);
        if !self.stop_wsa() {
            self.launch_after_stop.set(false);
        }
    }

    /// Google Play registration: the background host knows the device ID (Android hands it over at
    /// every start and whenever the host connects) and does the work - the ID to the clipboard, Google's
    /// page in the browser. Without the ID yet, Android is started and the host finishes the job when
    /// the ID arrives.
    pub fn register_with_google(&self) {
        if !self.platform.system().host().request_registration() {
            return self.report(Level::Error, text::get(IDS_STATUS_REGISTER_NOHOST));
        }
        if self.store().read_dword(ID_KNOWN_SETTING, 0) != 0 {
            return self.report(Level::Info, text::get(IDS_STATUS_REGISTER));
        }
        if self.platform.virtualization_off() {
            return self.launch(); // Android cannot start to hand the ID over: Launch says why
        }
        self.model.borrow_mut().google_waiting = true;
        self.report(Level::Info, text::get(IDS_STATUS_REGISTER_WAIT));
        sys::invalidate_f(self.hwnd.get(), self.layout.get().system_card);
        self.launch();
    }
}

// ---------------------------------------------------------------------------------------------
// Android app files and data
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// File > Install Android app.
    pub fn pick_app_files(&self) {
        let filter = [(text::get(IDS_APK_FILTER), "*.apk;*.apks;*.apkm;*.xapk".to_owned())];
        let title = text::get(IDS_APK_TITLE);
        let files = pick(self.hwnd.get(), Pick::Files, &title, &filter, None);
        self.install_app_files(&files);
    }

    /// Each file in a dialog of its own, as on a double click.
    pub fn install_app_files(&self, files: &[PathBuf]) {
        for file in files {
            if let Err(code) = self.platform.install_app_file(file) {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let what = Message::Format(IDS_APK_CTX_READ, vec![Message::Plain(name.into_owned())]);
                self.log(Level::Error, text::render(&Message::error(what, code)));
            }
        }
    }

    /// The safety net a restoration left (the data it replaced), deleted after a question.
    fn discard_previous_data(&self) {
        let sys = self.platform.system();
        let bytes = sys.previous_bytes();
        if bytes == 0 {
            return;
        }
        let size = format_bytes(bytes);
        let question = text::format(IDS_DISCARD_TEXT, &[&size, &crate::jobs::previous_data().display()]);
        if !self.confirm(IDS_DISCARD_HEADING, &question, IDS_DISCARD_OK, true) || self.busy() {
            return;
        }
        match sys.discard_previous() {
            Ok(()) => self.report(Level::Success, text::format(IDS_LOG_DISCARDED, &[&size])),
            Err(e) => self.fail(&e),
        }
    }

    /// What to remove: the question with its three answers, and the second one before everything goes.
    pub fn ask_removal(&self, folder: &Path, data: &str) -> Option<wsa_core::uninstall::Removal> {
        use wsa_core::uninstall::Removal;
        let spec = DialogSpec {
            heading: text::get(IDS_UNINSTALL_HEADING),
            message: text::format(IDS_UNINSTALL_MESSAGE, &[&folder.display(), &data]),
            ok: text::get(IDS_UNINSTALL_KEEP),
            extra: text::get(IDS_UNINSTALL_ALL),
            width: 560,
            ..DialogSpec::default()
        };
        match dialogs::run(self.hwnd.get(), spec).choice {
            Choice::Cancel => None,
            Choice::Ok => Some(Removal::KeepData),
            Choice::Extra => {
                let question = text::format(IDS_UNINSTALL_ALL_MESSAGE, &[&data]);
                let sure = self.confirm(IDS_UNINSTALL_ALL_HEADING, &question, IDS_UNINSTALL_ALL_OK, true);
                sure.then_some(Removal::Everything)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Bluetooth: a bridge of the background host, which keeps working after this window is closed;
// "Start with Windows" adds the host's logon task.
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    fn start_bluetooth(&self) {
        if let Err(e) = host::set_bluetooth_enabled(self.platform.system(), true) {
            return self.fail(&e);
        }
        self.report(Level::Success, text::get(IDS_LOG_BT_STARTED));
        self.update_host_state();
    }

    /// It is off in the settings whatever the host says: a host that does not run serves nothing.
    fn stop_bluetooth(&self) {
        if let Err(e) = host::set_bluetooth_enabled(self.platform.system(), false) {
            self.log(Level::Warning, text::render(&e));
        }
        self.report(Level::Info, text::get(IDS_LOG_BT_STOPPED));
        self.update_host_state();
    }

    fn toggle_autostart(&self) {
        let on = !self.model.borrow().bluetooth.autostart;
        if let Err(e) = self.platform.set_autostart(on) {
            return self.fail(&e);
        }
        self.model.borrow_mut().bluetooth.autostart = on;
        let said = if on {
            text::format(IDS_LOG_BT_AUTOSTART_ON, &[&wsa_host::names::AUTOSTART_TASK])
        } else {
            text::get(IDS_LOG_BT_AUTOSTART_OFF)
        };
        self.log(Level::Success, said);
        sys::invalidate(self.hwnd.get());
    }
}

// ---------------------------------------------------------------------------------------------
// Root and Windows Hello
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// Root for Android apps: turning it on asks first (what it means is said once, plainly).
    fn toggle_root(&self) {
        let (sys, store) = (self.platform.system(), self.store());
        let on = !host::elevation_enabled(store);
        if on
            && !self.confirm(
                IDS_ELEVATION_HEADING,
                &text::get(IDS_ELEVATION_TEXT),
                IDS_ELEVATION_OK,
                true,
            )
        {
            return;
        }
        if let Err(e) = host::set_elevation_enabled(sys, on) {
            return self.fail(&e);
        }
        let said = if on {
            IDS_LOG_ELEVATION_ON
        } else {
            IDS_LOG_ELEVATION_OFF
        };
        self.log(Level::Success, text::get(said));
        // Magisk and KernelSU-Next mode follow root: Android restarts with or without them.
        for mode in [KERNELSU, MAGISK] {
            if host::mode_enabled(store, mode) {
                return self.root_mode_restart.set(Some(mode));
            }
        }
    }

    /// Magisk mode: the official Magisk - su for the apps granted in it, Zygisk, modules. KernelSU-Next
    /// mode: the kernel module of the installed release's images and its official manager. One of them
    /// at a time. Android takes it at its next start, so once Android confirms it has it (or has dropped
    /// it), Android restarts on its own.
    fn toggle_root_mode(&self, mode: RootMode) {
        let sys = self.platform.system();
        let (off, heading, question, ok) = if mode == MAGISK {
            (IDS_LOG_MAGISK_OFF, IDS_MAGISK_HEADING, IDS_MAGISK_TEXT, IDS_MAGISK_OK)
        } else {
            (
                IDS_LOG_KERNELSU_OFF,
                IDS_KERNELSU_HEADING,
                IDS_KERNELSU_TEXT,
                IDS_KERNELSU_OK,
            )
        };
        if !host::mode_enabled(self.store(), mode) {
            if self.confirm(heading, &text::get(question), ok, true) {
                self.fetch_root_apk(mode);
            }
            return;
        }
        if let Err(e) = host::set_mode_enabled(sys, mode, false) {
            return self.fail(&e);
        }
        self.log(Level::Success, text::get(off));
        self.set_status(Level::Info, text::get(off));
        self.root_mode_restart.set(Some(mode));
        self.update_host_state(); // Android may have confirmed already
    }

    /// Remember Windows Hello for Android apps: off by default; turning it on asks first, because
    /// whoever uses the unlocked PC meanwhile gets into those apps too. Read by the host per request.
    fn remember_hello(&self, minutes: u32, choice: u32) {
        let store = self.store();
        let question = text::get(IDS_HELLO_REMEMBER_TEXT);
        if minutes != 0
            && host::hello_remember_minutes(store) == 0
            && !self.confirm(IDS_HELLO_REMEMBER_HEADING, &question, IDS_HELLO_REMEMBER_OK, true)
        {
            return;
        }
        host::set_hello_remember_minutes(store, minutes);
        let (what, choice) = (text::get(IDS_MI_HELLO_REMEMBER), text::get(choice));
        self.log(Level::Success, format!("{what}: {choice}"));
    }
}

// ---------------------------------------------------------------------------------------------
// WSA's own settings
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// A setting Android reads at its start changed.
    fn changed_for_next_start(&self, result: Result<()>, said: String) {
        match result {
            Ok(()) => {
                self.report(Level::Success, said);
                self.restart_android();
            }
            Err(e) => self.fail(&e),
        }
    }

    /// WSA's "Share user folders" (an experimental WSA option, off by default): Windows shares a folder
    /// with Android, shown as /sdcard/Windows. Turning it on asks first, because every Android app
    /// allowed into storage can then read and change those files.
    fn toggle_shared_folder(&self) {
        let sys = self.platform.system();
        let on = !sys.user_folder_sharing();
        let question = text::format(IDS_SHARE_FOLDERS_TEXT, &[&shared_user_folder().display()]);
        if on && !self.confirm(IDS_SHARE_FOLDERS_HEADING, &question, IDS_SHARE_FOLDERS_OK, true) {
            return;
        }
        let said = if on {
            IDS_LOG_SHARE_FOLDERS_ON
        } else {
            IDS_LOG_SHARE_FOLDERS_OFF
        };
        self.changed_for_next_start(sys.set_user_folder_sharing(on), text::get(said));
    }

    /// The memory of WSA's VM (as in WSA Settings > System); 0: its default.
    fn set_memory(&self, bytes: u64) {
        let sys = self.platform.system();
        if bytes == sys.vm_memory() {
            return;
        }
        let said = if bytes == 0 {
            text::get(IDS_LOG_MEMORY_DEFAULT)
        } else {
            text::format(IDS_LOG_MEMORY, &[&format_bytes(bytes)])
        };
        self.changed_for_next_start(sys.set_vm_memory(bytes), said);
    }

    /// OpenGL ES 3.1 (experimental).
    fn toggle_gles31(&self) {
        let sys = self.platform.system();
        let on = !sys.gles31();
        let said = if on { IDS_LOG_GLES31_ON } else { IDS_LOG_GLES31_OFF };
        self.changed_for_next_start(sys.set_gles31(on), text::get(said));
    }

    /// Vulkan for Android apps (experimental).
    fn toggle_vulkan(&self) {
        let sys = self.platform.system();
        let on = !sys.vulkan_for_apps();
        let said = if on {
            IDS_LOG_VULKAN_APPS_ON
        } else {
            IDS_LOG_VULKAN_APPS_OFF
        };
        self.changed_for_next_start(sys.set_vulkan_for_apps(on), text::get(said));
    }

    /// WSA's developer mode (adb), switched without restarting Android (#7): WSA's own setting, applied
    /// to a running Android at once, and adb relayed by the background host from this PC only. WSA
    /// Settings' switch works side by side on the same setting.
    fn toggle_developer_mode(&self) {
        let sys = self.platform.system();
        let on = !sys.developer_mode();
        match host::set_developer_mode(sys, on) {
            Ok(_) if on => self.report(Level::Success, text::format(IDS_LOG_DEV_MODE_ON, &[&ADB_ADDRESS])),
            Ok(_) => self.report(Level::Success, text::get(IDS_LOG_DEV_MODE_OFF)),
            Err(e) => self.fail(&e),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Windows folders, the Start menu, key maps
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// A Windows folder for Android: the background host shares it at /sdcard/PC/<its name> while WSA
    /// runs.
    fn add_windows_folder(&self) {
        let Some(folder) = self.pick_folder(IDS_WINDOWS_FOLDER_PICK, None) else {
            return;
        };
        let sys = self.platform.system();
        let folder = folder.display().to_string();
        if let Err(e) = host::add_windows_folder(sys, &folder) {
            return self.log(Level::Error, text::render(&e));
        }
        let shares = sys.windows_shares();
        let share = shares.iter().find(|(_, path)| path.eq_ignore_ascii_case(&folder));
        let place = share.map_or_else(|| "/sdcard/PC".to_owned(), |(name, _)| format!("/sdcard/PC/{name}"));
        self.log(
            Level::Success,
            text::format(IDS_LOG_WINDOWS_FOLDER_ADDED, &[&folder, &place]),
        );
    }

    fn remove_windows_folder(&self, id: u32) {
        let folder = {
            let folders = self.folder_items.borrow();
            folders.get((id - WINDOWS_FOLDER_FIRST) as usize).cloned()
        };
        let Some(folder) = folder else { return };
        match host::remove_windows_folder(self.platform.system(), &folder) {
            Ok(()) => self.log(Level::Success, text::format(IDS_LOG_WINDOWS_FOLDER_REMOVED, &[&folder])),
            Err(e) => self.log(Level::Error, text::render(&e)),
        }
    }

    /// Android > Start menu folder for Android apps (#53): a name, or "No folder" when there is one.
    fn edit_apps_folder(&self) {
        let current = host::apps_folder(self.store());
        let spec = DialogSpec {
            heading: text::get(IDS_APPS_FOLDER_HEADING),
            message: text::get(IDS_APPS_FOLDER_TEXT),
            fields: vec![DialogField {
                label: text::get(IDS_APPS_FOLDER_FIELD),
                value: if current.is_empty() {
                    PRODUCT.to_owned()
                } else {
                    current.clone()
                },
                cue: PRODUCT.to_owned(),
                ..DialogField::default()
            }],
            extra: if current.is_empty() {
                String::new()
            } else {
                text::get(IDS_APPS_FOLDER_NONE)
            },
            validate: Some(Box::new(|values| {
                let good = wsa_core::traces::is_apps_folder_name(values[0].trim());
                (!good).then(|| text::get(IDS_APPS_FOLDER_BAD))
            })),
            ..DialogSpec::default()
        };
        let result = dialogs::run(self.hwnd.get(), spec);
        let name = match result.choice {
            Choice::Cancel => return,
            Choice::Extra => "",
            Choice::Ok => result.values.first().map_or("", |v| v.trim()),
        };
        if let Err(e) = host::set_apps_folder(self.platform.system(), name) {
            return self.log(Level::Error, text::render(&e));
        }
        let said = if name.is_empty() {
            text::get(IDS_LOG_APPS_FOLDER_OFF)
        } else {
            text::format(IDS_LOG_APPS_FOLDER_ON, &[&name])
        };
        self.log(Level::Info, said);
    }

    /// A key map from someone else (or a backup): checked like the host reads it, then saved under its
    /// game's package, where the host takes it the next time the game comes to the front.
    fn import_key_map(&self) {
        use wsa_keymap::profile::{load_profile, parse_profile, save_profile};
        let filter = [(text::get(IDS_KEYMAP_FILTER), "*.json".to_owned())];
        let title = text::get(IDS_KEYMAP_IMPORT_TITLE);
        let Some(file) = pick(self.hwnd.get(), Pick::File, &title, &filter, None).pop() else {
            return;
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let profile = match read_key_map(&file).and_then(|text| parse_profile(&text)) {
            Ok(profile) => profile,
            Err(e) => {
                return self.log(Level::Error, text::format(IDS_LOG_KEYMAP_BAD, &[&name, &e]));
            }
        };
        let question = text::format(IDS_KEYMAP_REPLACE_TEXT, &[&profile.package]);
        if load_profile(&profile.package).is_ok()
            && !self.confirm(IDS_KEYMAP_REPLACE_HEADING, &question, IDS_KEYMAP_REPLACE_OK, false)
        {
            return;
        }
        match save_profile(&profile) {
            Ok(()) => self.log(
                Level::Success,
                text::format(IDS_LOG_KEYMAP_IMPORTED, &[&profile.package]),
            ),
            Err(e) => self.log(Level::Error, e),
        }
    }
}

fn read_key_map(file: &Path) -> std::result::Result<Vec<u8>, String> {
    let mut text = Vec::new();
    let read = std::fs::File::open(file).and_then(|f| f.take(KEY_MAP_LIMIT).read_to_end(&mut text));
    match read {
        Ok(_) => Ok(text),
        Err(e) => {
            let code = e.raw_os_error().unwrap_or_default().cast_unsigned();
            let what = Message::Plain(file.display().to_string());
            Err(text::render(&Message::error(what, code)))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The source, the folder, the language, the theme, help
// ---------------------------------------------------------------------------------------------

/// A manifest is read over HTTPS, or from this PC.
pub fn source_url_error(url: &str) -> Option<String> {
    let from = ["https://", "http://localhost/", "http://127.0.0.1/"];
    let good = from
        .iter()
        .any(|f| url.strip_prefix(f).is_some_and(|rest| !rest.is_empty()));
    (!good).then(|| text::get(IDS_CUSTOM_INVALID))
}

/// Where the release goes when the user picks `chosen`: a new, empty folder for it inside, unless the
/// folder is empty or already holds one.
pub fn install_folder(chosen: &Path) -> PathBuf {
    let empty = std::fs::read_dir(chosen).is_ok_and(|mut entries| entries.next().is_none());
    if empty || chosen.join(STATE_FILE).exists() {
        chosen.to_owned()
    } else {
        chosen.join(INSTALL_FOLDER)
    }
}

impl MainWindow {
    fn set_source(&self, key: &str) {
        let _ = self.store().write("Source", key);
        self.show_source();
        let source = model::source_text(self.store());
        self.log(Level::Info, text::format(IDS_LOG_SOURCE, &[&source]));
        self.refresh(false);
    }

    fn edit_custom_source(&self) {
        let spec = DialogSpec {
            heading: text::get(IDS_CUSTOM_HEADING),
            message: text::get(IDS_CUSTOM_MESSAGE),
            fields: vec![DialogField {
                label: text::get(IDS_CUSTOM_FIELD),
                value: self.store().read("CustomManifest", ""),
                cue: "https://example.org/wsa/manifest.json".to_owned(),
                ..DialogField::default()
            }],
            width: 560,
            validate: Some(Box::new(|values| source_url_error(&values[0]))),
            ..DialogSpec::default()
        };
        let result = dialogs::run(self.hwnd.get(), spec);
        if result.choice == Choice::Ok
            && let Some(url) = result.values.first()
        {
            let _ = self.store().write("CustomManifest", url);
            self.set_source("custom");
        }
    }

    fn change_folder(&self) {
        let now = self.model.borrow().folder.clone();
        let start = if now.exists() { Some(&*now) } else { now.parent() };
        let Some(chosen) = self.pick_folder(IDS_FOLDER_PICK, start) else {
            return;
        };
        self.use_folder(install_folder(&chosen));
    }

    /// Installs into `folder` from now on.
    pub fn use_folder(&self, folder: PathBuf) {
        let _ = self.store().write("InstallFolder", &folder.to_string_lossy());
        {
            let mut m = self.model.borrow_mut();
            m.folder = folder;
            m.update_plan();
        }
        self.show_plan();
        if self.refreshing.get() || self.busy() {
            return self.update_controls(); // what comes to an end now says how things are
        }
        self.status_from_plan();
        self.update_controls();
        self.access.children_changed(0);
    }

    fn set_language(&self, command: u32) {
        let code = if command == LANGUAGE_AUTO {
            "auto".to_owned()
        } else {
            let languages = self.languages.borrow();
            let Some(l) = languages.get((command - LANGUAGE_FIRST) as usize) else {
                return;
            };
            l.code.clone()
        };
        // A language whose file has gone leaves the window in English: shown as such.
        text::use_language(&code, !self.forget_settings.get());
        self.apply_language();
        let name = language_name(&self.languages.borrow(), &text::current());
        self.log(Level::Info, text::format(IDS_LANGUAGE_CHANGED, &[&name]));
    }

    fn set_theme(&self, mode: ThemeMode) {
        theme::set_theme_mode(mode);
        self.apply_theme();
    }

    /// The command line is English, so is its help; Copy takes it as the console shows it.
    fn show_command_line_help(&self) {
        let folder = wsa_core::paths::default_folder().display().to_string();
        let plain = help_text(100, false, &folder);
        let entry = |row: wsa_cli::help::HelpRow| match row.kind {
            HelpKind::Title => HelpEntry::Title(row.text),
            HelpKind::Heading => HelpEntry::Heading(row.text),
            HelpKind::Text => HelpEntry::Text(row.text),
            HelpKind::Command => HelpEntry::Term {
                term: row.command,
                text: row.text,
            },
        };
        let spec = DialogSpec {
            heading: text::get(IDS_CLI_HEADING),
            message: text::format(IDS_HELP_MESSAGE, &[&EXE_NAME]),
            monospace: plain.clone(),
            help: help_rows(&folder).into_iter().map(entry).collect(),
            ok: text::get(IDS_CLOSE),
            cancel_button: false,
            extra: text::get(IDS_COPY),
            width: 720,
            ..DialogSpec::default()
        };
        if dialogs::run(self.hwnd.get(), spec).choice == Choice::Extra {
            sys::copy_to_clipboard(self.hwnd.get(), &plain);
        }
    }
}
