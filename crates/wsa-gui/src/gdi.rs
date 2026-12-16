// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Owners of GDI and USER objects and the guards around them: the window half of
//! `legacy/src/support/Handle.h` (`Gdi<T>`, `MenuHandle`, `AccelHandle`, `IconHandle`, `WindowDc`,
//! `PaintScope`, `SelectGuard`). The kernel handles and registry keys are `wsa_win::handle`'s; the
//! hooks and the memory DC of the C++ have one user each and stay private there.
#![allow(unsafe_code)]

use crate::geom::RectI;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteObject, EndPaint, FW_NORMAL, FillRect, FrameRect, GetDC, GetWindowDC, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, ReleaseDC, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Controls::LoadIconWithScaleDown;
use windows::Win32::UI::WindowsAndMessaging::{
    ACCEL, ACCEL_VIRT_FLAGS, CreateAcceleratorTableW, CreatePopupMenu, DestroyAcceleratorTable, DestroyIcon,
    DestroyMenu, FVIRTKEY, GetSystemMetrics, HACCEL, HICON, HMENU, MSG, SM_CXICON, SM_CXSMICON, TranslateAcceleratorW,
};
use windows_core::{HSTRING, PCWSTR};

macro_rules! owner {
    ($(#[$doc:meta])* $name:ident($raw:ty), $close:expr) => {
        $(#[$doc])*
        #[derive(Debug)]
        pub struct $name($raw);

        impl $name {
            /// The handle, still owned by `self`.
            #[must_use]
            pub fn get(&self) -> $raw {
                self.0
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY: made by this type's constructors, owned and closed once, here.
                let _ = unsafe { $close(self.0) };
            }
        }
    };
}

owner!(
    /// A solid brush.
    Brush(HBRUSH),
    |h: HBRUSH| DeleteObject(h.into())
);
owner!(
    /// A GDI font, for system controls (Direct2D draws with [`crate::d2d::Fonts`]).
    GdiFont(HFONT),
    |h: HFONT| DeleteObject(h.into())
);
owner!(
    /// A popup menu. Owned by another menu once it is a submenu there: keep only top menus here.
    Menu(HMENU),
    DestroyMenu
);
owner!(
    /// An icon loaded or extracted.
    Icon(HICON),
    DestroyIcon
);
owner!(
    /// An accelerator table.
    Accelerators(HACCEL),
    DestroyAcceleratorTable
);

impl Brush {
    /// A brush of `color` (0x00BBGGRR).
    #[must_use]
    pub fn solid(color: u32) -> Self {
        // SAFETY: plain value call.
        Self(unsafe { CreateSolidBrush(COLORREF(color)) })
    }
}

impl GdiFont {
    /// `family` with an em of `pixels` (ClearType, normal weight).
    #[must_use]
    pub fn new(family: &str, pixels: i32) -> Self {
        let family = HSTRING::from(family);
        // SAFETY: the name lives across the call.
        Self(unsafe {
            CreateFontW(
                -pixels,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                u32::from(DEFAULT_PITCH.0),
                &family,
            )
        })
    }
}

impl Menu {
    /// An empty popup menu.
    #[must_use]
    pub fn popup() -> Option<Self> {
        // SAFETY: plain call; the menu is ours.
        unsafe { CreatePopupMenu() }.ok().map(Self)
    }
}

/// The icon sizes of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSize {
    /// Alt+Tab (`SM_CXICON`).
    Big,
    /// The title bar (`SM_CXSMICON`).
    Small,
}

impl Icon {
    /// Icon resource `id` of the executable, drawn from the best image in it (not a scaled 32 px one).
    #[must_use]
    pub fn resource(id: u16, size: IconSize) -> Option<Self> {
        // SAFETY: a plain query.
        let px = unsafe {
            GetSystemMetrics(match size {
                IconSize::Big => SM_CXICON,
                IconSize::Small => SM_CXSMICON,
            })
        };
        // SAFETY: MAKEINTRESOURCEW: an id below 65536 is no pointer; the icon returned is ours.
        unsafe { LoadIconWithScaleDown(Some(crate::win::instance()), PCWSTR(id as usize as *const u16), px, px) }
            .ok()
            .map(Self)
    }

    /// Takes over an icon the caller owns (`SHDefExtractIconW`).
    ///
    /// # Safety
    /// `icon` is valid, owned by the caller and not destroyed by anybody else.
    #[must_use]
    pub unsafe fn from_raw(icon: HICON) -> Self {
        Self(icon)
    }
}

impl Accelerators {
    /// Virtual keys with their modifiers (`FCONTROL`, `FSHIFT`, `FALT`) and the command each posts.
    #[must_use]
    pub fn new(keys: &[(ACCEL_VIRT_FLAGS, u16, u16)]) -> Option<Self> {
        let table: Vec<ACCEL> = keys
            .iter()
            .map(|&(modifiers, key, cmd)| ACCEL {
                fVirt: modifiers | FVIRTKEY,
                key,
                cmd,
            })
            .collect();
        // SAFETY: the slice lives across the call; Windows copies it.
        unsafe { CreateAcceleratorTableW(&table) }.ok().map(Self)
    }

    /// Sends the command of `msg` to `window` if it is one of the keys.
    #[must_use]
    pub fn translate(&self, window: HWND, msg: &MSG) -> bool {
        // SAFETY: `msg` came from GetMessageW and lives across the call.
        unsafe { TranslateAcceleratorW(window, self.0, msg) != 0 }
    }
}

/// `PaintScope`: `BeginPaint` / `EndPaint` around a paint (`WM_PAINT`).
pub fn with_paint(hwnd: HWND, draw: impl FnOnce(HDC)) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: BeginPaint and EndPaint pair on the window that received WM_PAINT.
    let dc = unsafe { BeginPaint(hwnd, &raw mut ps) };
    if !dc.is_invalid() {
        draw(dc);
    }
    // SAFETY: closes the BeginPaint above.
    let _ = unsafe { EndPaint(hwnd, &raw const ps) };
}

