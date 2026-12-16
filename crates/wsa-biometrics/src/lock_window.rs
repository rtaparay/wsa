// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The window that asks for Android's PIN, password or pattern: `DialogTemplate`, `PromptProc`,
//! `Verify` and `Ask` of `legacy/src/host/AndroidLock.cpp`, plus the pattern pad and the countdown.
//!
//! A modal dialog built in memory, shown on the calling thread. [`ask`] returns when Android is
//! unlocked (however that happened), when the connection ends, or when the user shuts Android down.
//!
//! - A pattern can be drawn with the mouse on nine dots ([`crate::pattern`]) or typed as their
//!   numbers.
//! - After too many wrong tries the input is off while the seconds count down
//!   ([`crate::lock::RetryPause`]), and comes back by itself. The C++ showed a fixed text and left
//!   the input on.
//! - What was typed is taken out of the window as soon as it is sent, whatever the answer (the C++
//!   kept it there until a wrong answer, and after a right one in the closing window).
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWFRAME, CreateCompatibleBitmap, CreateCompatibleDC,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, Ellipse, EndPaint, FillRect, GetStockObject, GetSysColor, HDC,
    InvalidateRect, LineTo, MoveToEx, NULL_PEN, PAINTSTRUCT, PS_SOLID, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_LIMITTEXT;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DS_CENTER, DS_MODALFRAME, DS_SETFONT, DefWindowProcW, DestroyIcon,
    DialogBoxIndirectParamW, ES_AUTOHSCROLL, ES_NUMBER, ES_PASSWORD, EndDialog, FLASHW_ALL, FLASHW_TIMERNOFG,
    FLASHWINFO, FlashWindowEx, GWLP_USERDATA, GetClientRect, GetDlgItem, GetParent, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, HICON, ICON_BIG, ICON_SMALL, IDABORT, IDC_HAND, IDCANCEL, IDOK, IMAGE_ICON,
    KillTimer, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MB_ICONWARNING, PostMessageW, RegisterClassExW, SM_CXICON,
    SM_CXSMICON, SM_CYICON, SM_CYSMICON, STM_SETICON, SYSTEM_METRICS_INDEX, SendDlgItemMessageW, SendMessageW,
    SetDlgItemTextW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, WM_APP, WM_CAPTURECHANGED, WM_COMMAND,
    WM_DESTROY, WM_ERASEBKGND, WM_INITDIALOG, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETICON,
    WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE,
};
use wsa_core::config::PRODUCT;
use wsa_lang::ids::{
    IDS_LOCK_CHECKING, IDS_LOCK_ERROR, IDS_LOCK_PASSWORD, IDS_LOCK_PATTERN, IDS_LOCK_PIN, IDS_LOCK_SHUT_DOWN,
    IDS_LOCK_TITLE, IDS_LOCK_UNLOCK, IDS_LOCK_WRONG,
};
use wsa_proto::lock::{CredentialKind, MAX_CREDENTIAL};
use wsa_win::wide::{to_wide, to_wide_z};

use crate::lock::{LockEvent, LockLink, Outcome, RetryPause, Secret, acceptable, wipe};
use crate::log;
use crate::pattern::{MIN_DOTS, Pattern, center};
use crate::strings::text;

const ID_ICON: i32 = 100;
const ID_TEXT: i32 = 101;
const ID_INPUT: i32 = 102;
const ID_MESSAGE: i32 = 103;
const ID_PAD: i32 = 104;

/// `wParam`: a [`LockEvent`] by its number in [`EVENTS`].
const WM_ANDROID: u32 = WM_APP + 1;
const EVENTS: [LockEvent; 5] = [
    LockEvent::Unlocked,
    LockEvent::Wrong,
    LockEvent::Throttled,
    LockEvent::Error,
    LockEvent::Ended,
];
const PAUSE_TIMER: usize = 1;

/// `DWLP_USER`: after the message result and the dialog procedure.
const DWLP_USER: i32 = 2 * size_of::<usize>() as i32;
/// `IDI_APP` of `resources/resource.h`.
const IDI_APP: usize = 1;

/// A control's window class.
#[derive(Clone, Copy)]
enum Class<'a> {
    Button,
    Edit,
    Static,
    Named(&'a str),
}

/// A dialog template built in memory: `DLGTEMPLATE`, then each `DLGITEMTEMPLATE` on a DWORD boundary.
struct DialogTemplate {
    words: Vec<u16>,
}

