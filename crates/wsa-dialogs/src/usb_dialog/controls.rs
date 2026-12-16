// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The native controls of the USB dialog: Windows owns their keyboard, hit testing and
//! accessibility. Safe calls on a report list view, a check box and a button, and the news of
//! devices that come and go.
#![allow(unsafe_code)]

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, HFONT, SetWindowRgn};
use windows::Win32::UI::Controls::{
    BST_CHECKED, HDM_GETITEMRECT, LIST_VIEW_ITEM_STATE_FLAGS, LVCF_TEXT, LVCOLUMNW, LVIF_TEXT, LVIS_FOCUSED,
    LVIS_SELECTED, LVITEMW, LVM_DELETEALLITEMS, LVM_ENSUREVISIBLE, LVM_GETCOLUMNWIDTH, LVM_GETHEADER, LVM_GETHOTITEM,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETBKCOLOR, LVM_SETCOLUMNWIDTH,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR,
    LVNI_SELECTED, LVS_EX_FULLROWSELECT, LVS_EX_LABELTIP, LVS_NOSORTHEADER, LVS_OWNERDRAWFIXED, LVS_REPORT,
    LVS_SHOWSELALWAYS, LVS_SINGLESEL, SetWindowTheme, WC_LISTVIEWW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CreateWindowExW, DBT_DEVTYP_DEVICEINTERFACE,
    DEV_BROADCAST_DEVICEINTERFACE_W, DEVICE_NOTIFY_ALL_INTERFACE_CLASSES, DEVICE_NOTIFY_WINDOW_HANDLE, HDEVNOTIFY,
    HMENU, RegisterDeviceNotificationW, SendMessageW, UISF_HIDEFOCUS, UnregisterDeviceNotification, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_QUERYUISTATE, WM_SETFONT, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};
use windows_core::{HSTRING, PCWSTR, PWSTR, w};
use wsa_gui::geom::{RectF, RectI};
use wsa_gui::{sys, win};

/// What a control's scroll bars and marks are drawn for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scheme {
    Explorer,
    /// A list's header.
    Header,
}

fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    // SAFETY: the callers below pass plain values or pointers to what outlives the call, as the
    // message expects; a stale window only makes it fail.
    unsafe { SendMessageW(hwnd, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }.0
}

fn create(parent: HWND, class: PCWSTR, text: &str, style: u32, id: u32) -> HWND {
    let text = HSTRING::from(text);
    let style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(style);
    // SAFETY: a system class; the strings live across the call; no creation parameter.
    let created = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &text,
            style,
            0,
            0,
            1,
            1,
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(win::instance()),
            None,
        )
    };
    created.unwrap_or_default()
}

pub(super) fn check_box(parent: HWND, text: &str, id: u32) -> HWND {
    create(parent, w!("BUTTON"), text, WS_VISIBLE.0 | BS_AUTOCHECKBOX as u32, id)
}

/// Hidden at first.
pub(super) fn push_button(parent: HWND, text: &str, id: u32) -> HWND {
    create(parent, w!("BUTTON"), text, BS_PUSHBUTTON as u32, id)
}

