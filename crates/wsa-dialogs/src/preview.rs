// WSA-Next © 2026 Marek Wesołowski - wesmar
//! For the tests: windows on a desktop nobody sees, and their pictures (as
//! `crates/wsa-gui/src/preview.rs`). With `WSA_DIALOGS_PREVIEW=<folder>` the pictures are saved there
//! as PNG, to be looked at.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PRF_CHILDREN, PRF_CLIENT, PRF_ERASEBKGND, PRF_NONCLIENT, PeekMessageW,
    TranslateMessage, WM_KEYDOWN, WM_PRINT, WM_TIMER, WS_OVERLAPPEDWINDOW,
};
use windows_core::w;
use wsa_gui::geom::RectI;
use wsa_gui::win::{Class, ClassLook, Create, Handler, Msg};
use wsa_gui::{d2d, sys, theme};

/// Every combination that is looked at: DPI, dark.
pub(crate) const SHEETS: [(u32, bool); 4] = [(96, true), (96, false), (144, true), (144, false)];

pub(crate) fn name(what: &str, (dpi, dark): (u32, bool)) -> String {
    format!("{what}-{dpi}-{}", if dark { "dark" } else { "light" })
}

/// A picture: BGRA, the alpha ignored.
pub(crate) struct Picture {
    pub width: i32,
    pixels: Vec<u8>,
}

impl Picture {
    /// How many pixels have a colour, 0xRRGGBB.
    pub fn count(&self, color: u32) -> usize {
        let [b, g, r, _] = color.to_le_bytes();
        self.pixels.chunks(4).filter(|p| p[..3] == [b, g, r]).count()
    }

    pub fn save(&self, name: &str) {
        let Some(folder) = std::env::var_os("WSA_DIALOGS_PREVIEW").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&folder).unwrap();
        let height = self.pixels.len() as u32 / 4 / self.width as u32;
        std::fs::write(
            folder.join(format!("{name}.png")),
            png(self.width as u32, height, &self.pixels),
        )
        .unwrap();
    }
}

/// An opaque PNG without compression, of BGRA pixels.
pub(crate) fn png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for line in pixels.chunks(width as usize * 4) {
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
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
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

/// A window and its controls, as they print themselves: its frame too, because Windows prints the
/// controls in its coordinates.
pub(crate) fn window(hwnd: HWND) -> Picture {
    let whole = sys::window_rect(hwnd);
    let pixels = d2d::render(whole.width(), whole.height(), |dc| {
        let flags = (PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize;
        // SAFETY: WM_PRINT with a DC alive across the call.
        unsafe { sys::send(hwnd, WM_PRINT, dc.0 as usize, flags) };
    })
    .unwrap();
    Picture {
        width: whole.width(),
        pixels,
    }
}

/// Delivers this thread's messages until `done` (at most ten seconds).
pub(crate) fn pump(what: &str, done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    let mut msg = MSG::default();
    while !done() {
        assert!(start.elapsed().as_secs() < 10, "{what}");
        // SAFETY: `msg` is written by the first call and read by the others.
        unsafe {
            while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The window around what is tested. It answers the modal dialogs over it by the keyboard.
#[derive(Default)]
pub(crate) struct TestParent(Cell<&'static [VIRTUAL_KEY]>);

impl TestParent {
    /// Shown and active, `size` pixels big.
    pub fn show(size: (i32, i32)) -> (Rc<Self>, HWND) {
        let class = Class::<Self>::register("WSARust.Test.Parent", ClassLook::default()).unwrap();
        let with = Create {
            style: WS_OVERLAPPEDWINDOW,
            rect: RectI::new(0, 0, size.0, size.1),
            ..Default::default()
        };
        let parent = Rc::new(Self::default());
        let hwnd = class.create(&parent, &with).unwrap();
        sys::show_active(hwnd);
        sys::set_timer(hwnd, 1, Duration::from_millis(30));
        (parent, hwnd)
    }

    /// The keys for the next dialog, one after the other.
    pub fn answer(&self, keys: &'static [VIRTUAL_KEY]) {
        self.0.set(keys);
    }

    /// The dialog took them all.
    pub fn answered(&self) -> bool {
        self.0.get().is_empty()
    }
}

impl Handler for TestParent {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        // A modal dialog disables its owner.
        if msg.id == WM_TIMER
            && !sys::is_enabled(msg.hwnd)
            && let [key, rest @ ..] = self.0.get()
        {
            self.0.set(rest);
            sys::post(sys::focus(), WM_KEYDOWN, usize::from(key.0), 0);
        }
        None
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
                w!("WSA-Test-dialogs"),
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
        // One window stays: on a desktop without any, Windows waits two seconds before it shows the next.
        let (_, first) = TestParent::show((100, 100));
        test();
        sys::destroy(first);
        // SAFETY: the handle above; the desktop goes once this thread has ended.
        let _ = unsafe { CloseDesktop(desktop) };
    })
    .join();
    if let Err(panic) = ended {
        std::panic::resume_unwind(panic);
    }
}
