// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Text a window draws cut short ("…") shows whole in a quiet tooltip: port of
//! `legacy/src/gui/Tooltip.{h,cpp}`. When the pointer rests on it for Windows' hover time, the full
//! text appears just under it - small, in the colours of the menus, never taking the keyboard or a
//! click.
//!
//! The window keeps a [`Tooltip`], calls `canvas.collect_cut(tips.cut())` at the start of its paint
//! and hands every message to [`Tooltip::handle`], which only watches.
#![allow(unsafe_code)]

use crate::d2d::{Canvas, CutText, Font, Fonts, SharedFonts, paint};
use crate::geom::{RectF, RectI, lround};
use crate::win::{Class, ClassLook, Create, Handler, Msg};
use crate::{gdi, sys, theme};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::UI::Controls::{WM_MOUSEHOVER, WM_MOUSELEAVE};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
    ShowWindow, WM_ACTIVATE, WM_CANCELMODE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_PRINTCLIENT,
    WM_RBUTTONDOWN, WM_SIZE, WM_SYSKEYDOWN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

// DIP
const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 5.0;
const MAX_WIDTH: f32 = 440.0;
const GAP: f32 = 3.0;

/// Sets a 32-bit window attribute of DWM; false when this Windows does not know it.
pub(crate) fn set_dwm(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: u32) -> bool {
    // SAFETY: the attributes used with this are 32 bits wide; the value lives across the call.
    unsafe { DwmSetWindowAttribute(hwnd, attribute, (&raw const value).cast(), size_of::<u32>() as u32) }.is_ok()
}

/// The popup. Made on first use, owned by the top-level window, and gone with it.
#[derive(Debug)]
struct Popup {
    fonts: SharedFonts,
    hwnd: Cell<HWND>,
    text: RefCell<String>,
    /// DWM draws no border (Windows 10): the popup draws its own.
    own_border: Cell<bool>,
}

impl Popup {
    fn paint(&self, hwnd: HWND, dc: HDC) {
        let (fonts, client) = (self.fonts.get(), sys::client_rect(hwnd));
        let text = self.text.borrow();
        let draw = |c: &mut Canvas<'_>| {
            let (f, p, whole) = (c.fonts(), theme::palette(), client.to_f());
            c.clear(p.flyout);
            if self.own_border.get() {
                c.stroke(whole, p.flyout_stroke, 0.0, 1.0);
            }
            let body = RectF::new(f.f(PAD_X), f.f(PAD_Y), whole.right - f.f(PAD_X), whole.bottom);
            c.paragraph(&text, body, Font::Caption, p.text2);
        };
        paint(dc, client, &fonts, draw, None);
    }
}

impl Handler for Popup {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        match msg.id {
            WM_NCHITTEST => Some(HTTRANSPARENT as isize), // the pointer goes on to the window below it
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                gdi::with_paint(msg.hwnd, |dc| self.paint(msg.hwnd, dc));
                Some(0)
            }
            WM_PRINTCLIENT => {
                self.paint(msg.hwnd, HDC(msg.wparam as *mut _));
                Some(0)
            }
            WM_NCDESTROY => {
                self.hwnd.set(HWND::default());
                None
            }
            _ => None,
        }
    }
}

/// See the [module docs](self).
#[derive(Debug)]
pub struct Tooltip {
    cut: RefCell<Vec<CutText>>,
    popup: Rc<Popup>,
    /// Where the text shown is cut short in the window.
    from: Cell<RectF>,
}

impl Tooltip {
    #[must_use]
    pub fn new(fonts: &SharedFonts) -> Self {
        Self {
            cut: RefCell::default(),
            popup: Rc::new(Popup {
                fonts: fonts.clone(),
                hwnd: Cell::default(),
                text: RefCell::default(),
                own_border: Cell::new(false),
            }),
            from: Cell::default(),
        }
    }

    /// What the window drew cut short, for [`crate::d2d::Canvas::collect_cut`].
    #[must_use]
    pub fn cut(&self) -> &RefCell<Vec<CutText>> {
        &self.cut
    }

