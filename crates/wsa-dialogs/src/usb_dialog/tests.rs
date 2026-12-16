// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the dialog says in each state, then the real dialog with made-up devices on a desktop nobody
//! sees, and its pictures.
use super::view::DriverButton;
use super::*;
use crate::preview::{SHEETS, TestParent, name, on_hidden_desktop, window};
use std::sync::Mutex;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
use wsa_gui::d2d::Fonts;

/// Sees the dialog each time a probe has arrived, on its thread.
pub(super) type Watch = Box<dyn Fn(&Session)>;

thread_local! {
    /// The DPI a picture is laid out for.
    pub(super) static DPI: Cell<Option<u32>> = const { Cell::new(None) };
}

fn device(kind: Kind, name: &str, path: &str) -> Device {
    Device {
        kind,
        name: name.into(),
        path: path.into(),
        location: "Port_#0003.Hub_#0001".into(),
        vid: 0x1050,
        pid: 0x0407,
        instance: format!(r"USB\{name}"),
        ..Default::default()
    }
}

fn entry(kind: Kind, name: &str, path: &str) -> Entry {
    Entry {
        device: device(kind, name, path),
        backup: false,
    }
}

fn status(state: State) -> Status {
    Status {
        state,
        path: "key".into(),
    }
}

/// WSA runs, the bridge waits, and there are a security key, a programmer and a hub.
fn model() -> Model {
    let rows = vec![
        entry(Kind::Fido, "YubiKey", "key"),
        entry(Kind::NeedsDriver, "Programmer", "usb"),
        entry(Kind::Blocked, "Hub", ""),
    ];
    Model {
        inventory: rows.clone(),
        rows,
        status: status(State::Idle),
        running: true,
        ..Default::default()
    }
}

#[test]
fn what_the_buttons_do() {
    let mut m = model();
    let of = |m: &Model, row| {
        let v = View::of(m, row);
        (v.choose, v.action, v.disconnect)
    };
    let offers = |m: &Model, row| View::of(m, row).driver.map(|d| (d.restore, d.enabled));
    assert_eq!(of(&m, None), (true, false, false));
    assert_eq!(of(&m, Some(0)), (true, true, false));
    assert_eq!((of(&m, Some(1)).1, offers(&m, Some(1))), (false, Some((false, true))));
    assert_eq!((of(&m, Some(2)).1, offers(&m, Some(2))), (false, None));
    m.rows[2].backup = true;
    assert_eq!(offers(&m, Some(2)), Some((true, true)), "its own driver can come back");
    // Nothing while a worker runs, but the buttons stay where they are.
    m.busy = true;
    assert_eq!(of(&m, Some(0)), (false, false, false));
    assert_eq!(offers(&m, Some(1)), Some((false, false)));
    m.busy = false;
    for state in [State::Connecting, State::Connected] {
        m.status.state = state;
        assert_eq!(of(&m, Some(0)), (false, true, true), "only disconnecting");
        assert_eq!(
            View::of(&m, Some(1)).driver,
            Some(DriverButton {
                restore: false,
                enabled: false
            })
        );
    }
    m.status.state = State::Failed;
    assert!(of(&m, Some(0)).1, "once more");
    m.status.state = State::Offline;
    assert!(!of(&m, Some(0)).1);
    m.status.state = State::Idle;
    m.running = false;
    assert!(!of(&m, Some(0)).1, "nowhere to connect it to");
}