pub(super) fn is_checked(check_box: HWND) -> bool {
    send(check_box, BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize
}

/// The control has the focus, and it is drawn: the user moves with the keyboard.
pub(super) fn shows_focus(control: HWND) -> bool {
    sys::has_focus(control) && send(control, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0
}

/// The font's owner keeps it until it has given the next one.
pub(super) fn set_font(control: HWND, font: HFONT) {
    send(control, WM_SETFONT, font.0 as usize, 1);
}

pub(super) fn set_scheme(control: HWND, scheme: Scheme, dark: bool) {
    let name = match (scheme, dark) {
        (_, false) => w!("Explorer"),
        (Scheme::Explorer, true) => w!("DarkMode_Explorer"),
        (Scheme::Header, true) => w!("DarkMode_ItemsView"),
    };
    // SAFETY: static strings; a stale window only makes the call fail.
    let _ = unsafe { SetWindowTheme(control, name, None) };
}

/// Windows 11 rounds the dialog's corners.
pub(super) fn round_window(dialog: HWND) {
    let corners = DWMWCP_ROUND;
    // SAFETY: the attribute takes a value of this type and size.
    let _ = unsafe {
        DwmSetWindowAttribute(
            dialog,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        )
    };
}

/// Cuts a control `width` x `height` pixels big to round corners.
pub(super) fn round_control(control: HWND, width: i32, height: i32, diameter: i32) {
    // SAFETY: the window owns the region once it has taken it; else it is ours to delete.
    unsafe {
        let corners = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        if !corners.is_invalid() && SetWindowRgn(control, Some(corners), true) == 0 {
            let _ = DeleteObject(corners.into());
        }
    }
}

/// A list with columns whose rows the dialog draws (`WM_DRAWITEM`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct List(pub HWND);

impl List {
    pub fn new(parent: HWND, name: &str, columns: &[String], id: u32) -> Self {
        let style =
            WS_VISIBLE.0 | LVS_REPORT | LVS_OWNERDRAWFIXED | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER;
        let list = Self(create(parent, WC_LISTVIEWW, name, style, id));
        // No LVS_EX_DOUBLEBUFFER: the buffered paint fills the background itself, never asking
        // WM_ERASEBKGND. Rows and background both go through d2d::paint, which buffers already.
        let extended = LVS_EX_FULLROWSELECT | LVS_EX_LABELTIP;
        send(list.0, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, extended as isize);
        for (i, name) in columns.iter().enumerate() {
            let text = HSTRING::from(name.as_str());
            let column = LVCOLUMNW {
                mask: LVCF_TEXT,
                pszText: PWSTR(text.as_ptr().cast_mut()), // only read
                ..Default::default()
            };
            send(list.0, LVM_INSERTCOLUMNW, i, &raw const column as isize);
        }
        list
    }

    pub fn header(self) -> HWND {
        HWND(send(self.0, LVM_GETHEADER, 0, 0) as *mut _)
    }

    /// The colours of what the list draws itself (0x00BBGGRR).
    pub fn set_colors(self, text: u32, background: u32) {
        send(self.0, LVM_SETBKCOLOR, 0, background as isize);
        send(self.0, LVM_SETTEXTBKCOLOR, 0, background as isize);
        send(self.0, LVM_SETTEXTCOLOR, 0, text as isize);
    }

    pub fn clear(self) {
        send(self.0, LVM_DELETEALLITEMS, 0, 0);
    }

    /// Adds row `row` (the next one); false when the list did not take it. The texts are what
    /// screen readers and the label tips read.
    pub fn add(self, row: usize, cells: &[String]) -> bool {
        for (i, cell) in cells.iter().enumerate() {
            let text = HSTRING::from(cell.as_str());
            let item = LVITEMW {
                mask: LVIF_TEXT,
                iItem: row as i32,
                iSubItem: i as i32,
                pszText: PWSTR(text.as_ptr().cast_mut()), // only read
                ..Default::default()
            };
            let item = &raw const item as isize;
            if i > 0 {
                send(self.0, LVM_SETITEMTEXTW, row, item);
            } else if send(self.0, LVM_INSERTITEMW, 0, item) < 0 {
                return false;
            }
        }
        true
    }

    pub fn selected(self) -> Option<usize> {
        usize::try_from(send(self.0, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)).ok()
    }

    pub fn select(self, row: usize) {
        let state = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        let item = LVITEMW {
            state,
            stateMask: state,
            ..Default::default()
        };
        send(self.0, LVM_SETITEMSTATE, row, &raw const item as isize);
        send(self.0, LVM_ENSUREVISIBLE, row, 0);
    }

    /// The row under the pointer.
    pub fn hot(self) -> Option<usize> {
        usize::try_from(send(self.0, LVM_GETHOTITEM, 0, 0)).ok()
    }

    pub fn column_width(self, column: usize) -> i32 {
        send(self.0, LVM_GETCOLUMNWIDTH, column, 0) as i32
    }

    pub fn set_column_width(self, column: usize, width: i32) {
        send(self.0, LVM_SETCOLUMNWIDTH, column, width as isize);
    }
}

/// A header's column, client pixels of the header.
pub(super) fn header_cell(header: HWND, column: usize) -> RectF {
    let mut r = RECT::default();
    send(header, HDM_GETITEMRECT, column, &raw mut r as isize);
    RectI::new(r.left, r.top, r.right, r.bottom).to_f()
}

/// `WM_DEVICECHANGE` for every device interface that comes or goes, until dropped.
pub(super) struct DeviceWatch(HDEVNOTIFY);

impl DeviceWatch {
    pub fn new(window: HWND) -> Option<Self> {
        let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
            dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
            dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
            ..Default::default()
        };
        let flags = DEVICE_NOTIFY_WINDOW_HANDLE | DEVICE_NOTIFY_ALL_INTERFACE_CLASSES;
        // SAFETY: the window is ours; the filter has its size and kind set and lives across the call.
        unsafe { RegisterDeviceNotificationW(HANDLE(window.0), (&raw const filter).cast(), flags) }
            .ok()
            .map(Self)
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        // SAFETY: registered above, not used again.
        let _ = unsafe { UnregisterDeviceNotification(self.0) };
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
    use windows::Win32::UI::WindowsAndMessaging::{BM_SETCHECK, WM_DPICHANGED, WM_KEYDOWN, WM_TIMER};
    use wsa_gui::win::{Handler, Msg};

    pub fn check(check_box: HWND) {
        send(check_box, BM_SETCHECK, BST_CHECKED.0 as usize, 0);
    }

    /// The dialog comes to a screen of that DPI.
    pub fn change_dpi(dialog: HWND, dpi: u32) {
        let at = sys::window_rect(dialog);
        let suggested = RECT {
            left: at.left,
            top: at.top,
            right: at.right,
            bottom: at.bottom,
        };
        let both = win::make_long(dpi, dpi);
        send(dialog, WM_DPICHANGED, both, &raw const suggested as isize);
    }

    /// Answers the question over `dialog` with these keys.
    pub fn answer(dialog: HWND, keys: &'static [VIRTUAL_KEY]) {
        struct Keys(Cell<&'static [VIRTUAL_KEY]>);
        impl Handler for Keys {
            fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
                if msg.id != WM_TIMER || msg.wparam != 77 {
                    return None;
                }
                if !sys::is_enabled(msg.hwnd)
                    && let [key, rest @ ..] = self.0.get()
                {
                    self.0.set(rest);
                    sys::post(sys::focus(), WM_KEYDOWN, usize::from(key.0), 0);
                }
                Some(0)
            }
        }
        win::subclass(dialog, 77, Rc::new(Keys(Cell::new(keys))));
        sys::set_timer(dialog, 77, Duration::from_millis(30));
    }
}
