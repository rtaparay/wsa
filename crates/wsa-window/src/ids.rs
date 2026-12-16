// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The window's commands and measures: `legacy/src/gui/MainWindowDetail.h`.
use wsa_dialogs::apps_panel::AppAction;

/// Commands numbered one after the other from `$first`.
macro_rules! commands {
    ($first:literal: $($name:ident)+) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Order { $($name),+ }
        $(pub const $name: u32 = $first + Order::$name as u32;)+
    };
}

commands! { 1000:
    INSTALL CANCEL LAUNCH CHECK OPEN_FOLDER CHANGE_FOLDER EXIT
    // The button that opens the Source menu, and that menu.
    SOURCE_MENU SOURCE_LOCAL SOURCE_MIRROR SOURCE_GITHUB SOURCE_CUSTOM RELEASES
    VIEW_LOG COPY_LOG CLEAR_LOG EXPAND HELP_CLI ABOUT UNINSTALL
    BT_START BT_STOP BT_TOGGLE BT_AUTOSTART BT_LOG
    STOP_WSA ELEVATION ELEVATION_SU TRAY NFC
    HELLO_REMEMBER_OFF HELLO_REMEMBER_5 HELLO_REMEMBER_30 HELLO_REMEMBER_LOCK
    ANDROID_SETTINGS ANDROID_FILES
    // Google Play: the Android menu, and REGISTER's button in the "This PC" card.
    REGISTER REFRESH_GOOGLE_PLAY
    // The "Support" button on the menu bar's line.
    SUPPORT
    // Help > Update WSA-Rust, and its button left of "Support" while a newer one is out.
    UPDATE_APP UPDATE_CHECK
    ELEVATION_MAGISK ELEVATION_KERNELSU
    // WSA's "Share user folders" (/sdcard/Windows).
    SHARE_FOLDERS
    INSTALL_APK OPEN_SHARED_FOLDER DEVELOPER_MODE COPY_ADB
    MEMORY_DEFAULT MEMORY_4 MEMORY_6 MEMORY_8 MEMORY_12 MEMORY_16
    BACKUP RESTORE DISCARD_PREVIOUS
    GLES31 VULKAN_APPS
    THEME_AUTO THEME_LIGHT THEME_DARK
    // View > Android apps and the "Apps" button; then the context menu of an app in the panel.
    APPS APP_LAUNCH APP_UNINSTALL APP_CLEAR APP_STORE APP_SHORTCUT APP_COPY APP_FOR_LAUNCH APPS_REFRESH
    STOP_WITH_LAST_WINDOW KEEP_RUNNING
    KEYMAPPER KEYMAPPER_HELP KEYMAP_IMPORT KEYMAP_FOLDER
    APPS_IN_WINDOWS APPS_FOLDER ANDROID_DRIVE WINDOWS_DRIVES WINDOWS_FOLDER_ADD ANDROID_PROXY
    USB_DEVICES SCREEN_LOCK
}

/// View > Language: automatic, then one command per available language.
pub const LANGUAGE_AUTO: u32 = 1100;
pub const LANGUAGE_FIRST: u32 = 1101;
pub const LANGUAGE_LAST: u32 = 1199;
/// Android > Windows folders in Android: one command per folder shared (a click removes it).
pub const WINDOWS_FOLDER_FIRST: u32 = 1200;
pub const WINDOWS_FOLDER_LAST: u32 = 1263;
const _: () = assert!(SCREEN_LOCK < LANGUAGE_AUTO);

/// The log's and the apps panel's control ids.
pub const LOG: u32 = 2001;
pub const APPS_PANEL: u32 = 2002;

/// Android > Memory for Android: the sizes offered, in GB.
pub const MEMORY_SIZES: [(u32, u64); 5] = [
    (MEMORY_4, 4),
    (MEMORY_6, 6),
    (MEMORY_8, 8),
    (MEMORY_12, 12),
    (MEMORY_16, 16),
];

/// The memory a size command stands for, in bytes.
#[must_use]
pub fn memory_of(command: u32) -> Option<u64> {
    let found = MEMORY_SIZES.iter().find(|(c, _)| *c == command);
    found.map(|(_, gb)| gb << 30)
}

/// What the commands of the apps panel's context menu do there.
const APP_ACTIONS: [(u32, AppAction); 8] = [
    (APP_LAUNCH, AppAction::Launch),
    (APP_UNINSTALL, AppAction::Uninstall),
    (APP_CLEAR, AppAction::ClearData),
    (APP_STORE, AppAction::Store),
    (APP_SHORTCUT, AppAction::Shortcut),
    (APP_COPY, AppAction::CopyName),
    (APP_FOR_LAUNCH, AppAction::ForLaunch),
    (APPS_REFRESH, AppAction::Refresh),
];

#[must_use]
pub fn app_action(command: u32) -> Option<AppAction> {
    let found = APP_ACTIONS.iter().find(|(c, _)| *c == command);
    found.map(|(_, action)| *action)
}

// Layout, in DIP (scaled with the window's DPI).
pub const MARGIN: f32 = 12.0;
pub const PAD: f32 = 14.0;
pub const BUTTON_W: f32 = 120.0;
pub const BUTTON_H: f32 = 30.0;
pub const ROW_H: f32 = 26.0;
pub const GAP: f32 = 8.0;
/// The apps panel beside the cards: this share of the window's width, within these bounds.
pub const APPS_SHARE: f32 = 0.31;
pub const APPS_MIN_W: f32 = 320.0;
pub const APPS_MAX_W: f32 = 440.0;
pub const BAR_H: f32 = 28.0;
pub const LOG_H: f32 = 180.0;
/// The log's height in the smallest window that shows it.
pub const LOG_MIN_H: f32 = 110.0;
pub const RADIUS: f32 = 8.0;
// Inside the cards.
pub const TITLE_H: f32 = 30.0;
pub const META_H: f32 = 20.0;
pub const HEADER_H: f32 = 22.0;
pub const SYSTEM_ROW_H: f32 = 40.0;
pub const COMPONENT_ROW_H: f32 = 24.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_apart() {
        assert_eq!((INSTALL, CANCEL), (1000, 1001));
        assert_eq!(memory_of(MEMORY_12), Some(12 << 30));
        assert_eq!(memory_of(MEMORY_DEFAULT), None);
        assert_eq!(app_action(APP_COPY), Some(AppAction::CopyName));
        assert_eq!(app_action(APPS), None);
    }
}