impl DialogTemplate {
    fn new(style: u32, ex_style: u32, (cx, cy): (i16, i16), title: &str) -> Self {
        let mut t = Self { words: Vec::new() };
        t.dword(style | DS_SETFONT.cast_unsigned());
        t.dword(ex_style);
        t.words.push(0); // cdit, counted by `item`
        t.shorts([0, 0, cx, cy]);
        t.words.extend([0, 0]); // no menu, the dialog class
        t.string(title);
        t.words.push(9); // points
        t.string("Segoe UI");
        t
    }

    fn item(&mut self, style: u32, rect: [i16; 4], id: i32, class: Class<'_>, text: &str) {
        if !self.words.len().is_multiple_of(2) {
            self.words.push(0);
        }
        self.dword(style | WS_CHILD | WS_VISIBLE);
        self.dword(0);
        self.shorts(rect);
        self.words.push(id as u16);
        match class {
            Class::Button => self.words.extend([0xFFFF, 0x0080]),
            Class::Edit => self.words.extend([0xFFFF, 0x0081]),
            Class::Static => self.words.extend([0xFFFF, 0x0082]),
            Class::Named(name) => self.string(name),
        }
        self.string(text);
        self.words.push(0); // no creation data
        self.words[4] += 1;
    }

    fn dword(&mut self, v: u32) {
        self.words.extend([v as u16, (v >> 16) as u16]);
    }

    fn shorts(&mut self, values: [i16; 4]) {
        self.words.extend(values.map(i16::cast_unsigned));
    }

    fn string(&mut self, text: &str) {
        // A NUL inside would shift everything after it.
        self.words.extend(to_wide(text).into_iter().filter(|&c| c != 0));
        self.words.push(0);
    }

    /// The template, aligned as the API wants it.
    fn aligned(&self) -> Vec<u32> {
        self.words
            .chunks(2)
            .map(|pair| u32::from(pair[0]) | u32::from(pair.get(1).copied().unwrap_or(0)) << 16)
            .collect()
    }
}

/// The question as a template. The pad of a pattern goes between the text and the input.
fn template(kind: CredentialKind, pad_class: &str) -> DialogTemplate {
    let style = |s: i32| s.cast_unsigned();
    let pattern = kind == CredentialKind::Pattern;
    let down: i16 = if pattern { 104 } else { 0 };
    let question = match kind {
        CredentialKind::Pin => IDS_LOCK_PIN,
        CredentialKind::Password => IDS_LOCK_PASSWORD,
        CredentialKind::Pattern => IDS_LOCK_PATTERN,
    };
    const SS_ICON: u32 = 3;
    const SS_NOPREFIX: u32 = 0x80;
    let mut t = DialogTemplate::new(
        WS_POPUP | WS_CAPTION | WS_SYSMENU | style(DS_MODALFRAME) | style(DS_CENTER),
        WS_EX_TOPMOST | WS_EX_APPWINDOW,
        (250, 124 + down),
        &text(IDS_LOCK_TITLE),
    );
    t.item(SS_ICON, [10, 10, 21, 20], ID_ICON, Class::Static, "");
    t.item(SS_NOPREFIX, [40, 10, 200, 48], ID_TEXT, Class::Static, &text(question));
    if pattern {
        t.item(0, [85, 60, 100, 100], ID_PAD, Class::Named(pad_class), "");
    }
    let digits = if kind == CredentialKind::Password {
        0
    } else {
        style(ES_NUMBER)
    };
    t.item(
        style(ES_PASSWORD) | style(ES_AUTOHSCROLL) | WS_BORDER | WS_TABSTOP | digits,
        [40, 62 + down, 200, 14],
        ID_INPUT,
        Class::Edit,
        "",
    );
    t.item(SS_NOPREFIX, [40, 80 + down, 200, 18], ID_MESSAGE, Class::Static, "");
    t.item(
        style(BS_DEFPUSHBUTTON) | WS_TABSTOP,
        [96, 102 + down, 70, 14],
        IDOK,
        Class::Button,
        &text(IDS_LOCK_UNLOCK),
    );
    t.item(
        style(BS_PUSHBUTTON) | WS_TABSTOP,
        [170, 102 + down, 70, 14],
        IDCANCEL,
        Class::Button,
        &text(IDS_LOCK_SHUT_DOWN),
    );
    t
}