#[test]
fn what_the_note_says() {
    let mut m = model();
    let note = |m: &Model, row| {
        let v = View::of(m, row);
        (v.note, v.caution)
    };
    let said = |id: u32, caution| (text::get(id), caution);
    assert_eq!(note(&m, None), (String::new(), false));
    let (text, caution) = note(&m, Some(0));
    assert_eq!(text, "YubiKey   ·   Port_#0003.Hub_#0001   ·   1050:0407");
    assert!(!caution);
    m.rows.clear();
    assert_eq!(note(&m, None), said(wsa_lang::ids::IDS_USB_EMPTY, false));
    m.status.state = State::Failed;
    assert_eq!(note(&m, None), said(IDS_USB_FAILED, true));
    m.status.state = State::Offline;
    assert_eq!(note(&m, None), said(wsa_lang::ids::IDS_USB_OFFLINE, true));
    m.running = false;
    assert_eq!(note(&m, None), said(wsa_lang::ids::IDS_USB_START_WSA, true));
    // The device on its way or connected, by its path.
    m.status.state = State::Connecting;
    assert!(note(&m, None).0.starts_with("YubiKey\n"));
    (m.status, m.running) = (status(State::Connected), true);
    assert_eq!(
        note(&m, None).0,
        "YubiKey\nConnected to Android. Reopen USB devices to disconnect."
    );
    m.status.path = String::new();
    assert!(!note(&m, None).0.contains('\n'), "a device without a path is not it");
    m.error = Some("why".into());
    assert_eq!(note(&m, None), ("why".into(), true));
    m.busy = true;
    assert_eq!(note(&m, None).0, text::get(wsa_lang::ids::IDS_SYS_READING));
}

#[test]
fn rows_of_devices() {
    let mut e = entry(Kind::Serial, "CP2102\r\nUSB", "com");
    assert_eq!(
        e.cells(),
        ["CP2102  USB", "Port_#0003.Hub_#0001", "1050:0407", "Serial port"]
    );
    assert!(e.supported() && e.useful());
    e.device = Device::default();
    assert_eq!(e.cells()[1..3], ["—", "—"]);
    assert_eq!(e.cells()[0], text::get(wsa_lang::ids::IDS_UNKNOWN));
    assert!(!e.supported() && !e.useful());
    e.backup = true;
    assert!(e.useful());
    // Without a path, its instance tells one device from another.
    let [a, b] = ["A", "B"].map(|name| entry(Kind::Blocked, name, ""));
    assert!(a.same(&a.clone()) && !a.same(&b));
}

/// Devices and answers made up by the test.
#[derive(Default)]
struct Fake {
    devices: Vec<Device>,
    state: Mutex<Option<State>>,
    stopped: bool,
    refuses: bool,
    done: Mutex<Vec<String>>,
}

impl Fake {
    fn say(&self, what: &str, device: &Device) {
        self.done.lock().unwrap().push(format!("{what} {}", device.name));
    }
}

impl UsbSystem for Fake {
    /// Never the real one: it is auto-reset, so waiting on it would take the signal from the app that
    /// is installed on this PC.
    fn changed_event(&self) -> String {
        format!("WSA-Test-dialogs-usb-{}", std::process::id())
    }
    fn devices(&self) -> Vec<Device> {
        self.devices.clone()
    }
    fn has_driver_backup(&self, device: &Device) -> bool {
        device.name.contains("backup")
    }
    fn status(&self) -> Status {
        status(self.state.lock().unwrap().unwrap_or(State::Idle))
    }
    fn wsa_runs(&self) -> bool {
        !self.stopped
    }
    fn connect(&self, device: &Device) -> bool {
        self.say("connect", device);
        if !self.refuses {
            *self.state.lock().unwrap() = Some(State::Connected);
        }
        !self.refuses
    }
    fn disconnect(&self) -> bool {
        self.say("disconnect", &Device::default());
        *self.state.lock().unwrap() = None;
        true
    }
    fn switch_driver(&self, device: &Device) -> wsa_core::Result<()> {
        self.say("switch", device);
        Err("Windows refused the driver.".into())
    }
    fn restore_driver(&self, device: &Device) -> wsa_core::Result<()> {
        self.say("restore", device);
        Ok(())
    }
}

fn devices() -> Vec<Device> {
    vec![
        device(Kind::Blocked, "USB Composite hub", ""),
        device(Kind::NeedsDriver, "CH341 programmer", "instance"),
        Device {
            location: String::new(),
            ..device(
                Kind::Serial,
                "Silicon Labs CP210x USB to UART Bridge (COM7) with a long name",
                "com",
            )
        },
        device(Kind::Fido, "YubiKey OTP+FIDO+CCID", "key"),
        device(Kind::WinUsb, "Logic analyzer", "winusb"),
        device(Kind::Blocked, "Radio backup", ""),
    ]
}

