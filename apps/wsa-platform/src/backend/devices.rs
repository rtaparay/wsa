// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's devices for Android: `keymapper`, `TouchTest`, `UsbCommand`, `ModemCheck`, `Bluetooth` and `Hello` of
//! `legacy/src/app/Cli.cpp`.
use super::{done, fail, need_elevation, on_off, text};
use crate::host;
use crate::system::System;
use wsa_cli::backend::{Hello, Usb};
use wsa_cli::{Args, Level, Output, exit};
use wsa_core::config::PRODUCT;
use wsa_lang::ids::IDS_USB_FAILED;
use wsa_proto::touch::{Contact, DOWN, MAX_COORDINATE};
use wsa_usb::{Device, State};

pub(super) fn usb(con: &mut dyn Output, sys: &dyn System, request: &Usb) -> i32 {
    match request {
        Usb::List { all } => {
            for device in wsa_usb::enumerate() {
                if wsa_usb::listed(&device, *all, wsa_usb::has_driver_backup) {
                    con.line(&wsa_usb::list_line(&device, &text(wsa_usb::label(device.kind))));
                }
            }
            return exit::OK;
        }
        Usb::Status => {
            let state = wsa_usb::query().state;
            con.line(&format!("USB: {}", wsa_usb::state_label(state)));
            return if state == State::Offline {
                exit::FAILED
            } else {
                exit::OK
            };
        }
        _ => {}
    }
    if !sys.is_elevated() {
        let why = format!("USB attachment and driver changes require an elevated {PRODUCT}.");
        return fail(con, why, exit::FAILED);
    }
    let chosen = |con: &mut dyn Output, id: &str| -> Result<Device, i32> {
        let devices = wsa_usb::enumerate();
        wsa_usb::select(&devices, id).cloned().ok_or_else(|| {
            let why = "USB device ID not found or ambiguous. Use usb --list --all.";
            fail(con, why, exit::FAILED)
        })
    };
    let silent = |con: &mut dyn Output, result: wsa_core::Result<()>| match result {
        Ok(()) => exit::OK,
        Err(e) => fail(con, e, exit::FAILED),
    };
    match request {
        Usb::List { .. } | Usb::Status => exit::OK, // answered above
        Usb::Detach if wsa_usb::disconnect() => exit::OK,
        Usb::Detach => fail(con, text(IDS_USB_FAILED), exit::FAILED),
        Usb::Attach(id) => match chosen(con, id) {
            Ok(device) if wsa_usb::can_attach(device.kind) && wsa_usb::connect(&device) => {
                con.line("USB attach requested. Use usb --status to check it.");
                exit::OK
            }
            Ok(_) => fail(con, text(IDS_USB_FAILED), exit::FAILED),
            Err(code) => code,
        },
        Usb::SwitchDriver(id) => match chosen(con, id) {
            Ok(device) => silent(con, wsa_usb::switch_driver(&device)),
            Err(code) => code,
        },
        Usb::RestoreDriver(id) => match chosen(con, id) {
            Ok(device) => silent(con, wsa_usb::restore_driver(&device)),
            Err(code) => code,
        },
    }
}

/// Where the key maps are, as the commands show it.
fn profile_folder() -> String {
    wsa_keymap::profile_folder().map_or_else(String::new, |folder| folder.display().to_string())
}

pub(super) fn keymapper(con: &mut dyn Output, sys: &dyn System, value: Option<bool>) -> i32 {
    let Some(on) = value else {
        let state = on_off(host::keymapper_enabled(sys.store()));
        let folder = profile_folder();
        con.line(&format!("Keymapper for games  {state}  (key maps: {})", folder));
        return exit::OK;
    };
    let success = if on {
        "keys and the mouse play games that have a key map"
    } else {
        "the keymapper is off"
    };
    done(con, host::set_keymapper(sys, on), success)
}

/// A tap where the user said: the finger down, then up.
fn tap(x: f64, y: f64) -> [Contact; 2] {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 1 of a u16
    let across = |v: f64| (v * f64::from(MAX_COORDINATE) + 0.5) as u16;
    let finger = |flags| Contact {
        slot: 0,
        flags,
        x: across(x),
        y: across(y),
        reserved: 0,
    };
    [finger(DOWN), finger(0)]
}

