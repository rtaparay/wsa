// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Window classes, window procedures and the link between a window and the Rust object behind it:
//! the `FromWindow`/`Proc` pattern of `legacy/src/gui/Widgets.cpp`, `MainWindow.cpp`,
//! `AppsPanel.cpp` and `Dialogs.cpp` (the object in `GWLP_USERDATA`, set at `WM_NCCREATE`, cleared
//! at `WM_NCDESTROY`), and the message loops.
//!
//! # The pattern
//!
//! Win32 re-enters window procedures: `SetWindowText`, `SetFocus`, `EnableWindow`, `MoveWindow`, a
//! popup menu or a modal dialog called from a handler all deliver messages to the same window
//! before they return. A handler that took `&mut self` would alias itself there. So:
//!
//! - A window's object implements [`Handler`], lives in an [`Rc`] and gets every message as
//!   `handle(self: &Rc<Self>, msg: &Msg)`. No `&mut` to it is ever made by this crate.
//! - The window owns one strong reference from `WM_NCCREATE` to `WM_NCDESTROY`, and every message
//!   runs on a strong reference of its own: a message that destroys the window, or a nested message
//!   loop during which it goes, never leaves a handler on a freed object.
//! - The object keeps its state in [`Cell`]s and
//!   [`RefCell`](std::cell::RefCell)s. **The one rule: no `RefCell` borrow stays alive across a call
//!   that can deliver a message** (the calls above, `SendMessage`, [`crate::dialogs`],
//!   [`crate::menus`], a hook of another object). Take what the call needs out of the cell, let the
//!   borrow end, then call. A mistake is a panic that names the line, not undefined behaviour.
//! - Painting only reads: a paint closure may hold borrows, it calls nothing that sends messages.
//!
//! [`Msg`] is made by this module only, so its accessors ([`Msg::draw_item`], [`Msg::dpi_changed`],
//! ...) can read the structures behind `lparam` safely: a handler needs no `unsafe` code.
//!
//! ```no_run
//! use std::{cell::Cell, rc::Rc};
//! use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_PAINT, WS_OVERLAPPEDWINDOW};
//! use wsa_gui::{d2d, sys, theme, win};
//!
//! struct Counter { fonts: d2d::Fonts, clicks: Cell<u32> }
//! impl win::Handler for Counter {
//!     fn handle(self: &Rc<Self>, msg: &win::Msg) -> Option<isize> {
//!         match msg.id {
//!             WM_LBUTTONDOWN => { self.clicks.set(self.clicks.get() + 1); sys::invalidate(msg.hwnd); Some(0) }
//!             WM_PAINT => { d2d::paint_window(msg.hwnd, &self.fonts, |c| c.clear(theme::base()), None); Some(0) }
//!             _ => None, // DefWindowProcW
//!         }
//!     }
//! }
//! let class = win::Class::<Counter>::register("WSARust.Counter", win::ClassLook::default()).unwrap();
//! let counter = Rc::new(Counter { fonts: d2d::Fonts::new(96), clicks: Cell::new(0) });
//! let hwnd = class.create(&counter, &win::Create { title: "Counter", style: WS_OVERLAPPEDWINDOW, ..Default::default() }).unwrap();
//! win::message_loop(hwnd, None, |_| false);
//! ```
#![allow(unsafe_code)]

use crate::gdi::Accelerators;
use crate::geom::RectI;
use std::any::TypeId;
use std::cell::Cell;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH, HDC, HGDIOBJ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, NMHDR};
use windows::Win32::UI::Shell::{
    DefSubclassProc, DragFinish, DragQueryFileW, GetWindowSubclass, HDROP, RemoveWindowSubclass, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, HICON, HMENU, IDC_ARROW, IsDialogMessageW, LoadCursorW, MINMAXINFO, MSG, PostQuitMessage,
    RegisterClassExW, SetWindowLongPtrW, TranslateMessage, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE,
    WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_DRAWITEM,
    WM_DROPFILES, WM_GETDLGCODE, WM_GETMINMAXINFO, WM_MEASUREITEM, WM_NCCREATE, WM_NCDESTROY, WM_NOTIFY,
    WNDCLASS_STYLES, WNDCLASSEXW,
};
use windows_core::{HSTRING, PCWSTR};
use wsa_win::{Error, Result};