fn press(session: &Session, id: u32) {
    sys::post(session.window.get(), WM_COMMAND, id as usize, 0);
}

/// Runs the dialog over a window until `watch` closes it.
fn run(system: Arc<Fake>, watch: impl Fn(&Session, &TestParent) + 'static) {
    let (parent, hwnd) = TestParent::show((900, 700));
    let session = Session {
        watch: Some(Box::new(move |session| watch(session, &parent))),
        ..Session::new(system)
    };
    show(hwnd, session);
    sys::destroy(hwnd);
}

#[test]
fn a_device_is_connected_and_given_back() {
    on_hidden_desktop(|| {
        let system = Arc::new(Fake {
            devices: devices(),
            ..Default::default()
        });
        let step = Cell::new(0);
        run(Arc::clone(&system), move |session, _| {
            let model = session.model.borrow().clone();
            match (step.get(), model.status.state) {
                (0, _) => {
                    // Those that can be connected first; the hub only on request.
                    let names: Vec<&str> = model.rows.iter().map(|e| &*e.device.name).collect();
                    assert_eq!(names.len(), 5, "{names:?}");
                    assert!(names[0].starts_with("Silicon") && names[4] == "Radio backup");
                    sys::set_focus(session.list.get().0);
                    session.list.get().select(1);
                    assert!(sys::is_enabled(sys::child(session.window.get(), OK)));
                    // As if confirmed: the question is asked in another test.
                    let device = model.rows[1].device.clone();
                    let connect: Operation = Box::new(move |s| (!s.connect(&device)).then(String::new));
                    session.queued.replace(Some(connect));
                    step.set(1);
                }
                (1, State::Connected) => {
                    let (note, caution) = DialogBody::note(session);
                    assert!(note.starts_with("YubiKey") && note.contains('\n') && !caution);
                    assert_eq!(session.selected().unwrap().device.path, "key", "still selected");
                    let button = sys::child(session.window.get(), OK);
                    assert_eq!(sys::window_text(button), text::get(IDS_USB_DISCONNECT));
                    assert!(!sys::is_enabled(session.list.get().0));
                    press(session, OK);
                    step.set(2);
                }
                (2, State::Idle) => {
                    let list = session.list.get().0;
                    assert!(sys::is_enabled(list) && sys::has_focus(list), "the keyboard is back");
                    sys::post(session.window.get(), WM_CLOSE, 0, 0);
                }
                _ => {} // a refresh between
            }
        });
        assert_eq!(
            *system.done.lock().unwrap(),
            ["connect YubiKey OTP+FIDO+CCID", "disconnect "]
        );
    });
}

#[test]
fn drivers_are_changed_after_a_question() {
    on_hidden_desktop(|| {
        let system = Arc::new(Fake {
            devices: devices(),
            ..Default::default()
        });
        let step = Cell::new(0);
        let asked = Arc::clone(&system);
        // The questions are answered through the owner of the dialog under them: the dialog itself.
        run(Arc::clone(&system), move |session, _| {
            let rows = session.model.borrow().rows.clone();
            let row = |name: &str| rows.iter().position(|e| e.device.name.starts_with(name)).unwrap();
            let list = session.list.get();
            match step.get() {
                0 => {
                    list.select(row("Radio"));
                    let button = session.driver.get();
                    assert!(sys::is_visible(button));
                    assert_eq!(sys::window_text(button), text::get(IDS_USB_RESTORE_DRIVER));
                    list.select(row("CH341"));
                    assert_eq!(sys::window_text(button), text::get(IDS_USB_SWITCH_DRIVER));
                    let device = rows[row("CH341")].device.clone();
                    let switch: Operation = Box::new(move |s| s.switch_driver(&device).err().map(|e| text::render(&e)));
                    session.queued.replace(Some(switch));
                }
                1 => {
                    assert_eq!(asked.done.lock().unwrap().len(), 1);
                    let why = ("Windows refused the driver.".to_owned(), true);
                    assert_eq!(DialogBody::note(session), why);
                    // What Windows says about devices after that does not wipe it away.
                    sys::post(session.window.get(), WM_CHANGED, 0, 0);
                }
                2 => {
                    assert!(DialogBody::note(session).1 && session.model.borrow().error.is_some());
                    press(session, EXTRA); // Refresh does
                }
                _ => {
                    assert!(session.model.borrow().error.is_none());
                    sys::post(session.window.get(), WM_CLOSE, 0, 0);
                }
            }
            step.set(step.get() + 1);
        });
    });
}

