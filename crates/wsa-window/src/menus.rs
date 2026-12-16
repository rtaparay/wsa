// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The menu bar, the context menus and the keyboard's shortcuts: port of
//! `legacy/src/gui/MainWindowMenus.cpp`. What is possible and what is checked is
//! [`crate::model`]'s to say; every popup is updated as it opens.
use crate::ids::*;
use crate::model;
use crate::window::MainWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_F1, VK_F5};
use windows::Win32::UI::WindowsAndMessaging::{ACCEL_VIRT_FLAGS, FCONTROL, FSHIFT, HMENU};
use wsa_bridges::folders::WINDOWS_FOLDERS_SETTING;
use wsa_gui::gdi::Accelerators;
use wsa_gui::menus::{ItemOptions, ItemState, MenuBar, update_items};
use wsa_gui::{text, theme};
use wsa_lang::LanguageInfo;
use wsa_lang::ids::*;

/// The menus the window opens or fills itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Menus {
    /// Also under the source's button.
    pub source: HMENU,
    /// The log's context menu.
    pub log: HMENU,
    /// An app in the apps panel: its "More" button, a right click, Shift+F10.
    pub app: HMENU,
    /// Android > Windows folders in Android: filled as it opens.
    pub folders: HMENU,
}

/// The rows of the language menu's columns, at most.
const LANGUAGE_ROWS: usize = 12;
const RADIO: ItemOptions = ItemOptions {
    radio: true,
    column: false,
};

/// The shortcuts. Esc is the dialog keyboard's (`IDCANCEL`).
pub fn accelerators() -> Option<Accelerators> {
    const NONE: ACCEL_VIRT_FLAGS = ACCEL_VIRT_FLAGS(0);
    let letter = |c: u8| u16::from(c);
    let keys = [
        (FCONTROL, letter(b'I'), INSTALL),
        (NONE, VK_F5.0, CHECK),
        (FCONTROL, letter(b'R'), LAUNCH),
        (FCONTROL | FSHIFT, letter(b'R'), STOP_WSA),
        (FCONTROL, letter(b'O'), INSTALL_APK),
        (FCONTROL, letter(b'P'), APPS),
        (FCONTROL, letter(b'Q'), EXIT),
        (FCONTROL, letter(b'E'), SOURCE_CUSTOM),
        (FCONTROL, letter(b'L'), VIEW_LOG),
        (FCONTROL, letter(b'U'), USB_DEVICES),
        (FCONTROL, letter(b'B'), BT_START),
        (NONE, VK_F1.0, HELP_CLI),
    ];
    #[allow(clippy::cast_possible_truncation)] // commands are below 65536
    Accelerators::new(&keys.map(|(modifiers, key, command)| (modifiers, key, command as u16)))
}

/// Adds items to one menu.
struct Adder<'a>(&'a MenuBar, HMENU);

impl Adder<'_> {
    fn item(&self, id: u32, text: u32) -> &Self {
        self.key(id, text, "")
    }
    fn key(&self, id: u32, text: u32, shortcut: &str) -> &Self {
        self.0
            .add_item(self.1, id, &text::get(text), shortcut, ItemOptions::default());
        self
    }
    fn radio(&self, id: u32, text: u32) -> &Self {
        self.0.add_item(self.1, id, &text::get(text), "", RADIO);
        self
    }
    fn line(&self) -> &Self {
        self.0.add_separator(self.1);
        self
    }
    fn submenu(&self, text: u32) -> Self {
        self.named_submenu(&text::get(text))
    }
    fn named_submenu(&self, name: &str) -> Self {
        Self(self.0, self.0.add_submenu(self.1, name))
    }
}