/// `touch tap|watch|play`, of debug builds. The bridge's log lines go to the log file only.
pub(super) fn touch(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    let words: Vec<&str> = args.positional.iter().map(String::as_str).collect();
    let action = words.first().map(|word| word.to_lowercase()).unwrap_or_default();
    if action == "watch" {
        let stop = crate::sys::stop_on_ctrl_c();
        wsa_keymap::watch_game_window(&stop, |game| {
            con.line(&game.map_or_else(
                || "no Android app in the foreground".to_owned(),
                |game| format!("{}  Android {:?}, dpi {}", game.package, game.content, game.dpi),
            ));
        });
        return exit::OK;
    }
    if !sys.is_elevated() {
        return need_elevation(con);
    }
    if action == "play" {
        con.line(&format!("key maps: {}", profile_folder()));
        wsa_keymap::run(&crate::sys::stop_on_ctrl_c());
        return exit::OK;
    }
    let fraction = |word: &str| word.parse().ok().filter(|v: &f64| (0.0..=1.0).contains(v));
    let point = match words[..] {
        [_, x, y] if action == "tap" => fraction(x).zip(fraction(y)),
        _ => None,
    };
    let Some((x, y)) = point else {
        con.err("touch tap <x> <y>   (0 to 1 across Android's display)\ntouch watch\ntouch play\n");
        return exit::USAGE;
    };
    let link = wsa_keymap::TouchLink::new();
    if !link.wait_connected(std::time::Duration::from_secs(60)) {
        let why = "Android's touchscreen did not connect within a minute (is wsa-touch running?)";
        return fail(con, why, exit::UNAVAILABLE);
    }
    let [down, up] = tap(x, y);
    link.send(&[down]);
    link.send(&[up]);
    con.status(Level::Success, &format!("tap at {}, {} sent", down.x, down.y));
    exit::OK
}

pub(super) fn modem(con: &mut dyn Output) -> i32 {
    if wsa_telephony::report::check(&mut |line| con.line(line)) {
        exit::OK
    } else {
        exit::UNAVAILABLE
    }
}

pub(super) fn bluetooth(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    use wsa_bluetooth::cli::{Outcome, bluetooth};
    if args.list_vms {
        if !sys.is_elevated() {
            return need_elevation(con);
        }
        let systems = sys.compute_systems_json();
        if systems.is_empty() {
            return fail(con, "the Host Compute Service did not answer", exit::FAILED);
        }
        con.line(&systems);
        return exit::OK;
    }
    let host_serves = || wsa_host::running() && wsa_host::HostSettings::user().bluetooth_enabled();
    let outcome = bluetooth(host_serves, &mut |line| con.line(line));
    if let Some(message) = outcome.message() {
        let level = if outcome == Outcome::HostServes {
            Level::Warning
        } else {
            Level::Error
        };
        con.status(level, &message);
    }
    outcome.exit_code()
}

/// The command line's [`Output`] as `wsa-biometrics` writes to it.
struct Adapter<'a>(&'a mut dyn Output);

impl wsa_biometrics::cli::Console for Adapter<'_> {
    fn line(&mut self, text: &str) {
        self.0.line(text);
    }
    fn status(&mut self, level: wsa_core::Level, text: &str) {
        self.0.status(super::level(level), text);
    }
    fn progress(&mut self, label: &str, fraction: f64, detail: &str) {
        self.0.progress(label, fraction, detail);
    }
    fn end_progress(&mut self) {
        self.0.end_progress();
    }
}

pub(super) fn hello(con: &mut dyn Output, request: Hello) -> i32 {
    let con = &mut Adapter(con);
    match request {
        Hello::Check => wsa_biometrics::cli::hello_check(con),
        Hello::Test => wsa_biometrics::cli::hello_test(con),
        Hello::Bridge => {
            let stop = crate::sys::stop_on_ctrl_c();
            wsa_biometrics::cli::hello_bridge(con, wsa_host::running(), &stop)
        }
    }
}