/// An object that handles the messages of its window (or of a control it subclasses). See the
/// [module docs](self) for the rules.
pub trait Handler: 'static {
    /// One message; `None` lets Windows handle it ([`Msg::default`]), `Some` is the procedure's result.
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize>;
}

/// What handles a message nobody took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fallback {
    Window,
    Subclass,
}

/// A message being handled. Only this crate makes them, for the time of one window procedure call.
#[derive(Debug)]
pub struct Msg {
    /// The window it is for.
    pub hwnd: HWND,
    /// `WM_...`.
    pub id: u32,
    pub wparam: usize,
    pub lparam: isize,
    fallback: Fallback,
}

impl Msg {
    /// What Windows does with it (`DefWindowProcW`; `DefSubclassProc` for a subclassed control):
    /// for a handler that acts before or after that. The result is the message's.
    pub fn default(&self) -> isize {
        let (w, l) = (WPARAM(self.wparam), LPARAM(self.lparam));
        // SAFETY: forwards the message this window procedure call received.
        unsafe {
            match self.fallback {
                Fallback::Window => DefWindowProcW(self.hwnd, self.id, w, l).0,
                Fallback::Subclass => DefSubclassProc(self.hwnd, self.id, w, l).0,
            }
        }
    }

    /// `T` behind `lparam` of message `id`.
    fn read<T: Copy>(&self, id: u32) -> Option<T> {
        if self.id != id || self.lparam == 0 {
            return None;
        }
        // SAFETY: every caller passes a message whose lparam Windows documents as a pointer to a T
        // that is valid while the message is handled (a Msg exists only then). These messages are
        // sent, never posted (sys::post refuses them), and Windows marshals them between processes.
        Some(unsafe { std::ptr::read_unaligned(self.lparam as *const T) })
    }

    /// The point of a mouse message (`GET_X_LPARAM`, `GET_Y_LPARAM`): client pixels, screen pixels
    /// for `WM_MOUSEWHEEL` and `WM_CONTEXTMENU`.
    #[must_use]
    pub fn point(&self) -> (i32, i32) {
        (signed_low(self.lparam as usize), signed_high(self.lparam as usize))
    }

    /// `WM_MOUSEWHEEL`: `GET_WHEEL_DELTA_WPARAM`.
    #[must_use]
    pub fn wheel_delta(&self) -> i32 {
        signed_high(self.wparam)
    }

    /// `WM_COMMAND`: the command or control id, the notification code and the control (none for a
    /// menu or an accelerator).
    #[must_use]
    pub fn command(&self) -> Option<(u32, u32, HWND)> {
        (self.id == WM_COMMAND).then(|| (loword(self.wparam), hiword(self.wparam), HWND(self.lparam as *mut _)))
    }

    /// `WM_ACTIVATE`: the window became active (true) or was left.
    #[must_use]
    pub fn activated(&self) -> Option<bool> {
        (self.id == WM_ACTIVATE).then(|| loword(self.wparam) != WA_INACTIVE)
    }

    /// `WM_CONTEXTMENU`: the window clicked and the screen point, no point when the keyboard asked.
    #[must_use]
    pub fn context_menu(&self) -> Option<(HWND, Option<(i32, i32)>)> {
        (self.id == WM_CONTEXTMENU).then(|| {
            let point = self.point();
            (HWND(self.wparam as *mut _), (point != (-1, -1)).then_some(point))
        })
    }