/// `WindowDc`: the DC of a window's client area, or of the whole window (`frame`), during `draw`.
pub fn with_window_dc(hwnd: HWND, frame: bool, draw: impl FnOnce(HDC)) {
    // SAFETY: GetDC / GetWindowDC and ReleaseDC pair on the same window.
    unsafe {
        let dc = if frame {
            GetWindowDC(Some(hwnd))
        } else {
            GetDC(Some(hwnd))
        };
        if !dc.is_invalid() {
            draw(dc);
            ReleaseDC(Some(hwnd), dc);
        }
    }
}

/// `RECT` of a [`RectI`].
#[must_use]
pub const fn rect(r: RectI) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// `FillRect`.
pub fn fill(dc: HDC, r: RectI, brush: &Brush) {
    let r = rect(r);
    // SAFETY: the rectangle and the brush live across the call; a stale DC only makes it fail.
    unsafe { FillRect(dc, &raw const r, brush.get()) };
}

/// `FrameRect`: a border one pixel wide.
pub fn frame(dc: HDC, r: RectI, brush: &Brush) {
    let r = rect(r);
    // SAFETY: as in `fill`.
    unsafe { FrameRect(dc, &raw const r, brush.get()) };
}

/// The text and background colours of a `WM_CTLCOLOR...` answer (0x00BBGGRR).
pub fn set_text_colors(dc: HDC, text: u32, background: u32) {
    // SAFETY: plain values; a stale DC only makes the calls fail.
    unsafe {
        SetTextColor(dc, COLORREF(text));
        SetBkColor(dc, COLORREF(background));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::FCONTROL;

    #[test]
    fn objects_are_made() {
        assert!(!Brush::solid(0x20_2020).get().is_invalid());
        assert!(!GdiFont::new("Segoe UI", 13).get().is_invalid());
        assert!(Menu::popup().is_some());
        assert!(Accelerators::new(&[(FCONTROL, u16::from(b'I'), 1000)]).is_some());
    }
}