    /// The cut text at a client point.
    fn at(&self, (x, y): (i32, i32)) -> Option<CutText> {
        let cut = self.cut.borrow();
        cut.iter().find(|c| c.rect.contains(x as f32, y as f32)).cloned()
    }

    /// The window's messages: pointer moves, rests and leaves; clicks, the wheel, keys and size
    /// changes hide the tooltip. It never handles a message for the window.
    pub fn handle(&self, msg: &Msg) {
        match msg.id {
            WM_MOUSEMOVE => {
                let cut = self.at(msg.point());
                let still = cut.as_ref().is_some_and(|c| {
                    let from = self.from.get();
                    c.text == *self.popup.text.borrow() && (c.rect.left, c.rect.top) == (from.left, from.top)
                });
                if still && sys::is_visible(self.popup.hwnd.get()) {
                    return;
                }
                self.hide();
                if cut.is_some() {
                    // WM_MOUSEHOVER comes once the pointer rests, WM_MOUSELEAVE once it leaves.
                    sys::track_mouse(msg.hwnd, true);
                }
            }
            WM_MOUSEHOVER => {
                if let Some(cut) = self.at(msg.point()) {
                    self.show(msg.hwnd, &cut);
                }
            }
            WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_KEYDOWN
            | WM_SYSKEYDOWN | WM_SIZE | WM_CANCELMODE | WM_DESTROY => self.hide(),
            WM_ACTIVATE if msg.activated() == Some(false) => self.hide(),
            _ => {}
        }
    }

    pub fn hide(&self) {
        let hwnd = self.popup.hwnd.get();
        if sys::is_visible(hwnd) {
            // SAFETY: our own window.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
    }

    fn show(&self, window: HWND, cut: &CutText) {
        let popup = &self.popup;
        if popup.hwnd.get().is_invalid() {
            let look = ClassLook {
                style: CS_DROPSHADOW,
                ..Default::default()
            };
            let with = Create {
                style: WS_POPUP,
                ex_style: WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                parent: Some(sys::root(window)),
                ..Default::default()
            };
            let created = Class::<Popup>::register("WSARust.Tooltip", look).and_then(|c| c.create(popup, &with));
            let Ok(hwnd) = created else { return };
            popup.hwnd.set(hwnd);
            set_dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL.0 as u32);
        }
        let hwnd = popup.hwnd.get();
        // Set each time: the theme may have changed since. Only Windows 11 draws a border.
        let bordered = set_dwm(hwnd, DWMWA_BORDER_COLOR, theme::palette().flyout_stroke.to_colorref());
        popup.own_border.set(!bordered);
        popup.text.replace(cut.text.clone());
        self.from.set(cut.rect);

        let fonts = popup.fonts.get();
        let size = size_of_text(&fonts, &cut.text);
        let below = (
            lround(cut.rect.left - fonts.f(PAD_X)),
            lround(cut.rect.bottom + fonts.f(GAP)),
        );
        let above = lround(cut.rect.top - fonts.f(GAP));
        let below = sys::to_screen(window, below);
        let above = sys::to_screen(window, (0, above)).1;
        let (x, y) = place(below, above, size, sys::work_area_at(below.0, below.1));
        // SAFETY: our own window.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                size.0,
                size.1,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        sys::invalidate(hwnd);
    }
}

impl Drop for Tooltip {
    fn drop(&mut self) {
        sys::destroy(self.popup.hwnd.get());
    }
}

/// As wide as the text, up to `MAX_WIDTH` (longer text wraps).
fn size_of_text(f: &Fonts, text: &str) -> (i32, i32) {
    let pad = f.f(PAD_X);
    let width = (f.text_width(Font::Caption, text).ceil() + 1.0).min(f.f(MAX_WIDTH) - 2.0 * pad);
    let height = f.text_height(Font::Caption, text, width).ceil();
    (lround(width + 2.0 * pad), lround(height + 2.0 * f.f(PAD_Y)))
}

