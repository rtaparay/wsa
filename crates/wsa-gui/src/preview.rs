// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Draws the toolkit off screen, at 96 and 144 DPI in both themes, and checks the pixels that tell
//! whether it was drawn at all. With `WSA_GUI_PREVIEW=<folder>` the pictures are also saved there as
//! PNG, to be looked at.
#![allow(unsafe_code)]

use crate::button::{self, ButtonKind, ButtonLook, ButtonState};
use crate::d2d::{self, Align, Canvas, Font, Fonts};
use crate::geom::{Color, RectF, RectI};
use crate::scroll::Scroller;
use crate::{icon, theme};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::Win32::UI::WindowsAndMessaging::{PRF_CHILDREN, PRF_CLIENT, PRF_ERASEBKGND, PRF_NONCLIENT, WM_PRINT};
use windows_core::w;

/// Every combination that is looked at.
pub(crate) const SHEETS: [(u32, bool); 4] = [(96, true), (96, false), (144, true), (144, false)];

/// A picture: premultiplied BGRA.
pub(crate) struct Picture {
    pub width: i32,
    pixels: Vec<u8>,
}

impl Picture {
    /// 0xRRGGBB at a point.
    pub fn at(&self, x: i32, y: i32) -> u32 {
        let i = (y * self.width + x) as usize * 4;
        let [b, g, r] = [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]].map(u32::from);
        (r << 16) | (g << 8) | b
    }

    /// How many pixels have a colour.
    pub fn count(&self, color: u32) -> usize {
        let height = self.pixels.len() as i32 / 4 / self.width;
        let points = (0..height).flat_map(|y| (0..self.width).map(move |x| (x, y)));
        points.filter(|&(x, y)| self.at(x, y) == color).count()
    }

    pub fn save(&self, name: &str) {
        let Some(folder) = std::env::var_os("WSA_GUI_PREVIEW").map(PathBuf::from) else {
            return;
        };
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("{name}.png")), self.png()).unwrap();
    }

    /// An opaque PNG without compression.
    fn png(&self) -> Vec<u8> {
        let row = self.width as usize * 4;
        let height = self.pixels.len() / row;
        let mut raw = Vec::new();
        for line in self.pixels.chunks(row) {
            raw.push(0);
            for p in line.chunks(4) {
                raw.extend([p[2], p[1], p[0]]);
            }
        }
        let mut data = vec![0x78, 1];
        let blocks = raw.chunks(0xFFFF).count();
        for (i, block) in raw.chunks(0xFFFF).enumerate() {
            let length = block.len() as u16;
            data.push(u8::from(i + 1 == blocks));
            data.extend(length.to_le_bytes());
            data.extend((!length).to_le_bytes());
            data.extend(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &v in &raw {
            a = (a + u32::from(v)) % 65521;
            b = (b + a) % 65521;
        }
        data.extend(((b << 16) | a).to_be_bytes());
        let mut header = Vec::new();
        header.extend((self.width as u32).to_be_bytes());
        header.extend((height as u32).to_be_bytes());
        header.extend([8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, body) in [(b"IHDR", header), (b"IDAT", data), (b"IEND", Vec::new())] {
            png.extend((body.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend(kind);
            png.extend(body);
            let crc = png[start..].iter().fold(u32::MAX, |crc, &v| {
                (0..8).fold(crc ^ u32::from(v), |c, _| {
                    if c & 1 == 1 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 }
                })
            });
            png.extend((!crc).to_be_bytes());
        }
        png
    }
}

/// `width` x `height` DIP drawn at a DPI in a theme, without Mica.
pub(crate) fn sheet(dpi: u32, dark: bool, width: i32, height: i32, draw: impl Fn(&mut Canvas<'_>)) -> Picture {
    theme::use_palette(dark);
    theme::set_mica(false);
    let f = Fonts::new(dpi);
    let (w, h) = (f.s(width), f.s(height));
    let pixels = d2d::render(w, h, |dc| d2d::paint(dc, RectI::new(0, 0, w, h), &f, |c| draw(c), None)).unwrap();
    Picture { width: w, pixels }
}

/// A window (hidden) and its controls, as they print themselves: its frame too, because Windows
/// prints the controls in its coordinates.
pub(crate) fn window(hwnd: HWND) -> Picture {
    let whole = crate::sys::window_rect(hwnd);
    let pixels = d2d::render(whole.width(), whole.height(), |dc| {
        let flags = (PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize;
        // SAFETY: WM_PRINT with a DC alive across the call.
        unsafe { crate::sys::send(hwnd, WM_PRINT, dc.0 as usize, flags) };
    })
    .unwrap();
    Picture {
        width: whole.width(),
        pixels,
    }
}

/// Runs `test` on a thread of its own with a desktop of its own, so it can show windows, menus and
/// modal dialogs and press keys in them while nothing appears on the user's screen.
pub(crate) fn on_hidden_desktop(test: impl FnOnce() + Send + 'static) {
    // One at a time: the desktop has one name.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let ended = std::thread::spawn(|| {
        const GENERIC_ALL: u32 = 0x1000_0000;
        // SAFETY: a new thread without windows moves to a desktop of its own, closed at its end.
        let desktop = unsafe {
            let desktop = CreateDesktopW(
                w!("WSA-Test-gui"),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL,
                None,
            )
            .unwrap();
            SetThreadDesktop(desktop).unwrap();
            desktop
        };
        let _com = wsa_win::com::ComApartment::sta_gui();
        theme::set_mica(false);
        test();
        // SAFETY: the handle above; the desktop goes once this thread has ended.
        let _ = unsafe { CloseDesktop(desktop) };
    })
    .join();
    if let Err(panic) = ended {
        std::panic::resume_unwind(panic);
    }
}

pub(crate) fn name(what: &str, (dpi, dark): (u32, bool)) -> String {
    format!("{what}-{dpi}-{}", if dark { "dark" } else { "light" })
}

#[test]
fn buttons_and_lists() {
    let state = |disabled, pressed, focused, hot| ButtonState {
        disabled,
        pressed,
        focused,
        hot,
    };
    let states = [
        state(false, false, false, false),
        state(false, false, false, true),
        state(false, true, false, true),
        state(false, false, true, false),
        state(true, false, false, false),
    ];
    let glow = ButtonLook {
        glow: Some(|p| p.accent_text),
        ..ButtonLook::new(ButtonKind::Standard, Some(icon::ALL_APPS))
    };
    let bluetooth = ButtonLook {
        icon_color: Some(|p| p.bluetooth),
        ..ButtonLook::new(ButtonKind::Standard, Some(icon::BLUETOOTH))
    };
    let expander = ButtonLook {
        expanded: true,
        badge: "12".into(),
        on_card: false,
        ..ButtonLook::new(ButtonKind::Expander, None)
    };
    let looks = [
        ("Install", ButtonLook::new(ButtonKind::Accent, Some(icon::DOWNLOAD))),
        ("Change", ButtonLook::new(ButtonKind::Standard, Some(icon::FOLDER))),
        ("Bluetooth", bluetooth),
        ("Apps", glow),
        ("GitHub (latest)", ButtonLook::new(ButtonKind::Combo, None)),
        ("Log", expander),
        ("", ButtonLook::new(ButtonKind::Icon, Some(icon::MORE))),
    ];
    for at in SHEETS {
        let picture = sheet(at.0, at.1, 700, 420, |c| {
            let (f, p) = (c.fonts(), theme::palette());
            c.clear(theme::base());
            for (row, (label, look)) in looks.iter().enumerate() {
                for (column, &state) in states.iter().enumerate() {
                    let (x, y) = (10.0 + 136.0 * column as f32, 10.0 + 38.0 * row as f32);
                    let r = RectF::new(f.f(x), f.f(y), f.f(x + 124.0), f.f(y + 30.0));
                    button::draw_in(c, r, label, state, look);
                }
            }
            let list = [
                (true, true, false),
                (true, false, false),
                (false, false, true),
                (false, false, false),
            ];
            for (i, (selected, focused, hot)) in list.into_iter().enumerate() {
                let y = f.f(290.0 + 28.0 * i as f32);
                let r = RectF::new(f.f(10.0), y, f.f(360.0), y + f.f(26.0));
                button::draw_list_selection(c, r, selected, focused, hot, p.accent_text);
                let text = r.inset(f.f(12.0), 0.0);
                c.text(
                    "Zażółć gęślą jaźń, a row of a list",
                    text,
                    Font::Body,
                    p.text,
                    Align::Left,
                );
            }
            let mut scroller = Scroller::default();
            (scroller.content, scroller.view, scroller.offset) = (1000.0, 300.0, 200.0);
            scroller.hot = true;
            let area = RectF::new(f.f(600.0), f.f(290.0), f.f(690.0), f.f(410.0));
            c.stroke(area, p.card_stroke, f.f(4.0), 1.0);
            scroller.draw(c, area.truncate());
        });
        picture.save(&name("buttons", at));
        assert_eq!(picture.at(1, 1), if at.1 { 0x20_2020 } else { 0xF3_F3F3 });
        let accent = Color::rgb(0x1F_8F55).to_colorref();
        assert_eq!(accent, 0x55_8F1F);
        assert!(picture.count(0x1F_8F55) > 1000, "the accent button is filled");
    }
}