    /// `WM_DPICHANGED`: the new DPI and the rectangle Windows suggests.
    #[must_use]
    pub fn dpi_changed(&self) -> Option<(u32, RectI)> {
        self.read::<RECT>(WM_DPICHANGED)
            .map(|r| (hiword(self.wparam), RectI::new(r.left, r.top, r.right, r.bottom)))
    }

    /// `WM_DRAWITEM`.
    #[must_use]
    pub fn draw_item(&self) -> Option<DRAWITEMSTRUCT> {
        self.read(WM_DRAWITEM)
    }

    /// `WM_MEASUREITEM`: what is measured; answer with [`Msg::set_item_size`].
    #[must_use]
    pub fn measure_item(&self) -> Option<MEASUREITEMSTRUCT> {
        self.read(WM_MEASUREITEM)
    }

    /// `WM_MEASUREITEM`: the item's size (a width of 0 keeps what Windows had, for list rows).
    pub fn set_item_size(&self, width: u32, height: u32) {
        if self.id != WM_MEASUREITEM || self.lparam == 0 {
            return;
        }
        let item = self.lparam as *mut MEASUREITEMSTRUCT;
        // SAFETY: as in `read`; Windows documents the structure as written by the owner.
        unsafe {
            if width != 0 {
                (*item).itemWidth = width;
            }
            (*item).itemHeight = height;
        }
    }

    /// `WM_GETMINMAXINFO`: the smallest size the user can give the window (window pixels).
    pub fn set_min_track(&self, width: i32, height: i32) {
        if self.id != WM_GETMINMAXINFO || self.lparam == 0 {
            return;
        }
        // SAFETY: as in `read`; the structure is documented as written by the window.
        unsafe { (*(self.lparam as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: width, y: height } };
    }

    /// `WM_NOTIFY`'s header (the control and its code). The control's own structure, if the code has
    /// one, starts with it at `lparam`.
    #[must_use]
    pub fn notify(&self) -> Option<NMHDR> {
        self.read(WM_NOTIFY)
    }

    /// `WM_CTLCOLORSTATIC`, `WM_CTLCOLOREDIT`, `WM_CTLCOLORBTN`: the DC to set up and the control.
    #[must_use]
    pub fn control_color(&self) -> Option<(HDC, HWND)> {
        matches!(self.id, WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN)
            .then(|| (HDC(self.wparam as *mut _), HWND(self.lparam as *mut _)))
    }

    /// `WM_GETDLGCODE` asked about one message: its id and its wParam (a key).
    #[must_use]
    pub fn dialog_code_message(&self) -> Option<(u32, usize)> {
        self.read::<MSG>(WM_GETDLGCODE).map(|m| (m.message, m.wParam.0))
    }

    /// `WM_DROPFILES`: the files dropped. The drop is over after this (`DragFinish`): call it once.
    #[must_use]
    pub fn dropped_files(&self) -> Option<Vec<PathBuf>> {
        if self.id != WM_DROPFILES {
            return None;
        }
        let drop = HDROP(self.wparam as *mut _);
        let mut files = Vec::new();
        // SAFETY: the handle of a WM_DROPFILES, released by DragFinish below; each buffer holds the
        // length DragQueryFileW just told plus its NUL.
        unsafe {
            for i in 0..DragQueryFileW(drop, u32::MAX, None) {
                let mut path = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let n = DragQueryFileW(drop, i, Some(&mut path)) as usize;
                if n > 0 {
                    path.truncate(n);
                    files.push(PathBuf::from(
                        <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&path),
                    ));
                }
            }
            DragFinish(drop);
        }
        Some(files)
    }
}

/// `LOWORD`.
#[must_use]
pub const fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

/// `HIWORD`.
#[must_use]
pub const fn hiword(v: usize) -> u32 {
    ((v >> 16) & 0xFFFF) as u32
}

fn signed_low(v: usize) -> i32 {
    i32::from(loword(v) as u16 as i16)
}

fn signed_high(v: usize) -> i32 {
    i32::from(hiword(v) as u16 as i16)
}

