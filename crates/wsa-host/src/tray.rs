// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The background host's icon in the notification area (port of `legacy/src/host/Tray.{h,cpp}`):
//! the state at a glance (Android, Bluetooth, root), quick switches, and a notification whenever an
//! Android app was granted root - so every grant stays visible after the fact. A newer WSA-Rust or
//! Android release puts a small dot on the icon (no notification). Its own thread and a hidden
//! window; it reacts to the host's change notices and never polls. The host runs elevated: the
//! icon's callback message and "TaskbarCreated" (Explorer restarted) are let through the message
//! filter explicitly.
//!
//! Faults of the C++ fixed here:
//! - an icon turned off before its thread had made its window was never told to go: the host hung
//!   waiting for that thread;
//! - at logon, Explorer may be too busy to take the icon (`NIM_ADD` times out): the icon never
//!   appeared. The icon is offered again for a minute;
//! - a "microphone blocked" notification or the offer to register with Google Play counted as
//!   shown when there was no icon to show it;
//! - the menu opened from the keyboard appeared at the mouse, wherever that was;
//! - a second "Root for apps" question could be opened over the first.
//!
//! Notices wait in a queue of this process, not as pointers in window messages, which any elevated
//! process could post.
#![allow(unsafe_code)]

mod dot;

use crate::host::HostOptions;
use crate::log;
use crate::names::{MAIN_WINDOW_CLASS, TRAY_CLASS};
use crate::settings::HostSettings;
use crate::sys::{self, Event};
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, GetDC,
    GetDIBits, GetObjectW, ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos, GetIconInfo,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, HMENU, ICONINFO, IDYES, IMAGE_ICON, IsIconic, KillTimer,
    LR_DEFAULTCOLOR, LoadImageW, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_RESTORE, SetForegroundWindow, SetMenuDefaultItem, SetTimer,
    SetWindowLongPtrW, ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NCCREATE, WM_NULL, WM_TIMER, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use wsa_bridges::registration::Registration;
use wsa_core::config::PRODUCT;
use wsa_core::privacy::{self, Access, Device};
use wsa_core::{launch, update};
use wsa_lang::ids::*;
use wsa_win::wide::to_wide_z;

/// The icon's id for the shell (there is one per window).
const ICON_ID: u32 = 1;
/// `IDI_APP` of resources/resource.h: the app's icon.
const IDI_APP: usize = 1;
/// From Explorer: clicks on the icon.
const WM_ICON: u32 = WM_APP + 1;
/// From the host: the state changed.
const WM_REFRESH: u32 = WM_APP + 2;
/// From a bridge: a notification waits in [`NOTICES`].
const WM_NOTICE: u32 = WM_APP + 3;
/// From the registration helper: offer Google Play registration.
const WM_REGISTRATION: u32 = WM_APP + 4;
/// `NIN_SELECT | NINF_KEY`.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// The icon is offered to Explorer again after this, at most [`ADD_TRIES`] times.
const ADD_RETRY_MS: u32 = 2000;
const ADD_TRIES: u32 = 30;
const ADD_TIMER: usize = 1;

/// The one icon's window in this process, 0 without it.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Explorer has taken the icon.
static ADDED: AtomicBool = AtomicBool::new(false);
/// Titles and texts to show ([`WM_NOTICE`] for each).
static NOTICES: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

/// The menu's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Command {
    Open = 1,
    Update,
    AndroidSettings,
    AndroidFiles,
    Register,
    Bluetooth,
    Root,
    Su,
    StopWsa,
    KeepRunning,
    LastWindow,
    AndroidDrive,
    WindowsDrives,
    AndroidProxy,
    Log,
    Hide,
    Exit,
}

impl Command {
    const ALL: [Self; 17] = [
        Self::Open,
        Self::Update,
        Self::AndroidSettings,
        Self::AndroidFiles,
        Self::Register,
        Self::Bluetooth,
        Self::Root,
        Self::Su,
        Self::StopWsa,
        Self::KeepRunning,
        Self::LastWindow,
        Self::AndroidDrive,
        Self::WindowsDrives,
        Self::AndroidProxy,
        Self::Log,
        Self::Hide,
        Self::Exit,
    ];

    fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|c| *c as u32 == id)
    }
}

/// Posts a message without pointers to the icon's window; false without one.
fn post(message: u32) -> bool {
    let window = WINDOW.load(Ordering::SeqCst);
    // SAFETY: a window of this process (or one just gone: the post fails); no pointers.
    window != 0 && unsafe { PostMessageW(window as HWND, message, 0, 0) } != 0
}

pub(crate) fn post_refresh() {
    post(WM_REFRESH);
}

pub(crate) fn post_notice(title: &str, text: &str) {
    if WINDOW.load(Ordering::SeqCst) == 0 {
        return;
    }
    NOTICES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back((title.to_owned(), text.to_owned()));
    post(WM_NOTICE);
}

/// False too while the icon is not on the taskbar: Android then shows its own notification.
pub(crate) fn post_registration() -> bool {
    ADDED.load(Ordering::SeqCst) && post(WM_REGISTRATION)
}

/// The icon, shown from [`Tray::show`] until dropped.
#[derive(Debug)]
pub(crate) struct Tray {
    closing: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Tray {
    /// Shows the icon (its thread starts at once); "Stop the background services" sets `stop_host`.
    pub(crate) fn show(options: HostOptions, stop_host: Arc<Event>) -> Self {
        let closing = Arc::new(AtomicBool::new(false));
        let told = Arc::clone(&closing);
        let thread = std::thread::Builder::new()
            .name("host: icon".into())
            .spawn(move || run(options, stop_host, &told))
            .ok();
        Self { closing, thread }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // The thread looks at `closing` after it has made its window known: one of the two sees
        // the other.
        self.closing.store(true, Ordering::SeqCst);
        post(WM_CLOSE);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The icon's window; used only on its thread, also from inside a menu or message box it shows
/// (hence the cells).
struct Icon {
    hwnd: Cell<HWND>,
    options: HostOptions,
    stop_host: Arc<Event>,
    taskbar_created: Cell<u32>,
    /// The last notification offers Google Play registration.
    registration_shown: Cell<bool>,
    /// The last notification opens this page on a click (empty: none).
    click_page: Cell<&'static str>,
    /// The icon shows that an update is available.
    dot: Cell<bool>,
    tries: Cell<u32>,
    /// The question about root is on the screen.
    asking: Cell<bool>,
}

fn module() -> HINSTANCE {
    // SAFETY: null: this executable's module, which stays loaded.
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

fn run(options: HostOptions, stop_host: Arc<Event>, closing: &AtomicBool) {
    let class = to_wide_z(TRAY_CLASS);
    let title = to_wide_z(PRODUCT);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: module(),
        lpszClassName: class.as_ptr(),
        ..Default::default()
    };
    // SAFETY: a complete class description; a second icon in the same process finds it registered.
    unsafe { RegisterClassExW(&raw const wc) };
    let icon = Icon {
        hwnd: Cell::new(std::ptr::null_mut()),
        options,
        stop_host,
        taskbar_created: Cell::new(0),
        registration_shown: Cell::new(false),
        click_page: Cell::new(""),
        dot: Cell::new(false),
        tries: Cell::new(0),
        asking: Cell::new(false),
    };
    // A hidden top-level window (a message-only one would miss "TaskbarCreated", a broadcast).
    // SAFETY: the registered class; `icon` outlives the window, which is gone when this returns.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            module(),
            (&raw const icon).cast(),
        )
    };
    if hwnd.is_null() {
        log::line("host: no window for the notification icon");
        return;
    }
    // Elevated process, Explorer at medium integrity: let its messages for the icon through.
    let name = to_wide_z("TaskbarCreated");
    // SAFETY: a NUL-terminated name; our window.
    unsafe {
        icon.taskbar_created.set(RegisterWindowMessageW(name.as_ptr()));
        ChangeWindowMessageFilterEx(hwnd, WM_ICON, MSGFLT_ALLOW, std::ptr::null_mut());
        ChangeWindowMessageFilterEx(hwnd, icon.taskbar_created.get(), MSGFLT_ALLOW, std::ptr::null_mut());
    }
    WINDOW.store(hwnd as isize, Ordering::SeqCst);
    icon.add();
    if closing.load(Ordering::SeqCst) {
        post(WM_CLOSE);
    }
    let mut msg = MSG::default();
    // SAFETY: a valid message structure; every window of this thread.
    unsafe {
        while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    if WINDOW.load(Ordering::SeqCst) == hwnd as isize {
        // SAFETY: the loop failed with the window still there; `icon` must outlive it.
        unsafe { DestroyWindow(hwnd) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the window of `run`: WM_NCCREATE's lParam is the CREATESTRUCTW with the `Icon` given
    // to CreateWindowExW, kept in the window's user data from then on. It lives in `run` until the
    // window is gone and is only shared (its state is in cells).
    unsafe {
        if message == WM_NCCREATE {
            // The first message, before CreateWindowExW returns: the window is known from here on
            // (DefWindowProc must get it - with no window it fails the creation).
            let create = lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            let icon = (*create).lpCreateParams.cast::<Icon>();
            (*icon).hwnd.set(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, icon as isize);
        }
        let icon = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Icon;
        match icon.as_ref() {
            Some(icon) => icon.handle(message, wparam, lparam),
            None => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// A notification-area string: cut to the field with its NUL, not inside a character.
fn copy(field: &mut [u16], text: &str) {
    let mut at = 0;
    let mut unit = [0u16; 2];
    for c in text.chars() {
        let units = c.encode_utf16(&mut unit);
        if at + units.len() >= field.len() {
            break;
        }
        field[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
    field[at..].fill(0);
}

/// An icon handle destroyed on drop.
struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: an icon made for this process by `load_icon` or `with_dot`.
        unsafe { DestroyIcon(self.0) };
    }
}

/// The app's icon in the notification area's size. LoadIconMetric scales it well from a larger
/// picture; it is only in the common controls 6 of the app's manifest, so it is looked up.
fn load_icon() -> Option<OwnedIcon> {
    type LoadIconMetric = unsafe extern "system" fn(HINSTANCE, *const u16, i32, *mut HICON) -> i32;
    const LIM_SMALL: i32 = 0;
    let resource = IDI_APP as *const u16; // MAKEINTRESOURCEW
    let library = to_wide_z("comctl32.dll");
    let mut icon: HICON = std::ptr::null_mut();
    // SAFETY: a system library that stays loaded; the function has the signature of commctrl.h; a
    // resource id in place of a name; `icon` receives an icon this process owns.
    unsafe {
        let comctl = LoadLibraryExW(library.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if !comctl.is_null()
            && let Some(function) = GetProcAddress(comctl, c"LoadIconMetric".as_ptr().cast())
        {
            let load = std::mem::transmute::<unsafe extern "system" fn() -> isize, LoadIconMetric>(function);
            if load(module(), resource, LIM_SMALL, &raw mut icon) < 0 {
                icon = std::ptr::null_mut();
            }
        }
        if icon.is_null() {
            let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            icon = LoadImageW(module(), resource, IMAGE_ICON, w, h, LR_DEFAULTCOLOR);
        }
    }
    (!icon.is_null()).then_some(OwnedIcon(icon))
}

/// The icon with the dot; `None` when the icon has no 32-bit image (`WithDot`).
fn with_dot(base: &OwnedIcon) -> Option<OwnedIcon> {
    let mut info = ICONINFO::default();
    // SAFETY: a valid icon; `info` receives two bitmaps this process owns, deleted below.
    if unsafe { GetIconInfo(base.0, &raw mut info) } == 0 {
        return None;
    }
    let mut bitmap = BITMAP::default();
    // SAFETY: the color bitmap (null for a monochrome icon: refused first); `bitmap` has the size given.
    let sized = !info.hbmColor.is_null()
        && unsafe { GetObjectW(info.hbmColor, size_of::<BITMAP>() as i32, (&raw mut bitmap).cast()) } != 0
        && bitmap.bmBitsPixel == 32
        && bitmap.bmWidth > 0
        && bitmap.bmHeight > 0;
    let (w, h) = if sized {
        (bitmap.bmWidth, bitmap.bmHeight)
    } else {
        (0, 0)
    };
    let mut pixels = vec![0u32; w as usize * h as usize];
    let layout = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top row first
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut read = false;
    if sized {
        let mut wanted = layout;
        // SAFETY: the screen's device context, released again; `pixels` holds `h` rows of `w`
        // 32-bit pixels, the layout asked for.
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            read = GetDIBits(
                dc,
                info.hbmColor,
                0,
                h as u32,
                pixels.as_mut_ptr().cast(),
                &raw mut wanted,
                DIB_RGB_COLORS,
            ) == h;
            ReleaseDC(std::ptr::null_mut(), dc);
        }
    }
    for bitmap in [info.hbmColor, info.hbmMask] {
        if !bitmap.is_null() {
            // SAFETY: a bitmap GetIconInfo made for this process, not used after.
            unsafe { DeleteObject(bitmap) };
        }
    }
    if !read {
        return None;
    }
    dot::paint(&mut pixels, w as usize, h as usize);
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut icon: HICON = std::ptr::null_mut();
    // SAFETY: the DIB section has `h` rows of `w` 32-bit pixels, as many as `pixels`, written
    // before the bitmap is used; both bitmaps are deleted after CreateIconIndirect copied them.
    unsafe {
        let color = CreateDIBSection(
            std::ptr::null_mut(),
            &raw const layout,
            DIB_RGB_COLORS,
            &raw mut bits,
            std::ptr::null_mut(),
            0,
        );
        // The mask's bits are not set by CreateBitmap without data: an opaque one is given (the
        // color's alpha decides). Rows are WORD-aligned.
        let opaque = vec![0u16; (w as usize).div_ceil(16) * h as usize];
        let mask = CreateBitmap(w, h, 1, 1, opaque.as_ptr().cast());
        if !color.is_null() && !mask.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len());
            let dotted = ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            icon = CreateIconIndirect(&raw const dotted);
        }
        for bitmap in [color, mask] {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
        }
    }
    (!icon.is_null()).then_some(OwnedIcon(icon))
}

impl Icon {
    fn data(&self, flags: u32) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd.get(),
            uID: ICON_ID,
            uFlags: flags,
            ..Default::default()
        }
    }

    fn notify(message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> bool {
        // SAFETY: a complete structure of the size it says.
        unsafe { Shell_NotifyIconW(message, &raw const *data) != 0 }
    }

    fn text(&self, id: u32) -> String {
        self.options.catalog.get(id).into_owned()
    }

    fn format(&self, id: u32, value: &str) -> String {
        self.options.catalog.format(id, &[&value])
    }

    fn handle(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if message == self.taskbar_created.get() && message != 0 {
            self.tries.set(0);
            self.add(); // Explorer restarted: the icon is gone
            return 0;
        }
        match message {
            WM_ICON => match lparam as u32 & 0xFFFF {
                NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONDBLCLK => self.command(Command::Open),
                WM_CONTEXTMENU => self.show_menu(),
                NIN_BALLOONUSERCLICK => {
                    if self.registration_shown.get() {
                        self.command(Command::Register);
                    } else if !self.click_page.get().is_empty() {
                        wsa_win::browser::open_in_browser(self.click_page.get());
                    }
                }
                _ => {}
            },
            WM_REFRESH => self.refresh(),
            WM_NOTICE => {
                let notices = std::mem::take(&mut *NOTICES.lock().unwrap_or_else(PoisonError::into_inner));
                for (title, text) in notices {
                    self.balloon(&title, &text);
                    self.registration_shown.set(false);
                    self.click_page.set("");
                }
            }
            WM_REGISTRATION => {
                self.balloon(&self.text(IDS_TRAY_REGISTER_TITLE), &self.text(IDS_TRAY_REGISTER_TEXT));
                self.registration_shown.set(true); // a click on it registers
                self.click_page.set("");
            }
            WM_TIMER if wparam == ADD_TIMER => {
                // SAFETY: our window's timer.
                unsafe { KillTimer(self.hwnd.get(), ADD_TIMER) };
                if !ADDED.load(Ordering::SeqCst) {
                    self.add();
                }
            }
            WM_COMMAND => {
                if let Some(command) = Command::from_id(wparam as u32 & 0xFFFF) {
                    self.command(command);
                }
            }
            WM_CLOSE => {
                // SAFETY: our window, on its thread.
                unsafe { DestroyWindow(self.hwnd.get()) };
            }
            WM_DESTROY => {
                WINDOW.store(0, Ordering::SeqCst);
                NOTICES.lock().unwrap_or_else(PoisonError::into_inner).clear();
                Self::notify(NIM_DELETE, &self.data(0));
                ADDED.store(false, Ordering::SeqCst);
                // SAFETY: ends the message loop of this thread.
                unsafe { PostQuitMessage(0) };
            }
            // SAFETY: the message as it came.
            _ => return unsafe { DefWindowProcW(self.hwnd.get(), message, wparam, lparam) },
        }
        0
    }

    fn add(&self) {
        let icon = load_icon();
        let mut data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        data.uCallbackMessage = WM_ICON;
        data.hIcon = icon.as_ref().map_or(std::ptr::null_mut(), |i| i.0);
        copy(&mut data.szTip, PRODUCT);
        Self::notify(NIM_DELETE, &data); // a leftover of an earlier instance
        ADDED.store(Self::notify(NIM_ADD, &data), Ordering::SeqCst);
        self.dot.set(false); // the icon as added; refresh puts the dot back
        if !ADDED.load(Ordering::SeqCst) {
            // No taskbar yet (its "TaskbarCreated" comes), or Explorer too busy to answer in time.
            self.tries.set(self.tries.get() + 1);
            if self.tries.get() < ADD_TRIES {
                // SAFETY: a timer of our window, without a callback.
                unsafe { SetTimer(self.hwnd.get(), ADD_TIMER, ADD_RETRY_MS, None) };
            }
            return;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Self::notify(NIM_SETVERSION, &data);
        self.refresh();
    }

    fn set_icon(&self, dot: bool) {
        let Some(base) = load_icon() else { return };
        let dotted = if dot { with_dot(&base) } else { None };
        let mut data = self.data(NIF_ICON);
        data.hIcon = dotted.as_ref().unwrap_or(&base).0;
        if Self::notify(NIM_MODIFY, &data) {
            self.dot.set(dotted.is_some());
        }
    }

    /// Shows a notification; whether Explorer took it.
    fn balloon(&self, title: &str, text: &str) -> bool {
        let mut data = self.data(NIF_INFO);
        data.dwInfoFlags = NIIF_INFO;
        copy(&mut data.szInfoTitle, title);
        copy(&mut data.szInfo, text);
        Self::notify(NIM_MODIFY, &data)
    }

    /// The tooltip: what runs, and an update first (the tooltip is cut at 127 characters). Read on
    /// each change notice (WSA's VM, the bridges, the settings, the look for updates).
    fn refresh(&self) {
        if !ADDED.load(Ordering::SeqCst) {
            return; // `add` comes here again
        }
        let settings = HostSettings::user();
        let android = wsa_hyperv::find_wsa_vm().is_some();
        let bluetooth = if !settings.bluetooth_enabled() {
            IDS_TRAY_BT_OFF
        } else if (self.options.bluetooth_connected)() {
            IDS_TRAY_BT_CONNECTED
        } else {
            IDS_TRAY_BT_ON
        };
        let pending = update::available(&update::saved_folder());
        let mut lines = vec![PRODUCT.to_owned()];
        if !pending.app.is_empty() {
            lines.push(self.format(IDS_TRAY_APP_AVAILABLE, &pending.app));
        }
        if !pending.release.is_empty() {
            lines.push(self.format(IDS_TRAY_RELEASE_AVAILABLE, &pending.release));
        }
        lines.push(self.text(if android {
            IDS_TRAY_ANDROID_ON
        } else {
            IDS_TRAY_ANDROID_OFF
        }));
        lines.push(self.text(bluetooth));
        lines.push(self.text(if settings.elevation_enabled() {
            IDS_TRAY_ROOT_ON
        } else {
            IDS_TRAY_ROOT_OFF
        }));
        if pending.any() != self.dot.get() {
            self.set_icon(pending.any());
        }
        let mut data = self.data(NIF_TIP | NIF_SHOWTIP);
        copy(&mut data.szTip, &lines.join("\n"));
        Self::notify(NIM_MODIFY, &data);
        self.notice_blocked_devices();
    }

    /// Windows' consent for WSA's microphone and camera ([`wsa_core::privacy`]): Android shows its
    /// own permission as allowed while Windows blocks the device, so the app only says it gets no
    /// sound or picture. One notification when Windows blocks it, again only after it was allowed
    /// in between; a click opens the Settings page. The host's change notice comes with every
    /// change of the consent.
    fn notice_blocked_devices(&self) {
        let store = wsa_win::settings::Store::user();
        for (device, setting, title, text) in [
            (
                Device::Microphone,
                "MicrophoneBlockedNotice",
                IDS_TRAY_MIC_BLOCKED,
                IDS_TRAY_MIC_BLOCKED_TEXT,
            ),
            (
                Device::Camera,
                "CameraBlockedNotice",
                IDS_TRAY_CAMERA_BLOCKED,
                IDS_TRAY_CAMERA_BLOCKED_TEXT,
            ),
        ] {
            let access = privacy::device_access(device);
            let noticed = store.read_dword(setting, 0) != 0;
            if privacy::blocked(access) && !noticed {
                if self.balloon(&self.text(title), &self.text(text)) {
                    self.registration_shown.set(false);
                    self.click_page.set(privacy::settings_page(device));
                    let _ = store.write_dword(setting, 1);
                }
                return; // one at a time: a notification replaces the one before
            }
            if access == Access::Allowed && noticed {
                let _ = store.write_dword(setting, 0);
            }
        }
    }

    /// Where the menu opens: at the mouse when it is on the icon, else (the keyboard) at the icon.
    fn menu_position(&self) -> POINT {
        let mut at = POINT::default();
        let mut icon = RECT::default();
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd.get(),
            uID: ICON_ID,
            ..Default::default()
        };
        // SAFETY: complete structures and valid out-parameters.
        let known = unsafe {
            GetCursorPos(&raw mut at);
            Shell_NotifyIconGetRect(&raw const id, &raw mut icon) == 0
        };
        if known { place_menu(at, icon) } else { at }
    }

    fn show_menu(&self) {
        // SAFETY: no arguments; the menu is destroyed below.
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        self.fill_menu(menu);
        let at = self.menu_position();
        let hwnd = self.hwnd.get();
        // SAFETY: our menu and window, on the window's thread. The window is brought to the front
        // so that the menu closes when the user clicks elsewhere.
        unsafe {
            SetForegroundWindow(hwnd);
            TrackPopupMenuEx(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                at.x,
                at.y,
                hwnd,
                std::ptr::null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }
    }

    fn fill_menu(&self, menu: HMENU) {
        let append = |command: Command, text: &str, checked: bool, enabled: bool| {
            let wide = to_wide_z(text);
            let mut flags = MF_STRING;
            if checked {
                flags |= MF_CHECKED;
            }
            if !enabled {
                flags |= MF_GRAYED;
            }
            // SAFETY: our menu; a NUL-terminated text, copied by the call.
            unsafe { AppendMenuW(menu, flags, command as usize, wide.as_ptr()) };
        };
        let separator = || {
            // SAFETY: our menu; a separator has no text.
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null()) };
        };
        let item = |command, id| append(command, &self.text(id), false, true);
        let switch = |command, id, on| append(command, &self.text(id), on, true);
        let settings = HostSettings::user();
        let root = settings.elevation_enabled();
        let android = wsa_hyperv::find_wsa_vm().is_some();

        item(Command::Open, IDS_TRAY_OPEN);
        // SAFETY: our menu; the item by its id.
        unsafe { SetMenuDefaultItem(menu, Command::Open as u32, 0) };
        // An update: opens the window, which shows it and does it (with its progress).
        let pending = update::available(&update::saved_folder());
        for (version, id) in [
            (&pending.app, IDS_TRAY_APP_AVAILABLE),
            (&pending.release, IDS_TRAY_RELEASE_AVAILABLE),
        ] {
            if !version.is_empty() {
                append(Command::Update, &(self.format(id, version) + "\u{2026}"), false, true);
            }
        }
        if pending.any() {
            separator();
        }
        item(Command::AndroidSettings, IDS_MI_ANDROID_SETTINGS);
        item(Command::AndroidFiles, IDS_MI_ANDROID_FILES);
        if !Registration::global().pending_id().is_empty() {
            item(Command::Register, IDS_TRAY_REGISTER);
        }
        separator();
        switch(Command::Bluetooth, IDS_TRAY_BLUETOOTH, settings.bluetooth_enabled());
        switch(Command::Root, IDS_MI_ELEVATION, root);
        append(
            Command::Su,
            &self.text(IDS_MI_ELEVATION_SU),
            settings.elevation_su_enabled(),
            root,
        );
        separator();
        append(Command::StopWsa, &self.text(IDS_MI_STOP_WSA), false, android);
        switch(
            Command::KeepRunning,
            IDS_MI_KEEP_RUNNING,
            settings.keep_android_running(),
        );
        switch(
            Command::LastWindow,
            IDS_MI_STOP_WITH_LAST_WINDOW,
            settings.stop_with_last_window(),
        );
        if wsa_bridges::share::android_drive_supported() {
            switch(Command::AndroidDrive, IDS_MI_ANDROID_DRIVE, settings.android_drive());
        }
        switch(Command::WindowsDrives, IDS_MI_WINDOWS_DRIVES, settings.windows_drives());
        switch(Command::AndroidProxy, IDS_MI_ANDROID_PROXY, settings.android_proxy());
        item(Command::Log, IDS_MI_BT_LOG);
        separator();
        item(Command::Hide, IDS_TRAY_HIDE);
        item(Command::Exit, IDS_TRAY_EXIT);
    }

    /// `IDS_ELEVATION_TEXT`: whether the user wants root for Android apps.
    fn confirm_root(&self) -> bool {
        if self.asking.replace(true) {
            return false; // the question is on the screen already
        }
        let text = to_wide_z(&self.text(IDS_ELEVATION_TEXT));
        let heading = to_wide_z(&self.text(IDS_ELEVATION_HEADING));
        // SAFETY: our window; NUL-terminated texts that outlive the call.
        let answer = unsafe {
            MessageBoxW(
                self.hwnd.get(),
                text.as_ptr(),
                heading.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        };
        self.asking.set(false);
        answer == IDYES
    }

    fn command(&self, command: Command) {
        let settings = HostSettings::user();
        let result = match command {
            Command::Open | Command::Update => {
                open_window();
                Ok(())
            }
            Command::AndroidSettings => launch::launch_android_settings(),
            Command::AndroidFiles => launch::launch_android_files(),
            Command::Register => {
                self.registration_shown.set(false);
                let env = crate::bridges::registration_env(self.hwnd.get() as isize);
                Registration::global().register_with_google(&env);
                Ok(())
            }
            Command::Bluetooth => settings.set_bluetooth_enabled(!settings.bluetooth_enabled()),
            Command::Root if settings.elevation_enabled() => settings.set_elevation_enabled(false),
            Command::Root if self.confirm_root() => settings.set_elevation_enabled(true),
            Command::Root => Ok(()),
            Command::Su => settings.set_elevation_su_enabled(!settings.elevation_su_enabled()),
            Command::StopWsa => {
                // Up to half a minute: off the window's thread. The VM's end comes back as a
                // change notice.
                let _ = std::thread::Builder::new().spawn(wsa_core::processes::stop);
                Ok(())
            }
            Command::KeepRunning => settings.set_keep_android_running(!settings.keep_android_running()),
            Command::LastWindow => settings.set_stop_with_last_window(!settings.stop_with_last_window()),
            Command::AndroidDrive => settings.set_android_drive(!settings.android_drive()),
            Command::WindowsDrives => settings.set_windows_drives(!settings.windows_drives()),
            Command::AndroidProxy => settings.set_android_proxy(!settings.android_proxy()),
            Command::Log => {
                if let Some(path) = log::path() {
                    sys::shell_open(&path);
                }
                Ok(())
            }
            Command::Hide => settings.set_tray_enabled(false),
            Command::Exit => {
                log::line("host: told to stop from the icon's menu");
                self.stop_host.set();
                Ok(())
            }
        };
        if let Err(e) = result {
            log::line(&format!("host: the icon's menu ({command:?}): {e}")); // the C++ said nothing
        }
        self.refresh();
    }
}

/// The app's window to the front, or a new one.
fn open_window() {
    let class = to_wide_z(MAIN_WINDOW_CLASS);
    // SAFETY: a NUL-terminated class; the window found belongs to another process and may go at any
    // time, which these calls survive.
    unsafe {
        let existing = FindWindowW(class.as_ptr(), std::ptr::null());
        if !existing.is_null() {
            if IsIconic(existing) != 0 {
                ShowWindow(existing, SW_RESTORE);
            }
            SetForegroundWindow(existing);
            return;
        }
    }
    sys::shell_open(&crate::control::executable());
}

/// `mouse` inside `icon`: there; else the icon's middle.
fn place_menu(mouse: POINT, icon: RECT) -> POINT {
    let inside = (icon.left..icon.right).contains(&mouse.x) && (icon.top..icon.bottom).contains(&mouse.y);
    if inside {
        mouse
    } else {
        POINT {
            x: icon.left + (icon.right - icon.left) / 2,
            y: icon.top + (icon.bottom - icon.top) / 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_by_id() {
        for (i, command) in Command::ALL.into_iter().enumerate() {
            assert_eq!(command as usize, i + 1);
            assert_eq!(Command::from_id(command as u32), Some(command));
        }
        assert_eq!(Command::from_id(0), None);
        assert_eq!(Command::from_id(18), None);
    }

    #[test]
    fn texts_are_cut_between_characters() {
        let mut field = [7u16; 4];
        copy(&mut field, "ab");
        assert_eq!(field, [97, 98, 0, 0]);
        copy(&mut field, "abcdef");
        assert_eq!(field, [97, 98, 99, 0]);
        copy(&mut field, "ab\u{1F600}");
        assert_eq!(field, [97, 98, 0, 0]);
        copy(&mut field, "a\u{1F600}");
        assert_eq!(field, [97, 0xD83D, 0xDE00, 0]);
    }

    #[test]
    fn the_menu_opens_at_the_icon() {
        let icon = RECT {
            left: 100,
            top: 200,
            right: 124,
            bottom: 240,
        };
        let at = |x, y| {
            let p = place_menu(POINT { x, y }, icon);
            (p.x, p.y)
        };
        assert_eq!(at(110, 210), (110, 210));
        assert_eq!(at(5, 5), (112, 220));
        assert_eq!(at(124, 210), (112, 220));
    }

    #[test]
    #[ignore = "shows the notification icon on the desktop for a moment"]
    fn shows_and_goes() {
        fn off() -> bool {
            false
        }
        let options = HostOptions::english(off);
        for wait in [0, 3000] {
            let tray = Tray::show(options, Arc::new(Event::create(true, None).unwrap()));
            std::thread::sleep(std::time::Duration::from_millis(wait));
            drop(tray);
            assert_eq!(WINDOW.load(Ordering::SeqCst), 0);
        }
    }
}