/// What the window procedures share. They run on the thread that waits in [`ask`], so cells are
/// enough; no borrow is held across a call that sends messages.
struct Ui<'a> {
    kind: CredentialKind,
    link: &'a LockLink<'a>,
    icons: Cell<[HICON; 2]>,
    pause: Cell<Option<RetryPause>>,
    shown_seconds: Cell<u64>,
    pattern: RefCell<Pattern>,
    /// The mouse in the pad, while the pattern is drawn.
    mouse: Cell<Option<(f32, f32)>>,
}

impl<'a> Ui<'a> {
    fn new(kind: CredentialKind, link: &'a LockLink<'a>) -> Self {
        Self {
            kind,
            link,
            icons: Cell::new([std::ptr::null_mut(); 2]),
            pause: Cell::new(None),
            shown_seconds: Cell::new(0),
            pattern: RefCell::default(),
            mouse: Cell::new(None),
        }
    }
}

/// Shows the window on this thread until the question is over.
pub fn ask(kind: CredentialKind, link: &LockLink<'_>) -> Outcome {
    let class = format!("{PRODUCT}.PatternPad");
    register_pad(&class);
    let template = template(kind, &class).aligned();
    let ui = Ui::new(kind, link);
    // SAFETY: a DWORD-aligned template that outlives the call, our procedure, and the address of
    // `ui`, which lives until the modal call returns and the windows are gone.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(std::ptr::null()),
            template.as_ptr().cast(),
            std::ptr::null_mut(),
            Some(dialog_proc),
            &raw const ui as LPARAM,
        )
    };
    let error = wsa_win::error::last_error();
    link.stop_listening();
    for icon in ui.icons.get() {
        if !icon.is_null() {
            // SAFETY: icons that LoadImageW made for us, whose window is gone.
            unsafe { DestroyIcon(icon) };
        }
    }
    match i32::try_from(result) {
        Ok(IDOK) => Outcome::Unlocked,
        Ok(IDCANCEL) => Outcome::ShutDown,
        Ok(IDABORT) => Outcome::Ended,
        _ => Outcome::NoWindow(error),
    }
}

/// The [`Ui`] whose address `window` keeps at `index`.
///
/// # Safety
/// `window` is the dialog or its pad, and `index` the place where [`init`] stored the address, which
/// stays valid while the windows live.
unsafe fn ui_of<'a>(window: HWND, index: i32) -> Option<&'a Ui<'a>> {
    // SAFETY: a live window (contract); 0 before `init` ran, else a live `Ui` (contract).
    unsafe { (GetWindowLongPtrW(window, index) as *const Ui<'a>).as_ref() }
}

unsafe extern "system" fn dialog_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        // SAFETY: the address `ask` passed, alive until the dialog has ended.
        init(window, unsafe { &*(lparam as *const Ui<'_>) });
        to_front(window);
        return 0; // the focus is set
    }
    // SAFETY: our dialog, whose `Ui` was stored by `init`.
    let Some(ui) = (unsafe { ui_of(window, DWLP_USER) }) else {
        return 0;
    };
    match message {
        WM_ANDROID => {
            if let Some(&event) = EVENTS.get(wparam) {
                on_android(window, ui, event);
            }
            1
        }
        WM_TIMER if wparam == PAUSE_TIMER => {
            tick(window, ui);
            1
        }
        WM_COMMAND => match (wparam & 0xFFFF) as i32 {
            IDOK => {
                verify(window, ui);
                1
            }
            IDCANCEL => {
                end(window, IDCANCEL);
                1
            }
            _ => 0,
        },
        WM_DESTROY => {
            ui.link.stop_listening();
            clear(window, ui);
            0
        }
        _ => 0,
    }
}

fn end(window: HWND, result: i32) {
    // SAFETY: our dialog, on its thread.
    unsafe { EndDialog(window, result as isize) };
}

fn item(window: HWND, id: i32) -> HWND {
    // SAFETY: our dialog; null when it has no such control, which the calls below ignore.
    unsafe { GetDlgItem(window, id) }
}

fn beep() {
    // SAFETY: no pointers.
    unsafe { MessageBeep(MB_ICONWARNING) };
}

fn load_icon(dpi: u32, cx: SYSTEM_METRICS_INDEX, cy: SYSTEM_METRICS_INDEX) -> HICON {
    // SAFETY: an integer resource of this executable (null without one, in the tests).
    unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            IDI_APP as *const u16,
            IMAGE_ICON,
            GetSystemMetricsForDpi(cx, dpi),
            GetSystemMetricsForDpi(cy, dpi),
            LR_DEFAULTCOLOR,
        )
    }
}