/// Builds every menu; the languages go into `languages` by command.
#[allow(clippy::too_many_lines)] // the menus, one after the other
fn build(bar: &MenuBar, languages: &[LanguageInfo]) -> Menus {
    let menu = |text| Adder(bar, bar.add_menu(&text::get(text)));
    let mut menus = Menus::default();

    let file = menu(IDS_MENU_FILE);
    file.key(INSTALL, IDS_MI_INSTALL, "Ctrl+I")
        .key(CANCEL, IDS_CANCEL, "Esc")
        .key(CHECK, IDS_MI_CHECK, "F5")
        .line()
        .key(LAUNCH, IDS_MI_LAUNCH, "Ctrl+R")
        .key(STOP_WSA, IDS_MI_STOP_WSA, "Ctrl+Shift+R")
        .key(INSTALL_APK, IDS_MI_INSTALL_APK, "Ctrl+O")
        .item(OPEN_FOLDER, IDS_MI_OPEN_FOLDER)
        .item(CHANGE_FOLDER, IDS_MI_CHANGE_FOLDER)
        .line()
        .item(BACKUP, IDS_MI_BACKUP)
        .item(RESTORE, IDS_MI_RESTORE)
        .item(DISCARD_PREVIOUS, IDS_MI_DISCARD_PREVIOUS)
        .line()
        .item(UNINSTALL, IDS_MI_UNINSTALL)
        .line()
        .key(EXIT, IDS_MI_EXIT, "Ctrl+Q");

    let source = menu(IDS_MENU_SOURCE);
    menus.source = source.1;
    source
        .radio(SOURCE_GITHUB, IDS_MI_SRC_GITHUB)
        .radio(SOURCE_MIRROR, IDS_MI_SRC_MIRROR)
        .radio(SOURCE_LOCAL, IDS_MI_SRC_LOCAL);
    bar.add_item(source.1, SOURCE_CUSTOM, &text::get(IDS_MI_SRC_CUSTOM), "Ctrl+E", RADIO);
    source.line().item(RELEASES, IDS_MI_RELEASES);

    menu(IDS_MENU_BLUETOOTH)
        .key(BT_START, IDS_MI_BT_START, "Ctrl+B")
        .item(BT_STOP, IDS_MI_BT_STOP)
        .line()
        .item(BT_AUTOSTART, IDS_MI_BT_AUTOSTART)
        .line()
        .item(BT_LOG, IDS_MI_BT_LOG);

    // Android: what is opened most often, then one submenu per subject.
    let android = menu(IDS_MENU_ANDROID);
    android
        .item(ANDROID_SETTINGS, IDS_MI_ANDROID_SETTINGS)
        .item(ANDROID_FILES, IDS_MI_ANDROID_FILES);
    let usb = format!("{}\u{2026}", text::get(IDS_USB_TITLE));
    bar.add_item(android.1, USB_DEVICES, &usb, "Ctrl+U", ItemOptions::default());
    android.line();
    android
        .submenu(IDS_SYS_GOOGLE) // a product name, the same in every language
        .item(REGISTER, IDS_TRAY_REGISTER)
        .item(REFRESH_GOOGLE_PLAY, IDS_MI_REFRESH_GOOGLE_PLAY);

    let files = android.submenu(IDS_MI_GROUP_FILES);
    files
        .item(SHARE_FOLDERS, IDS_MI_SHARE_FOLDERS)
        .item(OPEN_SHARED_FOLDER, IDS_MI_OPEN_SHARED)
        .line()
        .item(WINDOWS_DRIVES, IDS_MI_WINDOWS_DRIVES);
    let folders = files.submenu(IDS_MI_WINDOWS_FOLDERS);
    menus.folders = folders.1;
    folders.item(WINDOWS_FOLDER_ADD, IDS_MI_WINDOWS_FOLDER_ADD); // the folders go above it as it opens
    files.line().item(ANDROID_DRIVE, IDS_MI_ANDROID_DRIVE);

    android
        .submenu(IDS_MI_GROUP_WINDOWS)
        .item(APPS_IN_WINDOWS, IDS_MI_APPS_IN_WINDOWS)
        .item(APPS_FOLDER, IDS_MI_APPS_FOLDER)
        .line()
        .item(ANDROID_PROXY, IDS_MI_ANDROID_PROXY);
    android.line();

    let performance = android.submenu(IDS_MI_GROUP_PERFORMANCE);
    let memory = performance.submenu(IDS_MI_MEMORY);
    memory.radio(MEMORY_DEFAULT, IDS_MI_MEMORY_DEFAULT);
    for (command, gb) in MEMORY_SIZES {
        bar.add_item(memory.1, command, &text::format(IDS_MI_MEMORY_GB, &[&gb]), "", RADIO);
    }
    performance
        .line()
        .item(GLES31, IDS_MI_GLES31) // built on the app's own host graphics libraries
        .item(VULKAN_APPS, IDS_MI_VULKAN_APPS);

    android
        .submenu(IDS_MI_KEYMAPPER)
        .item(KEYMAPPER, IDS_MI_KEYMAPPER_ON)
        .item(KEYMAPPER_HELP, IDS_MI_KEYMAPPER_HELP)
        .line()
        .item(KEYMAP_IMPORT, IDS_MI_KEYMAP_IMPORT)
        .item(KEYMAP_FOLDER, IDS_MI_KEYMAP_FOLDER);
    android
        .submenu(IDS_MI_GROUP_BACKGROUND)
        .item(KEEP_RUNNING, IDS_MI_KEEP_RUNNING)
        .item(STOP_WITH_LAST_WINDOW, IDS_MI_STOP_WITH_LAST_WINDOW)
        .line()
        .item(TRAY, IDS_MI_TRAY);
    android.line();
    android
        .submenu(IDS_MI_GROUP_HARDWARE)
        .item(BT_TOGGLE, IDS_SYS_BLUETOOTH)
        .item(NFC, IDS_MI_NFC);

    let root = android.submenu(IDS_MI_GROUP_SECURITY);
    root.item(ELEVATION, IDS_MI_ELEVATION)
        .item(ELEVATION_SU, IDS_MI_ELEVATION_SU)
        .item(ELEVATION_MAGISK, IDS_MI_ELEVATION_MAGISK)
        .item(ELEVATION_KERNELSU, IDS_MI_ELEVATION_KERNELSU)
        .line()
        .item(SCREEN_LOCK, IDS_MI_SCREEN_LOCK);
    root.submenu(IDS_MI_HELLO_REMEMBER)
        .radio(HELLO_REMEMBER_OFF, IDS_MI_HELLO_REMEMBER_OFF)
        .radio(HELLO_REMEMBER_5, IDS_MI_HELLO_REMEMBER_5)
        .radio(HELLO_REMEMBER_30, IDS_MI_HELLO_REMEMBER_30)
        .radio(HELLO_REMEMBER_LOCK, IDS_MI_HELLO_REMEMBER_LOCK);
    android
        .submenu(IDS_MI_GROUP_DEVELOPER)
        .item(DEVELOPER_MODE, IDS_MI_DEV_MODE)
        .item(COPY_ADB, IDS_MI_COPY_ADB);

    let view = menu(IDS_MENU_VIEW);
    view.key(APPS, IDS_MI_APPS, "Ctrl+P")
        .line()
        .key(VIEW_LOG, IDS_MI_LOG, "Ctrl+L")
        .item(COPY_LOG, IDS_MI_COPY_LOG)
        .item(CLEAR_LOG, IDS_MI_CLEAR_LOG)
        .line();
    view.submenu(IDS_MI_THEME)
        .radio(THEME_AUTO, IDS_MI_THEME_AUTO)
        .radio(THEME_LIGHT, IDS_MI_THEME_LIGHT)
        .radio(THEME_DARK, IDS_MI_THEME_DARK);
    language_menu(bar, view.submenu(IDS_MI_LANGUAGE).1, languages);

    menu(IDS_MENU_HELP)
        .item(UPDATE_APP, IDS_MI_UPDATE_APP)
        .item(UPDATE_CHECK, IDS_MI_UPDATE_CHECK)
        .line()
        .key(HELP_CLI, IDS_MI_HELP_CLI, "F1")
        .item(ABOUT, IDS_MI_ABOUT);

    let log = Adder(bar, bar.create_popup());
    menus.log = log.1;
    log.key(COPY_LOG, IDS_MI_COPY_LOG, "Ctrl+C")
        .item(CLEAR_LOG, IDS_MI_CLEAR_LOG);

    let app = Adder(bar, bar.create_popup());
    menus.app = app.1;
    app.key(APP_LAUNCH, IDS_MI_APP_LAUNCH, "Enter")
        .item(APP_FOR_LAUNCH, IDS_MI_APP_FOR_LAUNCH)
        .item(APP_STORE, IDS_MI_APP_STORE)
        .item(APP_SHORTCUT, IDS_MI_APP_SHORTCUT)
        .item(APP_COPY, IDS_MI_APP_COPY)
        .line()
        .item(APP_CLEAR, IDS_MI_APP_CLEAR)
        .key(APP_UNINSTALL, IDS_MI_APP_UNINSTALL, "Del")
        .line()
        .item(APPS_REFRESH, IDS_MI_APPS_REFRESH);
    menus
}