/// The dialog as it is, and the question before connecting.
#[test]
fn the_dialog_is_drawn() {
    on_hidden_desktop(|| {
        type Prepare = fn(&Session);
        let states: [(&'static str, Fake, Prepare); 6] = [
            (
                "devices",
                Fake {
                    devices: devices(),
                    ..Default::default()
                },
                |s| s.list.get().select(1),
            ),
            (
                "all",
                Fake {
                    devices: devices(),
                    ..Default::default()
                },
                |s| {
                    controls::tests::check(s.filter.get());
                    s.populate();
                    s.list.get().select(3);
                    sys::set_focus(s.list.get().0);
                },
            ),
            ("none", Fake::default(), |_| {}),
            (
                "error",
                Fake {
                    devices: devices(),
                    ..Default::default()
                },
                |s| {
                    s.model.borrow_mut().error = Some("Windows refused the driver. ".repeat(6));
                    s.list.get().select(3);
                },
            ),
            (
                "offline",
                Fake {
                    devices: devices(),
                    stopped: true,
                    state: Mutex::new(Some(State::Offline)),
                    ..Default::default()
                },
                |_| {},
            ),
            (
                "connected",
                Fake {
                    devices: devices(),
                    state: Mutex::new(Some(State::Connected)),
                    ..Default::default()
                },
                |_| {},
            ),
        ];
        for (what, fake, prepare) in states {
            let system = Arc::new(fake);
            for at in SHEETS {
                let shot = Cell::new(false);
                run(Arc::clone(&system), move |session, _| {
                    if shot.replace(true) {
                        return;
                    }
                    let dialog = session.window.get();
                    theme::use_palette(at.1);
                    theme::set_mica(false);
                    DPI.set(Some(at.0));
                    controls::tests::change_dpi(dialog, at.0);
                    session.theme_changed();
                    prepare(session);
                    sys::redraw_all(dialog);
                    let picture = window(dialog);
                    picture.save(&name(&format!("usb-{what}"), at));
                    let base = if at.1 { 0x20_2020 } else { 0xF3_F3F3 };
                    assert!(picture.count(base) > 10_000, "{what}");
                    DPI.set(None);
                    sys::post(dialog, WM_CLOSE, 0, 0);
                });
            }
        }
    });
}

/// The main button asks, and Connect in the question connects.
#[test]
fn connecting_asks_first() {
    on_hidden_desktop(|| {
        let system = Arc::new(Fake {
            devices: devices(),
            refuses: true,
            ..Default::default()
        });
        let step = Cell::new(0);
        run(Arc::clone(&system), move |session, _| {
            match step.get() {
                _ if session.again.get() => return, // it reads once more: nothing can be pressed yet
                0 => {
                    session.list.get().select(1);
                    controls::tests::answer(session.window.get(), &[VK_LEFT, VK_RETURN]);
                    press(session, OK);
                }
                _ if session.model.borrow().error.is_some() => {
                    assert_eq!(DialogBody::note(session), (text::get(IDS_USB_FAILED), true));
                    sys::post(session.window.get(), WM_CLOSE, 0, 0);
                }
                _ => return, // the refresh when the question closed
            }
            step.set(step.get() + 1);
        });
        assert_eq!(*system.done.lock().unwrap(), ["connect YubiKey OTP+FIDO+CCID"]);
    });
}

#[test]
fn every_column_has_room_for_its_name() {
    let f = SharedFonts::new(96).get();
    let width = |f: &Fonts, text: &str| f.text_width(Font::Strong, text) as i32;
    let available = f.s(720 - 48) - 20;
    for (name, weight) in columns().iter().zip(WEIGHTS) {
        assert!(width(&f, name) + 15 < available * weight / 100, "{name}");
    }
}