fn init(window: HWND, ui: &Ui<'_>) {
    // SAFETY: our dialog and its pad (null without one, which fails harmlessly); the address is valid
    // while they live, see `ask`.
    unsafe {
        SetWindowLongPtrW(window, DWLP_USER, std::ptr::from_ref(ui) as isize);
        SetWindowLongPtrW(item(window, ID_PAD), GWLP_USERDATA, std::ptr::from_ref(ui) as isize);
    }
    // SAFETY: our dialog.
    let dpi = unsafe { GetDpiForWindow(window) };
    let icons = [
        load_icon(dpi, SM_CXICON, SM_CYICON),
        load_icon(dpi, SM_CXSMICON, SM_CYSMICON),
    ];
    ui.icons.set(icons);
    // SAFETY: our dialog and its controls; the icons live until the window is gone.
    unsafe {
        SendMessageW(window, WM_SETICON, ICON_BIG as WPARAM, icons[0] as LPARAM);
        SendMessageW(window, WM_SETICON, ICON_SMALL as WPARAM, icons[1] as LPARAM);
        SendDlgItemMessageW(window, ID_ICON, STM_SETICON, icons[0] as WPARAM, 0);
        SendDlgItemMessageW(window, ID_INPUT, EM_LIMITTEXT, MAX_CREDENTIAL / 4, 0);
    }
    let target = window as isize;
    ui.link.listen(move |event| {
        let number = EVENTS.iter().position(|&e| e == event).unwrap_or(0);
        // SAFETY: a message without pointers; the window lives until `stop_listening` has returned.
        unsafe { PostMessageW(target as HWND, WM_ANDROID, number, 0) };
    });
}

/// WsaClient has the foreground (an app is starting): this window may only flash.
fn to_front(window: HWND) {
    // SAFETY: our dialog; `flash` outlives the call.
    unsafe {
        if SetForegroundWindow(window) == 0 {
            let flash = FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd: window,
                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                uCount: 0,
                dwTimeout: 0,
            };
            FlashWindowEx(&raw const flash);
        }
        SetFocus(item(window, ID_INPUT));
    }
}

fn on_android(window: HWND, ui: &Ui<'_>, event: LockEvent) {
    match event {
        LockEvent::Ended => end(window, IDABORT),
        LockEvent::Unlocked => end(window, IDOK),
        LockEvent::Wrong => {
            log!("android lock: wrong credential");
            set_message(window, &text(IDS_LOCK_WRONG));
            accept_input(window, true);
        }
        LockEvent::Throttled => {
            log!("android lock: too many wrong credentials, Android makes the user wait");
            ui.pause.set(Some(RetryPause::new(Instant::now())));
            ui.shown_seconds.set(0);
            accept_input(window, false);
            // SAFETY: our dialog; the timer ends with it. Often enough that no second is left out.
            unsafe { SetTimer(window, PAUSE_TIMER, 200, None) };
            tick(window, ui);
        }
        LockEvent::Error => {
            log!("android lock: Android could not check the credential");
            set_message(window, &text(IDS_LOCK_ERROR));
            accept_input(window, true);
        }
    }
}

/// The countdown after too many wrong tries; the input comes back at its end.
fn tick(window: HWND, ui: &Ui<'_>) {
    let Some(pause) = ui.pause.get() else { return };
    if let Some(seconds) = pause.seconds_left(Instant::now()) {
        if ui.shown_seconds.replace(seconds) != seconds {
            set_message(window, &RetryPause::message(seconds));
        }
        return;
    }
    ui.pause.set(None);
    // SAFETY: our dialog and its timer.
    unsafe { KillTimer(window, PAUSE_TIMER) };
    set_message(window, "");
    accept_input(window, true);
}

fn set_message(window: HWND, message: &str) {
    let wide = to_wide_z(message);
    // SAFETY: our dialog and a NUL-terminated text.
    unsafe { SetDlgItemTextW(window, ID_MESSAGE, wide.as_ptr()) };
}

fn accept_input(window: HWND, accept: bool) {
    let (input, pad, unlock) = (item(window, ID_INPUT), item(window, ID_PAD), item(window, IDOK));
    // SAFETY: controls of our dialog, or null (no pad).
    unsafe {
        EnableWindow(input, i32::from(accept));
        EnableWindow(pad, i32::from(accept));
        EnableWindow(unlock, i32::from(accept));
        if accept {
            SetFocus(input);
        }
    }
}