/// Follow Windows, or English (built in) / one of the language files, each named in itself and with
/// its coverage, so a half-done translation is visible. A long list is shared evenly among columns
/// laid out as a grid: every column starts with two rows - "Windows language" and a line in the first,
/// an empty row and a line in the others - so the languages stand row by row.
fn language_menu(bar: &MenuBar, menu: HMENU, languages: &[LanguageInfo]) {
    let columns = languages.len().div_ceil(LANGUAGE_ROWS).max(1);
    let rows = languages.len().div_ceil(columns).max(1);
    let windows = text::format(IDS_LANGUAGE_AUTO, &[&language_name(languages, &text::detect())]);
    bar.add_item(menu, LANGUAGE_AUTO, &windows, "", RADIO);
    bar.add_separator(menu);
    for (i, (command, l)) in (LANGUAGE_FIRST..=LANGUAGE_LAST).zip(languages).enumerate() {
        if i > 0 && i % rows == 0 {
            bar.add_blank(menu, true);
            bar.add_separator(menu);
        }
        let coverage = if l.code == "en" {
            String::new()
        } else {
            format!("{}%", l.coverage())
        };
        bar.add_item(menu, command, &l.name, &coverage, RADIO);
    }
}

/// A language's own name; its code when there is no such file.
pub fn language_name(languages: &[LanguageInfo], code: &str) -> String {
    let found = languages.iter().find(|l| l.code == code);
    found.map_or_else(|| code.to_owned(), |l| l.name.clone())
}

