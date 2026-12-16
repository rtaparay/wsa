// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A menu of names with pictures at the mouse pointer, for a process without a window (the menu half
//! of `PickApp` in `legacy/src/gui/ShareMenu.cpp`).
#![allow(unsafe_code)]

use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, InsertMenuItemW, MENUITEMINFOW, MIIM_BITMAP, MIIM_ID, MIIM_STRING, SM_CXSMICON,
    SM_MENUDROPALIGNMENT, SetForegroundWindow, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_core::{HSTRING, PWSTR};
use wsa_core::config::PRODUCT;
use wsa_gui::gdi::Menu;
use wsa_gui::geom::RectI;
use wsa_gui::sys;
use wsa_gui::win::{Class, ClassLook, Create, Handler, Msg};

/// A row of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub label: String,
    /// Square, premultiplied BGRA; empty: none.
    pub icon: Vec<u8>,
}

/// The menu's owner: an invisible window at the pointer (its monitor's DPI sizes the icons).
struct Owner;

impl Handler for Owner {
    fn handle(self: &Rc<Self>, _: &Msg) -> Option<isize> {
        None
    }
}

/// A menu item's picture: 32-bit premultiplied BGRA, top-down, which menus draw with its alpha.
struct Bitmap(HBITMAP);

impl Bitmap {
    fn new(pixels: &[u8], px: i32) -> Option<Self> {
        let side = usize::try_from(px).ok().filter(|&side| side > 0)?;
        if pixels.len() != side * side * 4 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px,
                biHeight: -px,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` describes px * px pixels of 4 bytes, the length of `pixels`; the section is
        // ours and fresh, so the two do not overlap.
        unsafe {
            let bitmap = CreateDIBSection(None, &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0).ok()?;
            let bitmap = Self(bitmap);
            if bits.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
            Some(bitmap)
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: our own bitmap, in no menu and no DC any more.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// Shows the menu at the mouse pointer and waits for the choice: the item's index, None when it closed
/// without one. `items` gets the size of the pictures in pixels.
///
/// # Errors
/// The menu could not be shown.
pub(crate) fn choose(items: impl FnOnce(i32) -> Vec<Item>) -> wsa_win::Result<Option<usize>> {
    let (x, y) = sys::cursor();
    let with = Create {
        title: PRODUCT,
        style: WS_POPUP,
        ex_style: WS_EX_TOOLWINDOW,
        rect: RectI::new(x, y, x + 1, y + 1),
        ..Default::default()
    };
    let owner = Class::<Owner>::register("WSARust.ShareMenu", ClassLook::default())?.create(&Rc::new(Owner), &with)?;
    let px = sys::metric(SM_CXSMICON, sys::dpi(owner));
    let chosen = track(owner, (x, y), &items(px), px);
    sys::destroy(owner);
    chosen
}

fn track(owner: HWND, (x, y): (i32, i32), items: &[Item], px: i32) -> wsa_win::Result<Option<usize>> {
    let menu = Menu::popup().ok_or_else(|| wsa_win::Error::last("CreatePopupMenu"))?;
    let mut bitmaps = Vec::new(); // the menu draws them: dropped after it is closed
    for (i, item) in (0u32..).zip(items) {
        let label = HSTRING::from(item.label.replace('&', "&&")); // '&' would mark a mnemonic
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STRING,
            wID: i + 1,
            dwTypeData: PWSTR(label.as_ptr().cast_mut()), // only read
            ..Default::default()
        };
        if let Some(bitmap) = Bitmap::new(&item.icon, px) {
            info.fMask |= MIIM_BITMAP;
            info.hbmpItem = bitmap.0;
            bitmaps.push(bitmap);
        }
        // SAFETY: `info` has its size set; the label lives across the call, which copies it.
        let _ = unsafe { InsertMenuItemW(menu.get(), i, true, &raw const info) };
    }
    // SAFETY: plain values and our own window and menu. The owner must be the foreground window, or
    // the menu would not close on a click elsewhere; the posted message ends its turn there.
    let chosen = unsafe {
        let _ = SetForegroundWindow(owner);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) == 0 {
            TPM_LEFTALIGN
        } else {
            TPM_RIGHTALIGN
        };
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | align;
        TrackPopupMenuEx(menu.get(), flags.0, x, y, owner, None).0
    };
    sys::post(owner, WM_NULL, 0, 0);
    drop(menu);
    drop(bitmaps);
    Ok(usize::try_from(chosen)
        .ok()
        .and_then(|id| id.checked_sub(1))
        .filter(|&index| index < items.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{name, on_hidden_desktop, window};
    use std::cell::Cell;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_RETURN};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, WM_KEYDOWN, WM_TIMER};
    use windows_core::w;

    /// Presses the keys in the menu, one at each tick.
    struct Keys {
        keys: Cell<&'static [VIRTUAL_KEY]>,
        picture: Cell<Option<&'static str>>,
    }

    impl Handler for Keys {
        fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
            // SAFETY: static names.
            let menu = unsafe { FindWindowW(w!("#32768"), None) }.unwrap_or_default();
            if msg.id != WM_TIMER || !sys::is_visible(menu) {
                return None;
            }
            if let Some(picture) = self.picture.take() {
                window(menu).save(&name(picture, (96, false)));
            }
            if let [key, rest @ ..] = self.keys.get() {
                self.keys.set(rest);
                sys::post(menu, WM_KEYDOWN, usize::from(key.0), 0);
            }
            Some(0)
        }
    }

    #[test]
    fn the_menu_is_answered() {
        const RUNS: [(&[VIRTUAL_KEY], Option<usize>); 3] = [
            (&[VK_DOWN, VK_DOWN, VK_RETURN], Some(1)),
            (&[VK_ESCAPE], None),
            (&[VK_DOWN, VK_RETURN], Some(0)),
        ];
        for (run, (keys, chosen)) in RUNS.into_iter().enumerate() {
            on_hidden_desktop(move || {
                let helper = Rc::new(Keys {
                    keys: Cell::new(keys),
                    picture: Cell::new((run == 0).then_some("share")),
                });
                let class = Class::<Keys>::register("WSARust.Test.Keys", ClassLook::default()).unwrap();
                let hwnd = class.create(&helper, &Create::default()).unwrap();
                sys::set_timer(hwnd, 1, Duration::from_millis(30));
                let items = |px: i32| {
                    let icon = |bgra: [u8; 4]| bgra.repeat((px * px) as usize);
                    let item = |label: &str, icon| Item {
                        label: label.into(),
                        icon,
                    };
                    vec![
                        item("Camera & Gallery", icon([0xC0, 0x67, 0x00, 0xFF])),
                        item("Firefox", icon([0x10, 0x50, 0xF0, 0xFF])),
                        item("No icon", Vec::new()),
                        item(&"A very long name ".repeat(6), icon([0x40, 0x80, 0x40, 0x80])),
                    ]
                };
                assert_eq!(choose(items).unwrap(), chosen, "{keys:?}");
                sys::destroy(hwnd);
            });
        }
    }

    #[test]
    fn pictures_have_the_size_of_the_menu() {
        assert!(Bitmap::new(&[0; 16 * 16 * 4], 16).is_some());
        assert!(Bitmap::new(&[0; 16], 16).is_none());
        assert!(Bitmap::new(&[], 0).is_none());
    }
}