/// `MAKEWPARAM` / `MAKELPARAM`.
#[must_use]
pub const fn make_long(low: u32, high: u32) -> usize {
    ((low & 0xFFFF) | ((high & 0xFFFF) << 16)) as usize
}

/// This module's instance.
#[must_use]
pub fn instance() -> HINSTANCE {
    // SAFETY: no name: the module of the running executable, not reference-counted.
    unsafe { GetModuleHandleW(None) }.map(Into::into).unwrap_or_default()
}

/// What a class looks like besides its procedure.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClassLook {
    /// `CS_...` (0: `CS_DBLCLKS`).
    pub style: WNDCLASS_STYLES,
    /// Erased with black, which is transparent on Mica (top-level windows). Others paint every pixel.
    pub black_background: bool,
    /// The icons of a top-level window; the class does not own them ([`crate::gdi::Icon`]).
    pub icon: HICON,
    pub small_icon: HICON,
}

/// The classes registered, with the type of the object behind each (a class never changes type).
static CLASSES: Mutex<Vec<(String, TypeId)>> = Mutex::new(Vec::new());

/// A window class whose windows belong to objects of type `T`.
pub struct Class<T> {
    name: HSTRING,
    _object: PhantomData<fn(T)>,
}

impl<T> std::fmt::Debug for Class<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Class").field(&self.name).finish()
    }
}

impl<T: Handler> Class<T> {
    /// Registers class `name` (once per process; later calls return the same class).
    ///
    /// # Errors
    /// The error of `RegisterClassExW`, or `ERROR_CLASS_ALREADY_EXISTS` when `name` is another type's.
    pub fn register(name: &str, look: ClassLook) -> Result<Self> {
        const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
        let class = Self {
            name: HSTRING::from(name),
            _object: PhantomData,
        };
        let mut classes = CLASSES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, owner)) = classes.iter().find(|(n, _)| n == name) {
            return if *owner == TypeId::of::<T>() {
                Ok(class)
            } else {
                Err(Error::new("RegisterClassExW", ERROR_CLASS_ALREADY_EXISTS))
            };
        }
        // SAFETY: the system arrow cursor, shared.
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let background = if look.black_background {
            // SAFETY: a stock object, never deleted.
            unsafe { GetStockObject(BLACK_BRUSH) }
        } else {
            HGDIOBJ::default()
        };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: if look.style.0 == 0 { CS_DBLCLKS } else { look.style },
            lpfnWndProc: Some(window_proc::<T>),
            hInstance: instance(),
            hCursor: arrow,
            hbrBackground: HBRUSH(background.0),
            hIcon: look.icon,
            hIconSm: look.small_icon,
            lpszClassName: PCWSTR(class.name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: `wc` and the name it points to live across the call (Windows copies them).
        if unsafe { RegisterClassExW(&raw const wc) } == 0 {
            return Err(Error::last("RegisterClassExW"));
        }
        classes.push((name.to_owned(), TypeId::of::<T>()));
        Ok(class)
    }

    /// Creates a window that belongs to `object` (see the [module docs](self)). `WM_CREATE` is
    /// handled before this returns.
    ///
    /// # Errors
    /// The error of `CreateWindowExW`.
    pub fn create(&self, object: &Rc<T>, with: &Create<'_>) -> Result<HWND> {
        let handoff: Handoff<T> = Cell::new(Some(Rc::clone(object)));
        let title = HSTRING::from(with.title);
        // SAFETY: the strings and `handoff` live across the call; only window_proc::<T> reads
        // `handoff`, at this window's WM_NCCREATE, which comes during the call on this thread.
        unsafe {
            CreateWindowExW(
                with.ex_style,
                &self.name,
                &title,
                with.style,
                with.rect.left,
                with.rect.top,
                with.rect.width(),
                with.rect.height(),
                with.parent,
                (with.id != 0).then_some(HMENU(with.id as isize as *mut _)),
                Some(instance()),
                Some((&raw const handoff).cast()),
            )
        }
        .map_err(|e| Error::from_windows("CreateWindowExW", &e))
    }
}