/// Takes the credential out of the window: the input's text is overwritten, then emptied.
fn clear(window: HWND, ui: &Ui<'_>) {
    let input = item(window, ID_INPUT);
    // SAFETY: our input.
    let length = usize::try_from(unsafe { GetWindowTextLengthW(input) }).unwrap_or(0);
    let mut filler = vec![u16::from(b'0'); length];
    filler.push(0);
    // SAFETY: our dialog and NUL-terminated texts.
    unsafe {
        SetDlgItemTextW(window, ID_INPUT, filler.as_ptr());
        SetDlgItemTextW(window, ID_INPUT, [0u16].as_ptr());
    }
    clear_pattern(item(window, ID_PAD), ui);
}

fn clear_pattern(pad: HWND, ui: &Ui<'_>) {
    ui.pattern.borrow_mut().clear();
    ui.mouse.set(None);
    redraw(pad);
}

/// Sends what the user typed for Android to check (`Verify`).
fn verify(window: HWND, ui: &Ui<'_>) {
    let input = item(window, ID_INPUT);
    // SAFETY: our input and button.
    let (enabled, length) = unsafe { (IsWindowEnabled(item(window, IDOK)) != 0, GetWindowTextLengthW(input)) };
    if !enabled {
        return; // Android checks one already, or makes the user wait
    }
    let mut typed = vec![0u16; usize::try_from(length).unwrap_or(0) + 1];
    // SAFETY: `typed` has room for its length, the NUL included.
    let got = unsafe { GetWindowTextW(input, typed.as_mut_ptr(), typed.len() as i32) };
    let credential = Secret::from_utf16(&typed[..usize::try_from(got).unwrap_or(0)]);
    wipe(&mut typed);
    if !acceptable(ui.kind, credential.bytes()) {
        beep();
        return;
    }
    let sent = ui.link.verify(&credential);
    drop(credential);
    clear(window, ui);
    if sent {
        accept_input(window, false);
        set_message(window, &text(IDS_LOCK_CHECKING));
    } // else the connection ended: the reader closes the window
}

fn register_pad(class: &str) {
    let name = to_wide_z(class);
    // SAFETY: a system cursor.
    let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_HAND) };
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(pad_proc),
        // SAFETY: this executable's module.
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        hCursor: cursor,
        lpszClassName: name.as_ptr(),
        ..WNDCLASSEXW::default()
    };
    // SAFETY: a filled class whose name outlives the call; registered already the next time, which
    // fails harmlessly.
    unsafe { RegisterClassExW(&raw const class) };
}

fn redraw(pad: HWND) {
    if !pad.is_null() {
        // SAFETY: our pad; the whole of it.
        unsafe { InvalidateRect(pad, std::ptr::null(), 0) };
    }
}

fn client(window: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    // SAFETY: our window; `r` receives its client area.
    unsafe { GetClientRect(window, &raw mut r) };
    (r.right.max(1), r.bottom.max(1))
}