/// Where the popup goes: its text starts where the cut one does, under it - or over it at the
/// screen's foot - and inside the work area.
fn place(below: (i32, i32), above: i32, (width, height): (i32, i32), work: RectI) -> (i32, i32) {
    let x = below.0.min(work.right - width).max(work.left);
    let y = if below.1 + height <= work.bottom {
        below.1
    } else {
        (above - height).max(work.top)
    };
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_on_the_screen() {
        let work = RectI::new(0, 0, 1920, 1040);
        assert_eq!(place((100, 200), 170, (300, 30), work), (100, 200));
        assert_eq!(place((1800, 200), 170, (300, 30), work), (1620, 200));
        assert_eq!(place((-40, 1020), 990, (300, 30), work), (0, 960));
        assert_eq!(place((0, 10), 5, (3000, 2000), work), (0, 0));
    }

    #[test]
    fn long_text_wraps() {
        let f = Fonts::new(96);
        let one = size_of_text(&f, "com.example.app");
        let many = size_of_text(&f, &"a much longer text ".repeat(20));
        assert!(one.0 < many.0 && many.0 <= 440);
        assert!(many.1 > 2 * one.1);
    }

    #[test]
    fn finds_what_is_cut() {
        let tips = Tooltip::new(&SharedFonts::new(96));
        tips.cut.borrow_mut().push(CutText {
            rect: RectF::new(10.0, 10.0, 50.0, 30.0),
            text: "whole".into(),
        });
        assert_eq!(tips.at((10, 10)).map(|c| c.text).as_deref(), Some("whole"));
        assert!(tips.at((50, 10)).is_none());
    }

    /// The popup itself, on a desktop nobody sees.
    #[test]
    fn rests_and_goes() {
        use crate::preview::{name, on_hidden_desktop, window};
        use crate::win::make_long;
        use windows::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

        struct Owner(Tooltip);
        impl Handler for Owner {
            fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
                self.0.handle(msg);
                None
            }
        }
        for dark in [true, false] {
            on_hidden_desktop(move || {
                theme::use_palette(dark);
                let owner = Rc::new(Owner(Tooltip::new(&SharedFonts::new(96))));
                owner.0.cut.borrow_mut().push(CutText {
                    rect: RectF::new(10.0, 10.0, 80.0, 30.0),
                    text: r"C:\Program Files\WSA\a folder whose name is far too long for its place in the card".into(),
                });
                let class = Class::<Owner>::register("WSARust.Test.Tips", ClassLook::default()).unwrap();
                let with = Create {
                    style: WS_OVERLAPPEDWINDOW,
                    rect: RectI::new(50, 50, 400, 300),
                    ..Default::default()
                };
                let hwnd = class.create(&owner, &with).unwrap();
                sys::show_active(hwnd);
                let popup = &owner.0.popup.hwnd;
                let send = |message: u32, x: u32, y: u32| {
                    // SAFETY: mouse messages with plain values.
                    unsafe { sys::send(hwnd, message, 0, make_long(x, y) as isize) };
                };
                send(WM_MOUSEHOVER, 200, 200);
                assert!(popup.get().is_invalid(), "nothing cut there");
                send(WM_MOUSEHOVER, 20, 20);
                assert!(sys::is_visible(popup.get()));
                let below = sys::to_screen(hwnd, (2, 33));
                let at = sys::window_rect(popup.get());
                assert_eq!((at.left, at.top), below);
                window(popup.get()).save(&name("tooltip", (96, dark)));
                send(WM_MOUSEMOVE, 22, 21);
                assert!(sys::is_visible(popup.get()), "still on the same text");
                send(WM_MOUSEMOVE, 200, 200);
                assert!(!sys::is_visible(popup.get()));
                send(WM_MOUSEHOVER, 20, 20);
                send(WM_KEYDOWN, 0, 0);
                assert!(!sys::is_visible(popup.get()));
                sys::destroy(hwnd);
                assert!(popup.get().is_invalid(), "gone with its owner");
            });
        }
    }
}