/// How a window is created.
#[derive(Debug, Clone, Copy)]
pub struct Create<'a> {
    pub title: &'a str,
    pub style: WINDOW_STYLE,
    pub ex_style: WINDOW_EX_STYLE,
    pub rect: RectI,
    /// The parent of a child window, the owner of a top-level one.
    pub parent: Option<HWND>,
    /// A child window's control id.
    pub id: i32,
}

impl Default for Create<'_> {
    fn default() -> Self {
        Self {
            title: "",
            style: WINDOW_STYLE(0),
            ex_style: WINDOW_EX_STYLE(0),
            rect: RectI::new(0, 0, 10, 10),
            parent: None,
            id: 0,
        }
    }
}

/// How the window's reference travels through `CreateWindowExW`: what WM_NCCREATE does not take is
/// dropped by `create`.
type Handoff<T> = Cell<Option<Rc<T>>>;

unsafe extern "system" fn window_proc<T: Handler>(hwnd: HWND, id: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = Msg {
        hwnd,
        id,
        wparam: wparam.0,
        lparam: lparam.0,
        fallback: Fallback::Window,
    };
    if id == WM_NCCREATE {
        // SAFETY: windows of this class are made by Class::<T>::create only (the name is private to
        // this process and bound to T), which passes a Handoff<T> that outlives CreateWindowExW.
        let object = unsafe {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            (*create.lpCreateParams.cast_const().cast::<Handoff<T>>()).take()
        };
        if let Some(object) = object {
            // SAFETY: the window's user data holds this strong reference until WM_NCDESTROY.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(object) as isize) };
        }
    }
    // SAFETY: reads what this procedure stored.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const T;
    if raw.is_null() {
        return LRESULT(msg.default()); // before WM_NCCREATE
    }
    let object = if id == WM_NCDESTROY {
        // SAFETY: takes the window's strong reference back; nothing finds it any more.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            Rc::from_raw(raw)
        }
    } else {
        // SAFETY: `raw` came from Rc::into_raw and the window still holds that reference. The new one
        // keeps the object while this message runs, whatever happens to the window.
        unsafe {
            Rc::increment_strong_count(raw);
            Rc::from_raw(raw)
        }
    };
    LRESULT(object.handle(&msg).unwrap_or_else(|| msg.default()))
}

/// Puts `object` in front of a control's own window procedure (`SetWindowSubclass`). The control
/// holds it until it is destroyed. `id`: the subclass of this type on this control.
///
/// False when it failed or the control already has this subclass (the first one stays).
pub fn subclass<T: Handler>(control: HWND, id: usize, object: Rc<T>) -> bool {
    // SAFETY: a query; the procedure is only compared.
    if unsafe { GetWindowSubclass(control, Some(subclass_proc::<T>), id, None) }.as_bool() {
        return false;
    }
    let raw = Rc::into_raw(object);
    // SAFETY: the control's subclass holds the strong reference `raw` until WM_NCDESTROY.
    if unsafe { SetWindowSubclass(control, Some(subclass_proc::<T>), id, raw as usize) }.as_bool() {
        return true;
    }
    // SAFETY: nobody took the reference.
    drop(unsafe { Rc::from_raw(raw) });
    false
}

unsafe extern "system" fn subclass_proc<T: Handler>(
    hwnd: HWND,
    id: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    data: usize,
) -> LRESULT {
    let msg = Msg {
        hwnd,
        id,
        wparam: wparam.0,
        lparam: lparam.0,
        fallback: Fallback::Subclass,
    };
    let raw = data as *const T;
    let object = if id == WM_NCDESTROY {
        // SAFETY: the subclass ends here and its strong reference (from `subclass`) is taken back.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc::<T>), subclass);
            Rc::from_raw(raw)
        }
    } else {
        // SAFETY: as in window_proc.
        unsafe {
            Rc::increment_strong_count(raw);
            Rc::from_raw(raw)
        }
    };
    LRESULT(object.handle(&msg).unwrap_or_else(|| msg.default()))
}