unsafe extern "system" fn pad_proc(pad: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: our pad, whose `Ui` was stored by `init` (none before).
    let Some(ui) = (unsafe { ui_of(pad, GWLP_USERDATA) }) else {
        // SAFETY: the message as it came.
        return unsafe { DefWindowProcW(pad, message, wparam, lparam) };
    };
    // Signed: the mouse may leave the pad while it is captured.
    let point = || {
        let (w, h) = client(pad);
        let (x, y) = (lparam as i16, (lparam >> 16) as i16);
        (f32::from(x) / w as f32, f32::from(y) / h as f32)
    };
    match message {
        WM_LBUTTONDOWN => {
            ui.pattern.borrow_mut().clear();
            // SAFETY: our pad.
            unsafe { SetCapture(pad) };
            let at = point();
            ui.mouse.set(Some(at));
            draw_to(pad, ui, at, at);
            0
        }
        WM_MOUSEMOVE => {
            let at = point();
            if let Some(last) = ui.mouse.get() {
                ui.mouse.set(Some(at));
                draw_to(pad, ui, last, at);
            }
            0
        }
        WM_LBUTTONUP => {
            if ui.mouse.take().is_some() {
                // SAFETY: the mouse this pad captured.
                unsafe { ReleaseCapture() };
                let dots = ui.pattern.borrow().dots().len();
                // SAFETY: our pad's parent, the dialog.
                let dialog = unsafe { GetParent(pad) };
                if dots >= MIN_DOTS {
                    redraw(pad);
                    // SAFETY: a message without pointers.
                    unsafe { PostMessageW(dialog, WM_COMMAND, IDOK as WPARAM, 0) };
                } else {
                    if dots > 0 {
                        beep();
                    }
                    clear(dialog, ui);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            // Something took the mouse in the middle of the drawing: it starts over.
            if ui.mouse.take().is_some() {
                // SAFETY: our pad's parent, the dialog.
                clear(unsafe { GetParent(pad) }, ui);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(pad, ui);
            0
        }
        // SAFETY: the message as it came.
        _ => unsafe { DefWindowProcW(pad, message, wparam, lparam) },
    }
}

/// The mouse went from one point to another: the pattern, the input and the picture follow.
fn draw_to(pad: HWND, ui: &Ui<'_>, from: (f32, f32), to: (f32, f32)) {
    let grown = {
        let mut pattern = ui.pattern.borrow_mut();
        pattern.drag(from, to).then(|| Secret::from(pattern.digits()))
    };
    if let Some(digits) = grown {
        let mut wide: Vec<u16> = digits.bytes().iter().map(|&c| u16::from(c)).chain([0]).collect();
        // SAFETY: our dialog and a NUL-terminated text.
        unsafe { SetDlgItemTextW(GetParent(pad), ID_INPUT, wide.as_ptr()) };
        wipe(&mut wide);
    }
    redraw(pad);
}

fn paint(pad: HWND, ui: &Ui<'_>) {
    let (w, h) = client(pad);
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: WM_PAINT of our pad: BeginPaint and EndPaint in pairs. The picture is drawn in memory
    // first; every object made here is selected out before it is deleted.
    unsafe {
        let dc = BeginPaint(pad, &raw mut ps);
        let memory = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, w, h);
        let before = SelectObject(memory, bitmap);
        picture(memory, (w, h), &ui.pattern.borrow(), ui.mouse.get());
        BitBlt(dc, 0, 0, w, h, memory, 0, 0, SRCCOPY);
        SelectObject(memory, before);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(pad, &raw const ps);
    }
}

/// The dots, those taken larger and in the highlight colour, and the line to the mouse.
///
/// # Safety
/// `dc` is a live device context of the calling thread.
unsafe fn picture(dc: HDC, (w, h): (i32, i32), pattern: &Pattern, mouse: Option<(f32, f32)>) {
    let pixel = |(x, y): (f32, f32)| ((x * w as f32) as i32, (y * h as f32) as i32);
    let size = w.min(h);
    // SAFETY: a live DC (contract); the pen and the brushes are made here, selected out and deleted.
    unsafe {
        let area = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let (back, idle, taken) = (
            CreateSolidBrush(GetSysColor(COLOR_WINDOW)),
            CreateSolidBrush(GetSysColor(COLOR_WINDOWFRAME)),
            CreateSolidBrush(GetSysColor(COLOR_HIGHLIGHT)),
        );
        FillRect(dc, &raw const area, back);
        let pen = CreatePen(PS_SOLID, (size / 40).max(1), GetSysColor(COLOR_HIGHLIGHT));
        let old_pen = SelectObject(dc, pen);
        let line = pattern
            .dots()
            .iter()
            .map(|&dot| center(dot))
            .chain(mouse.filter(|_| !pattern.dots().is_empty()));
        for (i, (x, y)) in line.map(pixel).enumerate() {
            if i == 0 {
                MoveToEx(dc, x, y, std::ptr::null_mut());
            } else {
                LineTo(dc, x, y);
            }
        }
        SelectObject(dc, GetStockObject(NULL_PEN));
        let old_brush = SelectObject(dc, idle);
        for dot in 0..9u8 {
            let on = pattern.dots().contains(&dot);
            let r = (if on { size / 18 } else { size / 36 }).max(2);
            let (x, y) = pixel(center(dot));
            SelectObject(dc, if on { taken } else { idle });
            Ellipse(dc, x - r, y - r, x + r + 1, y + r + 1);
        }
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(pen);
        DeleteObject(back);
        DeleteObject(idle);
        DeleteObject(taken);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::GetPixel;

    #[test]
    fn templates_are_well_formed() {
        for (kind, controls) in [
            (CredentialKind::Pin, 6),
            (CredentialKind::Password, 6),
            (CredentialKind::Pattern, 7),
        ] {
            let t = template(kind, "Pad");
            assert_eq!(t.words[4], controls);
            let aligned = t.aligned();
            assert_eq!(aligned.len(), t.words.len().div_ceil(2));
            assert_eq!(aligned[0] & 0xFFFF, u32::from(t.words[0]));
        }
        let mut t = DialogTemplate::new(0, 0, (1, 2), "a\0b");
        t.item(0, [1, 2, 3, 4], 7, Class::Named("Pad"), "");
        t.item(0, [5, 6, 7, 8], 8, Class::Edit, "x");
        // Two header DWORDs, count, rectangle, menu, class, "ab", points, font: 21 words; padded to 22.
        assert_eq!(&t.words[11..14], &[u16::from(b'a'), u16::from(b'b'), 0]);
        let second = t.words.windows(6).position(|w| w == [5, 6, 7, 8, 8, 0xFFFF]).unwrap();
        assert_eq!((second - 4) % 2, 0, "items start on a DWORD");
    }

    #[test]
    fn the_picture_is_drawn_in_memory() {
        let mut pattern = Pattern::default();
        pattern.touch(0);
        pattern.touch(2);
        // SAFETY: a memory DC with a bitmap of its own, released at the end; nothing is shown.
        unsafe {
            let screen = windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, 180, 180);
            let before = SelectObject(dc, bitmap);
            picture(dc, (180, 180), &pattern, Some((0.9, 0.9)));
            if !bitmap.is_null() {
                assert_eq!(
                    GetPixel(dc, 30, 30),
                    GetSysColor(COLOR_HIGHLIGHT),
                    "a dot that is taken"
                );
                assert_eq!(GetPixel(dc, 60, 30), GetSysColor(COLOR_HIGHLIGHT), "the line");
                assert_eq!(GetPixel(dc, 30, 150), GetSysColor(COLOR_WINDOWFRAME), "a free dot");
                assert_eq!(GetPixel(dc, 2, 2), GetSysColor(COLOR_WINDOW));
            }
            SelectObject(dc, before);
            DeleteObject(bitmap);
            DeleteDC(dc);
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    /// The text of a control.
    fn text_of(window: HWND, id: i32) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: a control of the test's dialog and a buffer of the length given.
        let n = unsafe { GetWindowTextW(item(window, id), buffer.as_mut_ptr(), 256) };
        String::from_utf16_lossy(&buffer[..n as usize])
    }

    fn enabled(window: HWND, id: i32) -> bool {
        // SAFETY: a control of the test's dialog.
        unsafe { IsWindowEnabled(item(window, id)) != 0 }
    }

    /// As `dialog_proc`, without taking the foreground.
    unsafe extern "system" fn quiet_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
        if message == WM_INITDIALOG {
            // SAFETY: the address of the test's `Ui`, which outlives the dialog.
            init(window, unsafe { &*(lparam as *const Ui<'_>) });
            return 0;
        }
        // SAFETY: the message as it came.
        unsafe { dialog_proc(window, message, wparam, lparam) }
    }

    /// The whole dialog, never shown (a modeless dialog without WS_VISIBLE stays hidden), driven by
    /// messages.
    #[test]
    fn a_hidden_dialog_takes_credentials_once() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateDialogIndirectParamW, DestroyWindow, DispatchMessageW, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
        };
        let (send, sent) = std::sync::mpsc::channel::<Vec<u8>>();
        let link = LockLink::new(move |message| send.send(message.to_vec()).is_ok());
        let class = format!("{PRODUCT}.PatternPad.Test");
        register_pad(&class);
        let template = template(CredentialKind::Pattern, &class).aligned();
        let ui = Ui::new(CredentialKind::Pattern, &link);
        // SAFETY: as in `ask`; the dialog is destroyed below, before `ui` goes.
        let window = unsafe {
            CreateDialogIndirectParamW(
                GetModuleHandleW(std::ptr::null()),
                template.as_ptr().cast(),
                std::ptr::null_mut(),
                Some(quiet_proc),
                &raw const ui as LPARAM,
            )
        };
        if window.is_null() {
            println!("no desktop: skipped");
            return;
        }
        // SAFETY: messages to the test's own windows, on their thread.
        let message = |to: HWND, m: u32, w: WPARAM, l: LPARAM| unsafe { SendMessageW(to, m, w, l) };
        let pump = || {
            let mut msg = MSG::default();
            // SAFETY: this thread's messages.
            unsafe {
                while PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&raw const msg);
                }
            }
        };
        // SAFETY: the test's dialog.
        assert_eq!(unsafe { IsWindowVisible(window) }, 0);
        assert!(text_of(window, ID_TEXT).starts_with("Android started and needs its pattern"));
        assert_eq!(text_of(window, IDOK), "Unlock");

        // Typed: something that cannot be a pattern is not sent.
        let typed = |text: &str| {
            let wide = to_wide_z(text);
            // SAFETY: the test's dialog and a NUL-terminated text.
            unsafe { SetDlgItemTextW(window, ID_INPUT, wide.as_ptr()) };
            message(window, WM_COMMAND, IDOK as WPARAM, 0);
        };
        typed("1123");
        assert!(sent.try_recv().is_err());
        typed("1236");
        assert_eq!(sent.try_recv().unwrap(), b"V\x04\x001236");
        assert_eq!(text_of(window, ID_INPUT), "", "nothing stays in the window");
        assert_eq!(text_of(window, ID_MESSAGE), "Checking…");
        assert!(!enabled(window, IDOK) && !enabled(window, ID_PAD) && enabled(window, IDCANCEL));
        typed("1236"); // Android checks one already
        assert!(sent.try_recv().is_err());

        link.deliver(LockEvent::Wrong);
        pump();
        assert_eq!(text_of(window, ID_MESSAGE), "That's not it. Try again.");
        assert!(enabled(window, IDOK) && enabled(window, ID_INPUT));

        // Drawn: 1 to 3 to 9.
        let pad = item(window, ID_PAD);
        let (w, h) = client(pad);
        let at = |dot: u8| {
            let (x, y) = center(dot);
            ((y * h as f32) as isize) << 16 | (x * w as f32) as isize
        };
        message(pad, WM_LBUTTONDOWN, 0, at(0));
        message(pad, WM_MOUSEMOVE, 0, at(2));
        assert_eq!(text_of(window, ID_INPUT).len(), 3);
        message(pad, WM_MOUSEMOVE, 0, at(8));
        message(pad, WM_LBUTTONUP, 0, at(8));
        pump();
        assert_eq!(sent.try_recv().unwrap(), b"V\x05\x0012369");
        assert!(ui.pattern.borrow().dots().is_empty());

        // Too many wrong ones: the input is off and the seconds show.
        link.deliver(LockEvent::Throttled);
        pump();
        assert!(text_of(window, ID_MESSAGE).ends_with("(30)"));
        assert!(!enabled(window, IDOK) && !enabled(window, ID_INPUT));
        let past = Instant::now() - RetryPause::LENGTH;
        ui.pause.set(Some(RetryPause::new(past)));
        message(window, WM_TIMER, PAUSE_TIMER, 0);
        assert_eq!(text_of(window, ID_MESSAGE), "");
        assert!(enabled(window, IDOK) && enabled(window, ID_INPUT));

        // Too short a line is forgotten.
        message(pad, WM_LBUTTONDOWN, 0, at(0));
        message(pad, WM_LBUTTONUP, 0, at(0));
        pump();
        assert_eq!(text_of(window, ID_INPUT), "");
        assert!(sent.try_recv().is_err());
        // SAFETY: the test's dialog, on its thread.
        unsafe { DestroyWindow(window) };
        link.deliver(LockEvent::Wrong); // nobody listens any more
    }

    /// Answers as Android would: 1236 (or 1234 for a PIN) is right, every third wrong one throttles.
    fn show(kind: CredentialKind, right: &'static [u8]) {
        let (send, sent) = std::sync::mpsc::channel::<Vec<u8>>();
        let link = LockLink::new(move |message| send.send(message[3..].to_vec()).is_ok());
        std::thread::scope(|scope| {
            let link = &link;
            scope.spawn(move || {
                let mut wrong = 0;
                while let Ok(credential) = sent.recv_timeout(std::time::Duration::from_secs(300)) {
                    link.deliver(if credential == right {
                        LockEvent::Unlocked
                    } else {
                        wrong += 1;
                        if wrong % 3 == 0 {
                            LockEvent::Throttled
                        } else {
                            LockEvent::Wrong
                        }
                    });
                    if credential == right {
                        break;
                    }
                }
            });
            println!("{:?}", ask(kind, link));
        });
    }

    #[test]
    #[ignore = "shows the window; draw or type 1-2-3-6, a wrong one three times counts down"]
    fn asks_for_a_pattern() {
        show(CredentialKind::Pattern, b"1236");
    }

    #[test]
    #[ignore = "shows the window; the PIN is 1234"]
    fn asks_for_a_pin() {
        show(CredentialKind::Pin, b"1234");
    }
}
