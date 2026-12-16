// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The whole window, drawn as Windows prints it, in the states a user meets. The pixels that tell
//! whether it was drawn are checked; with `WSA_GUI_PREVIEW=<folder>` the pictures are saved there as
//! PNG, to be looked at.
use super::fake::{Fake, Installed, RELEASE, bare_pc, manifest, wsa_pc};
use super::window::{open, open_installed};
use super::{on_hidden_desktop, use_german};
use crate::ids;
use crate::model::Job;
use crate::window::MainWindow;
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::UI::WindowsAndMessaging::{
    PRF_CHILDREN, PRF_CLIENT, PRF_ERASEBKGND, PRF_NONCLIENT, WM_DPICHANGED, WM_PRINT,
};
use wsa_core::progress::Progress;
use wsa_core::{Level, Message};
use wsa_gui::{d2d, sys, text, theme};

/// Every combination that is looked at.
const SHEETS: [(u32, bool); 4] = [(96, true), (96, false), (144, true), (144, false)];

/// A picture: premultiplied BGRA.
struct Picture {
    width: i32,
    pixels: Vec<u8>,
}

impl Picture {
    /// The client area of a window with its child windows.
    fn of(window: &MainWindow) -> Self {
        let hwnd = window.hwnd.get();
        let whole = sys::window_rect(hwnd);
        let pixels = d2d::render(whole.width(), whole.height(), |dc| {
            let flags = (PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize;
            // SAFETY: WM_PRINT with a DC alive across the call.
            unsafe { sys::send(hwnd, WM_PRINT, dc.0 as usize, flags) };
        })
        .unwrap();
        // Without the frame: Windows prints an old one.
        let (left, top) = sys::to_screen(hwnd, (0, 0));
        let client = sys::client_rect(hwnd);
        let row = whole.width() as usize * 4;
        let (x, y) = ((left - whole.left) as usize * 4, (top - whole.top) as usize);
        let width = client.width() as usize * 4;
        let lines = pixels.chunks(row).skip(y).take(client.height() as usize);
        Self {
            width: client.width(),
            pixels: lines.flat_map(|line| line[x..x + width].iter().copied()).collect(),
        }
    }

    /// How many pixels have the colour 0xRRGGBB.
    fn count(&self, color: u32) -> usize {
        let of = |p: &[u8]| (u32::from(p[2]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[0]);
        self.pixels.chunks(4).filter(|p| of(p) == color).count()
    }

    fn save(&self, name: &str) {
        let Some(folder) = std::env::var_os("WSA_GUI_PREVIEW").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.png")), self.png()).unwrap();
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

/// The window at another DPI, as when it moves to another screen.
fn at_dpi(window: &MainWindow, dpi: u32) {
    let hwnd = window.hwnd.get();
    let r = sys::window_rect(hwnd);
    let scale = |v: i32| v * dpi as i32 / window.fonts.get().dpi() as i32;
    let r = windows::Win32::Foundation::RECT {
        left: r.left,
        top: r.top,
        right: r.left + scale(r.width()),
        bottom: r.top + scale(r.height()),
    };
    let both = wsa_gui::win::make_long(dpi, dpi);
    // SAFETY: WM_DPICHANGED with its rectangle, alive across the call.
    unsafe { sys::send(hwnd, WM_DPICHANGED, both, (&raw const r) as isize) };
    window.fit_content();
}

/// Pictures of the window as it is now, in both themes at both DPIs.
fn look(window: &Rc<MainWindow>, name: &str) {
    for (dpi, dark) in SHEETS {
        theme::use_palette(dark);
        theme::set_mica(false);
        at_dpi(window, dpi);
        let picture = Picture::of(window);
        let theme = if dark { "dark" } else { "light" };
        picture.save(&format!("{name}-{dpi}-{theme}"));
        let base = if dark { 0x20_2020 } else { 0xF3_F3F3 };
        assert!(picture.count(base) > 5000, "{name}: the background");
        // What there is to do: Install, Update or Launch.
        let accent = picture.count(0x1F_8F55) > 1000;
        assert_eq!(
            accent,
            [ids::INSTALL, ids::LAUNCH].iter().any(|&id| window.can(id)),
            "{name}"
        );
    }
    at_dpi(window, 96);
}

fn done(window: &Rc<MainWindow>) {
    window.job.set(Job::None);
    sys::destroy(window.hwnd.get());
    window.finish();
}

#[test]
fn nothing_installed_then_installing() {
    on_hidden_desktop(|| {
        let window = open(&Fake::new(bare_pc()));
        look(&window, "1-nothing-installed");
        use_german();
        window.apply_language();
        look(&window, "1-nothing-installed-de");
        text::use_language("en", false);
        window.apply_language();

        // 40 % of an installation.
        window.job.set(Job::Cancelable);
        window.on_event(crate::jobs::Event::Progress(Progress {
            phase: Message::from("Downloading system.vhdx"),
            permille: 400,
            step: 1,
            steps: 9,
            done: 250 << 20,
            total: 410 << 20,
            speed: 24 << 20,
            eta: 7.0,
        }));
        window.shown.set(0.4);
        window.update_controls();
        look(&window, "2-installing");
        done(&window);
    });
}

#[test]
fn up_to_date_with_log_and_apps() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        pc.settings().write_dword("Bluetooth", 1).unwrap();
        window.update_host_state();
        look(&window, "3-up-to-date");
        window.on_command(ids::APPS);
        look(&window, "4-apps-panel");
        window.model.borrow_mut().app_update = "9.9.9".into();
        window.fit_content();
        window.update_controls();
        look(&window, "5-apps-panel-app-update");
        window.on_command(ids::APPS);
        window.log(Level::Warning, "Android answered late; a longer line that has to be wrapped in the log because it does not fit into one line of the window at all.");
        window.log(Level::Success, "Bluetooth is on.");
        window.on_command(ids::VIEW_LOG);
        look(&window, "6-log");
        use_german();
        window.apply_language();
        look(&window, "6-log-de");
        done(&window);
    });
}

#[test]
fn problems() {
    on_hidden_desktop(|| {
        let mut pc = bare_pc();
        pc.manifest = None;
        pc.info.virtual_machine_platform = None;
        let window = open(&Fake::new(pc));
        window.failed.set(Some(true));
        window.shown.set(0.6);
        look(&window, "7-no-release");
        done(&window);

        // The worst of "This PC": all seven rows, red and yellow.
        let installed = Installed::new(RELEASE);
        let mut pc = wsa_pc(&PathBuf::from(r"C:\Program Files\WSA of somebody else"));
        pc.manifest = Some(manifest("15.0.20270101.1", "Google Play"));
        pc.info.x64_on_arm64 = true;
        pc.info.developer_mode = false;
        let fake = Fake::new(pc);
        let folder = installed.0.to_string_lossy();
        fake.settings().write("InstallFolder", &folder).unwrap();
        let window = open(&fake);
        window.model.borrow_mut().system.as_mut().unwrap().virtualization_off = true;
        window.update_host_state();
        window.lay_out();
        look(&window, "8-seven-rows");
        done(&window);
    });
}