/// The main window's message loop (`MainWindow::Run`): `first` sees each message before anything
/// else (true: handled - the menu bar's Alt+letter), then the accelerators, then the keyboard
/// navigation of `root` (Tab, arrows). Returns the exit code of `PostQuitMessage`.
pub fn message_loop(root: HWND, accelerators: Option<&Accelerators>, first: impl Fn(&MSG) -> bool) -> i32 {
    let mut msg = MSG::default();
    // SAFETY: `msg` is written by GetMessageW and only read by the others; -1 (an error) ends too.
    unsafe {
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            if first(&msg)
                || accelerators.is_some_and(|a| a.translate(root, &msg))
                || IsDialogMessageW(root, &raw const msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    msg.wParam.0 as i32
}

/// A modal loop for the window `dialog` (`Dialog::Run`), until `done`. A `WM_QUIT` ends it and is
/// posted again for the loop outside.
pub fn modal_loop(dialog: HWND, done: impl Fn() -> bool) {
    let mut msg = MSG::default();
    while !done() {
        // SAFETY: as in message_loop.
        unsafe {
            let got = GetMessageW(&raw mut msg, None, 0, 0).0;
            if got <= 0 {
                if got == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                return;
            }
            if !IsDialogMessageW(dialog, &raw const msg).as_bool() {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
    }
}

/// Ends the message loop of this thread (`WM_DESTROY` of the main window).
pub fn quit(code: i32) {
    // SAFETY: plain value call.
    unsafe { PostQuitMessage(code) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys;
    use std::cell::RefCell;
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, SendMessageW, WM_APP, WM_CREATE, WM_DESTROY, WM_SETTEXT, WS_CHILD, WS_POPUP,
    };

    fn message(id: u32, wparam: usize, lparam: isize) -> Msg {
        Msg {
            hwnd: HWND::default(),
            id,
            wparam,
            lparam,
            fallback: Fallback::Window,
        }
    }

    #[test]
    fn mouse_coordinates_are_signed() {
        let m = message(
            0,
            make_long(0, (-120i16 as u16).into()),
            make_long((-3i16 as u16).into(), (-5i16 as u16).into()) as isize,
        );
        assert_eq!(m.point(), (-3, -5));
        assert_eq!(m.wheel_delta(), -120);
        assert_eq!(make_long(0x34, 0x12), 0x0012_0034);
        assert_eq!((loword(0x0012_0034), hiword(0x0012_0034)), (0x34, 0x12));
    }

    #[test]
    fn accessors_answer_their_message_only() {
        assert!(message(WM_DRAWITEM, 0, 0).draw_item().is_none());
        assert!(message(WM_COMMAND, 0, 1).draw_item().is_none());
        let m = message(WM_COMMAND, make_long(7, 2), 0);
        assert_eq!(m.command().map(|(id, code, _)| (id, code)), Some((7, 2)));
        assert_eq!(message(WM_ACTIVATE, 0, 0).activated(), Some(false));
        assert_eq!(message(WM_ACTIVATE, 2, 0).activated(), Some(true));
        assert_eq!(
            message(WM_CONTEXTMENU, 0, -1).context_menu().map(|(_, p)| p),
            Some(None)
        );
    }

    #[derive(Default)]
    struct Probe {
        seen: RefCell<Vec<u32>>,
        depth: Cell<u32>,
        deepest: Cell<u32>,
    }

    impl Handler for Probe {
        fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
            self.seen.borrow_mut().push(msg.id);
            self.depth.set(self.depth.get() + 1);
            self.deepest.set(self.deepest.get().max(self.depth.get()));
            let result = match msg.id {
                // Re-entrant: the window sends itself a message from inside a handler.
                WM_APP => {
                    // SAFETY: plain values.
                    Some(unsafe { SendMessageW(msg.hwnd, WM_APP + 1, None, None) }.0 + 1)
                }
                0x8001 => Some(41),
                // Destroys its own window, then still uses itself.
                0x8002 => {
                    // SAFETY: our own window.
                    unsafe { DestroyWindow(msg.hwnd) }.unwrap();
                    Some(isize::try_from(self.seen.borrow().len()).unwrap())
                }
                _ => None,
            };
            self.depth.set(self.depth.get() - 1);
            result
        }
    }

    #[test]
    fn objects_live_while_their_window_and_messages_do() {
        let class = Class::<Probe>::register("WSARust.Test.Probe", ClassLook::default()).unwrap();
        let probe = Rc::new(Probe::default());
        let with = Create {
            title: "probe",
            style: WS_POPUP,
            ..Default::default()
        };
        let hwnd = class.create(&probe, &with).unwrap();
        assert_eq!(Rc::strong_count(&probe), 2, "the window holds one reference");
        assert!(probe.seen.borrow().contains(&WM_CREATE));
        let send = |id| {
            // SAFETY: plain values to our own window.
            unsafe { SendMessageW(hwnd, id, None, None) }.0
        };
        assert_eq!(send(WM_APP), 42, "a handler may be re-entered");
        assert!(probe.deepest.get() >= 2);
        sys::set_window_text(hwnd, "renamed");
        assert!(probe.seen.borrow().contains(&WM_SETTEXT));
        assert_eq!(sys::window_text(hwnd), "renamed");
        assert!(send(0x8002) > 0, "the object outlives its window inside a handler");
        assert!(probe.seen.borrow().contains(&WM_DESTROY));
        assert_eq!(Rc::strong_count(&probe), 1, "the window's reference is released");
    }

    #[test]
    fn a_failed_creation_releases_the_object() {
        let class = Class::<Probe>::register("WSARust.Test.Probe", ClassLook::default()).unwrap();
        let probe = Rc::new(Probe::default());
        // A child window without a parent cannot exist.
        let with = Create {
            style: WS_CHILD,
            ..Default::default()
        };
        assert!(class.create(&probe, &with).is_err());
        assert_eq!(Rc::strong_count(&probe), 1);
    }

    #[test]
    fn a_class_keeps_its_type() {
        struct Other;
        impl Handler for Other {
            fn handle(self: &Rc<Self>, _: &Msg) -> Option<isize> {
                None
            }
        }
        Class::<Probe>::register("WSARust.Test.Typed", ClassLook::default()).unwrap();
        assert!(Class::<Probe>::register("WSARust.Test.Typed", ClassLook::default()).is_ok());
        assert!(Class::<Other>::register("WSARust.Test.Typed", ClassLook::default()).is_err());
    }

    #[test]
    fn subclasses_see_messages_first_and_go_with_the_control() {
        struct Doubler(Cell<u32>);
        impl Handler for Doubler {
            fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
                self.0.set(self.0.get() + 1);
                (msg.id == WM_APP + 1).then(|| msg.default() * 2)
            }
        }
        let class = Class::<Probe>::register("WSARust.Test.Probe", ClassLook::default()).unwrap();
        let with = Create {
            style: WS_POPUP,
            ..Default::default()
        };
        let hwnd = class.create(&Rc::new(Probe::default()), &with).unwrap();
        let doubler = Rc::new(Doubler(Cell::new(0)));
        assert!(subclass(hwnd, 1, Rc::clone(&doubler)));
        assert!(!subclass(hwnd, 1, Rc::clone(&doubler)), "once per control and id");
        assert_eq!(Rc::strong_count(&doubler), 2);
        // SAFETY: plain values to our own window.
        assert_eq!(unsafe { SendMessageW(hwnd, WM_APP + 1, None, None) }.0, 82);
        // SAFETY: our own window.
        unsafe { DestroyWindow(hwnd) }.unwrap();
        assert_eq!(Rc::strong_count(&doubler), 1);
    }
}