impl MainWindow {
    /// Makes the menus, again after a switch of the language or the theme.
    pub fn build_menus(&self) {
        let mut languages = text::available();
        languages.truncate((LANGUAGE_LAST - LANGUAGE_FIRST + 1) as usize);
        self.menu.reset();
        self.menus.set(build(&self.menu, &languages));
        self.languages.replace(languages);
    }

    /// `WM_INITMENUPOPUP`: the enabled and checked state of every item, from the same rules as the
    /// buttons.
    pub fn on_menu_opens(&self, menu: HMENU) {
        if menu == self.menus.get().folders {
            self.fill_windows_folders();
        }
        let (automatic, language) = (text::automatic(), text::current());
        let theme = theme::theme_mode();
        update_items(menu, |id| ItemState {
            enabled: self.can(id),
            checked: match id {
                LANGUAGE_AUTO => Some(automatic),
                LANGUAGE_FIRST..=LANGUAGE_LAST => {
                    let languages = self.languages.borrow();
                    let of_item = languages.get((id - LANGUAGE_FIRST) as usize);
                    Some(!automatic && of_item.is_some_and(|l| l.code == language))
                }
                VIEW_LOG => Some(self.log_visible.get()),
                APPS => Some(self.apps.is_open()),
                APP_FOR_LAUNCH => Some(self.apps.selected_is_launch_button_app()),
                _ => model::checked(id, &self.model.borrow(), &*self.platform, theme),
            },
        });
    }

    /// Android > Windows folders in Android: the folders added, each with the place it has in Android,
    /// then "Add a folder". A click on a folder removes it.
    fn fill_windows_folders(&self) {
        let menu = self.menus.get().folders;
        self.menu.clear(menu);
        let mut folders = self.store().read_list(WINDOWS_FOLDERS_SETTING);
        folders.truncate((WINDOWS_FOLDER_LAST - WINDOWS_FOLDER_FIRST + 1) as usize);
        let shares = self.platform.system().windows_shares();
        for (command, folder) in (WINDOWS_FOLDER_FIRST..).zip(&folders) {
            let share = shares.iter().find(|(_, path)| path.eq_ignore_ascii_case(folder));
            let place = share.map(|(name, _)| format!("PC/{name}")).unwrap_or_default();
            self.menu
                .add_item(menu, command, folder, &place, ItemOptions::default());
        }
        let adder = Adder(&self.menu, menu);
        if !folders.is_empty() {
            adder.line();
        }
        adder.item(WINDOWS_FOLDER_ADD, IDS_MI_WINDOWS_FOLDER_ADD);
        self.folder_items.replace(folders);
    }
}
