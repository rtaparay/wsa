// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The panel's window with made-up apps, on a desktop nobody sees, and its pictures.
use super::state::{Slot, state_tests::rows};
use super::*;
use crate::preview::{SHEETS, TestParent, name, on_hidden_desktop, pump, window};
use std::path::Path;
use std::sync::Mutex;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LEFT;
use wsa_bridges::apk::AppEntry;
use wsa_core::Message;
use wsa_core::apps_in_windows::LauncherApp;
use wsa_gui::geom::RectF;
use wsa_gui::{theme, win};
use wsa_hyperv::StopToken;

/// Apps and answers made up by the test.
#[derive(Default)]
struct Fake {
    launcher: Vec<LauncherApp>,
    /// None: Android does not run.
    user: Mutex<Option<Vec<AppEntry>>>,
    kept: Mutex<Option<String>>,
    launch_button: Mutex<String>,
    /// What was asked of it.
    done: Mutex<Vec<String>>,
    /// Reading the apps waits until this is false.
    slow: Mutex<bool>,
    refuses: bool,
}

impl Fake {
    fn new(apps: &[(&str, &str)], user: Option<&[(&str, &str)]>) -> Self {
        let launcher = |&(package, label): &(&str, &str)| LauncherApp {
            package: package.into(),
            label: label.into(),
            shortcut: format!(r"C:\menu\{label}.lnk").into(),
            icon: PathBuf::new(),
            icon_index: 0,
            wsa_alias: true,
        };
        let entry = |&(package, label): &(&str, &str)| AppEntry {
            package: package.into(),
            version_code: 1,
            label: label.into(),
        };
        Self {
            launcher: apps.iter().map(launcher).collect(),
            user: Mutex::new(user.map(|u| u.iter().map(entry).collect())),
            ..Default::default()
        }
    }

    fn slow(self) -> Self {
        *self.slow.lock().unwrap() = true;
        self
    }

    fn say(&self, what: impl Into<String>) {
        self.done.lock().unwrap().push(what.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.done.lock().unwrap())
    }
}

impl AppsSystem for Fake {
    fn launcher_apps(&self) -> Vec<LauncherApp> {
        while *self.slow.lock().unwrap() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.launcher.clone()
    }
    fn user_apps(&self, _: &StopToken) -> Option<Vec<AppEntry>> {
        self.user.lock().unwrap().clone()
    }
    fn reconcile(&self, _: &mut Vec<LauncherApp>, _: &StopToken) {}
    fn kept(&self) -> Option<String> {
        self.kept.lock().unwrap().clone()
    }
    fn keep(&self, apps: &str) {
        *self.kept.lock().unwrap() = Some(apps.into());
    }
    /// A round spot for each, in a colour of its own; every fifth app has none.
    fn icons(&self, apps: &[IconSource], px: i32, _: &StopToken) -> Vec<Vec<u8>> {
        const COLORS: [[u8; 4]; 4] = [
            [0x55, 0x8F, 0x1F, 0xFF],
            [0xC0, 0x67, 0x00, 0xFF],
            [0x20, 0x60, 0xF0, 0xFF],
            [0xA2, 0x61, 0xDB, 0xFF],
        ];
        let inside = |at: i32| (2 * (at % px) - px).pow(2) + (2 * (at / px) - px).pow(2) < px * px;
        let spot = |i: usize| {
            (0..px * px)
                .flat_map(|at| if inside(at) { COLORS[i % COLORS.len()] } else { [0; 4] })
                .collect()
        };
        (0..apps.len())
            .map(|i| if i % 5 == 4 { Vec::new() } else { spot(i) })
            .collect()
    }
    fn uninstall(&self, package: &str, _: &StopToken) -> Result<String, String> {
        self.say(format!("uninstall {package}"));
        if self.refuses {
            return Err("DELETE_FAILED".into());
        }
        if let Some(user) = &mut *self.user.lock().unwrap() {
            user.retain(|a| a.package != package);
        }
        Ok("Success".into())
    }
    fn clear_data(&self, package: &str, _: &StopToken) -> Result<String, String> {
        self.say(format!("clear {package}"));
        Ok("Success".into())
    }
    fn launch(&self, package: &str) -> Result<()> {
        self.say(format!("launch {package}"));
        if self.refuses {
            Err(Message::from("no WSA"))
        } else {
            Ok(())
        }
    }
    fn open_store(&self, package: &str) {
        self.say(format!("store {package}"));
    }
    fn desktop_shortcut(&self, shortcut: &Path, package: &str) -> Result<()> {
        self.say(format!("shortcut {package} {}", shortcut.display()));
        Ok(())
    }
    fn launch_button_app(&self) -> String {
        self.launch_button.lock().unwrap().clone()
    }
    fn set_launch_button_app(&self, package: &str) -> bool {
        *self.launch_button.lock().unwrap() = package.into();
        true
    }
}

/// A panel in a window, and what it told the window.
struct Stage {
    panel: Rc<AppsPanel>,
    system: Arc<Fake>,
    fonts: SharedFonts,
    parent: (Rc<TestParent>, HWND),
    told: Rc<RefCell<Vec<String>>>,
}

impl Stage {
    fn new(system: Fake, (width, height): (i32, i32)) -> Self {
        let fonts = SharedFonts::new(96);
        let told = Rc::new(RefCell::new(Vec::new()));
        let tell = || {
            let told = Rc::clone(&told);
            move |what: String| told.borrow_mut().push(what)
        };
        let (log, pick, dropped, menu, toggled) = (tell(), tell(), tell(), tell(), tell());
        let hooks = Hooks {
            log: Box::new(move |level, text| log(format!("{level:?}: {text}"))),
            pick: Box::new(move || pick("pick".into())),
            dropped: Box::new(move |files| dropped(format!("{files:?}"))),
            menu: Box::new(move |_, _| menu("menu".into())),
            toggled: Box::new(move |open| toggled(format!("open {open}"))),
        };
        let system = Arc::new(system);
        let panel = AppsPanel::with_system(fonts.clone(), hooks, system.clone());
        assert!(!panel.is_open() && panel.hwnd().is_invalid());
        assert!(!panel.can(AppAction::Launch) && !panel.selected_is_launch_button_app());
        panel.open(true); // nothing without a window
        let parent = TestParent::show((width + 100, height + 100));
        let hwnd = panel.create(parent.1, 7).unwrap();
        assert_eq!((hwnd, sys::control_id(hwnd)), (panel.hwnd(), 7));
        panel.open(true);
        panel.place(RectI::new(0, 0, width, height));
        Self {
            panel,
            system,
            fonts,
            parent,
            told,
        }
    }

    fn wait_loaded(&self) {
        pump("the apps are read", || {
            let state = self.panel.state.borrow();
            state.loaded && !state.loading
        });
    }

    fn told(&self) -> Vec<String> {
        self.told.take()
    }

    fn send(&self, id: u32, wparam: usize, lparam: isize) {
        // SAFETY: plain values, in messages that carry no pointers.
        #[allow(unsafe_code)]
        unsafe {
            sys::send(self.panel.hwnd(), id, wparam, lparam)
        };
    }

    fn key(&self, key: VIRTUAL_KEY) {
        self.send(WM_KEYDOWN, usize::from(key.0), 0);
    }

    fn type_text(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.send(WM_CHAR, usize::from(unit), 0);
        }
    }

    /// A mouse message in the middle of a part.
    fn mouse(&self, hit: Hit, id: u32) {
        let r = {
            let (s, f) = (self.panel.state.borrow(), self.fonts.get());
            let button = |row: usize, slot| {
                let r = s.rows[row];
                s.action_rect(&f, s.row_top(&r), r.height, slot)
            };
            match hit {
                Hit::Refresh => s.parts.refresh,
                Hit::Close => s.parts.close,
                Hit::Drop => s.parts.drop,
                Hit::Launch(row) => button(row, Slot::Launch),
                Hit::Uninstall(row) => button(row, Slot::Uninstall),
                Hit::More(row) => button(row, Slot::More),
                Hit::Row(row) => RectF {
                    left: 80.0,
                    right: 90.0,
                    ..button(row, Slot::More)
                },
                Hit::None | Hit::Search => s.parts.search,
            }
        };
        let mid = |a, b| f32::midpoint(a, b) as u32;
        let at = win::make_long(mid(r.left, r.right), mid(r.top, r.bottom));
        self.send(id, 0, at as isize);
    }

    fn click(&self, hit: Hit) {
        self.mouse(hit, WM_LBUTTONDOWN);
        self.mouse(hit, WM_LBUTTONUP);
    }

    fn selected(&self) -> String {
        self.panel.selected().map_or_else(String::new, |(_, label, _)| label)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        *self.system.slow.lock().unwrap() = false;
        sys::destroy(self.parent.1);
        assert!(self.panel.hwnd().is_invalid() && !self.panel.is_open());
    }
}

const APPS: &[(&str, &str)] = &[
    ("com.android.camera2", "Camera"),
    ("org.mozilla.firefox", "Firefox"),
    ("com.android.settings", "Settings"),
    ("com.spotify.music", "Spotify"),
];
const USER: &[(&str, &str)] = &[
    ("org.mozilla.firefox", "Firefox"),
    ("com.spotify.music", "Spotify"),
    ("org.keyboard", ""),
];
const SIZE: (i32, i32) = (360, 700);

#[test]
fn the_panel_lists_filters_and_launches() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(APPS, Some(USER)), SIZE);
        assert_eq!(stage.told(), ["open true"]);
        assert!(sys::has_focus(stage.panel.hwnd()), "typing filters at once");
        assert!(!stage.panel.can(AppAction::Refresh), "it reads already");
        stage.wait_loaded();
        assert_eq!(
            stage.system.kept.lock().unwrap().as_deref(),
            Some("org.mozilla.firefox\tFirefox\ncom.spotify.music\tSpotify\norg.keyboard\t\n")
        );
        assert_eq!(
            rows(&stage.panel.state.borrow()),
            [
                "User 3",
                "Firefox",
                "org.keyboard",
                "Spotify",
                "BuiltIn 2",
                "Camera",
                "Settings"
            ]
        );
        assert_eq!(stage.selected(), "Firefox");
        stage.key(VK_DOWN);
        stage.key(VK_DOWN);
        stage.key(VK_RETURN);
        // Held down, it does not start the app again.
        stage.send(WM_KEYDOWN, usize::from(VK_RETURN.0), KEY_REPEATS);
        assert_eq!(stage.system.take(), ["launch com.spotify.music"]);
        assert_eq!(stage.told().len(), 1);

        stage.type_text("cAm");
        assert_eq!(stage.selected(), "Camera");
        stage.key(VK_BACK);
        stage.type_text("👍");
        assert_eq!(stage.panel.state.borrow().filter, "cA👍");
        stage.key(VK_BACK);
        assert_eq!(stage.panel.state.borrow().filter, "cA", "a whole character");
        stage.key(VK_ESCAPE);
        assert!(stage.panel.is_open() && stage.panel.state.borrow().filter.is_empty());
        stage.key(VK_ESCAPE);
        assert!(!stage.panel.is_open());
        assert_eq!(stage.told(), ["open false"]);
    });
}

#[test]
fn clicks_and_menus() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(APPS, Some(USER)), SIZE);
        stage.wait_loaded();
        stage.told();
        stage.click(Hit::Launch(1));
        stage.mouse(Hit::Launch(1), WM_LBUTTONDBLCLK);
        assert_eq!(stage.system.take(), ["launch org.mozilla.firefox"], "once");
        stage.click(Hit::Row(5));
        assert_eq!(stage.selected(), "Camera");
        assert!(stage.system.take().is_empty());
        stage.mouse(Hit::Row(5), WM_LBUTTONDBLCLK);
        assert_eq!(stage.system.take(), ["launch com.android.camera2"]);
        stage.told();
        stage.click(Hit::More(3));
        assert_eq!(stage.selected(), "Spotify");
        stage.click(Hit::Drop);
        stage.send(WM_CONTEXTMENU, 0, -1); // the menu key
        assert_eq!(stage.told(), ["menu", "pick", "menu"]);

        for action in [AppAction::Store, AppAction::Shortcut, AppAction::ForLaunch] {
            stage.panel.run(action);
        }
        assert!(stage.panel.selected_is_launch_button_app());
        stage.panel.run(AppAction::ForLaunch);
        assert!(!stage.panel.selected_is_launch_button_app());
        assert_eq!(
            stage.system.take(),
            [
                "store com.spotify.music",
                r"shortcut com.spotify.music C:\menu\Spotify.lnk"
            ]
        );
        assert_eq!(stage.told().len(), 3);
        stage.click(Hit::Close);
        assert!(!stage.panel.is_open());
    });
}

#[test]
fn uninstalling_asks_first() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(&APPS[..1], Some(USER)), SIZE);
        stage.wait_loaded();
        stage.told();
        let parent = Rc::clone(&stage.parent.0);
        parent.answer(&[VK_ESCAPE]);
        stage.key(VK_DELETE);
        assert!(parent.answered() && stage.system.take().is_empty(), "no");
        parent.answer(&[VK_LEFT, VK_RETURN]);
        stage.key(VK_DELETE);
        assert!(parent.answered());
        assert!(!stage.panel.can(AppAction::Uninstall), "one at a time");
        pump("it is uninstalled", || !stage.panel.state.borrow().managing);
        assert_eq!(stage.system.take(), ["uninstall org.mozilla.firefox"]);
        let told = stage.told();
        assert!(
            told[0].starts_with("Success: ") && told[0].contains("Firefox"),
            "{told:?}"
        );
        pump("read again", || stage.panel.state.borrow().apps.len() == 3);
        assert_eq!(stage.selected(), "org.keyboard");
    });
}

#[test]
fn failures_are_told() {
    on_hidden_desktop(|| {
        let fake = Fake {
            refuses: true,
            ..Fake::new(APPS, Some(USER))
        };
        let stage = Stage::new(fake, SIZE);
        stage.wait_loaded();
        stage.told();
        stage.parent.0.answer(&[VK_LEFT, VK_RETURN]);
        stage.panel.run(AppAction::Uninstall);
        pump("it failed", || !stage.panel.state.borrow().managing);
        let told = stage.told();
        assert!(
            told[0].starts_with("Error: ") && told[0].contains("DELETE_FAILED"),
            "{told:?}"
        );
        assert!(stage.panel.state.borrow().apps.iter().all(|a| a.busy.is_empty()));
        stage.panel.run(AppAction::Launch);
        assert_eq!(stage.told()[1], "Error: no WSA");
    });
}

#[test]
fn a_change_while_it_reads_is_read_again() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(APPS, None).slow(), SIZE);
        stage.fonts.set_dpi(144);
        stage.panel.relayout();
        *stage.system.slow.lock().unwrap() = false;
        stage.wait_loaded();
        assert_eq!(
            stage.panel.state.borrow().apps[0].icon_px,
            48,
            "the icons of the new DPI"
        );
        assert!(!stage.panel.state.borrow().known);

        *stage.system.slow.lock().unwrap() = true;
        stage.panel.reload();
        stage.panel.reload(); // Android started meanwhile
        assert!(stage.panel.state.borrow().reload_pending);
        *stage.system.user.lock().unwrap() = Some(Vec::new());
        *stage.system.slow.lock().unwrap() = false;
        stage.wait_loaded();
        assert!(stage.panel.state.borrow().live);
    });
}

#[test]
fn a_panel_closed_while_it_works_is_gone() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(APPS, None).slow(), SIZE);
        let panel = Rc::downgrade(&stage.panel);
        drop(stage); // the worker still reads
        assert!(panel.upgrade().is_none());
    });
}

#[test]
fn a_screen_reader_uses_the_panel() {
    on_hidden_desktop(|| {
        let stage = Stage::new(Fake::new(APPS, Some(USER)), SIZE);
        stage.wait_loaded();
        stage.told();
        let panel = &stage.panel;
        let mut all = Vec::new();
        panel.access_elements(&mut all);
        let id = |label: &str| all.iter().find(|e| e.name == label).unwrap().id;
        assert_eq!(panel.access_focus(), id("Firefox"));
        let act = |id, action, value: &str| Rc::clone(panel).access_action(id, action, value);
        act(id("Camera"), Action::Select, "");
        assert_eq!(stage.selected(), "Camera");
        act(id("Settings") + 1, Action::Invoke, "");
        assert_eq!(stage.system.take(), ["launch com.android.settings"]);
        act(id("Spotify") + 3, Action::Invoke, "");
        act(ACC_DROP, Action::Invoke, "");
        assert_eq!(stage.told()[1..], ["menu", "pick"]);
        act(ACC_SEARCH, Action::SetValue, "spot\n");
        assert_eq!(stage.selected(), "Spotify");
        act(id("Camera"), Action::Select, ""); // filtered out: nothing
        assert_eq!(stage.selected(), "Spotify");
        act(ACC_SEARCH, Action::SetValue, "?");
        assert_eq!(panel.access_focus(), ACC_SEARCH);
        act(ACC_CLOSE, Action::Invoke, "");
        assert!(!panel.is_open());
    });
}

/// Pictures of the panel, each DPI and theme.
#[test]
fn the_panel_is_drawn() {
    on_hidden_desktop(|| {
        let mut many: Vec<(String, String)> = (1..40)
            .map(|i| (format!("org.example.application.number{i}"), format!("Example {i}")))
            .collect();
        many.push((
            format!("com.example.{}app", "long.".repeat(12)),
            "An app with a very long name that the panel has no room for".into(),
        ));
        let apps: Vec<(&str, &str)> = many.iter().map(|(p, l)| (p.as_str(), l.as_str())).collect();
        for at in SHEETS {
            let show = |what: &str, fake: Fake, prepare: &dyn Fn(&Stage)| {
                theme::use_palette(at.1);
                let px = |v: i32| v * at.0 as i32 / 96;
                let stage = Stage::new(fake, (px(360), px(560)));
                stage.fonts.set_dpi(at.0);
                stage.panel.relayout();
                prepare(&stage);
                let picture = window(stage.panel.hwnd());
                picture.save(&name(&format!("panel-{what}"), at));
                picture
            };
            show("loading", Fake::default().slow(), &|_| {});
            show("empty", Fake::new(&[], Some(&[])), &|s| s.wait_loaded());
            show("offline", Fake::new(APPS, None), &|s| s.wait_loaded());
            let picture = show("apps", Fake::new(&apps, Some(&apps[..3])), &|s| {
                s.wait_loaded();
                s.mouse(Hit::Uninstall(2), WM_MOUSEMOVE);
            });
            assert!(picture.count(0x1F_8F55) > 50, "the focused field's line");
            show("long", Fake::new(&apps, Some(&apps[38..])), &|s| {
                s.wait_loaded();
                s.type_text("long");
            });
            show("no-match", Fake::new(APPS, Some(USER)), &|s| {
                s.wait_loaded();
                s.type_text(&"WWWW no such app ".repeat(3));
                s.mouse(Hit::Drop, WM_MOUSEMOVE);
            });
            show("end", Fake::new(&apps, Some(&apps[..3])), &|s| {
                s.wait_loaded();
                s.key(VK_END);
                s.key(VK_UP);
                let mut state = s.panel.state.borrow_mut();
                let last = state.apps.len() - 1;
                state.apps[last].busy = text::get(IDS_APPS_UNINSTALLING);
                state.scroll.hot = true;
            });
        }
    });
}

/// This PC's Start menu entries and icons, read only: Android is not asked and nothing is kept. Says
/// how many there are, not which.
#[test]
#[ignore = "reads this PC's Start menu"]
fn reads_the_real_start_menu() {
    struct ReadOnly(system::Windows);
    impl AppsSystem for ReadOnly {
        fn launcher_apps(&self) -> Vec<LauncherApp> {
            self.0.launcher_apps()
        }
        fn user_apps(&self, _: &StopToken) -> Option<Vec<AppEntry>> {
            None
        }
        fn reconcile(&self, _: &mut Vec<LauncherApp>, _: &StopToken) {}
        fn kept(&self) -> Option<String> {
            self.0.kept()
        }
        fn keep(&self, _: &str) {}
        fn icons(&self, apps: &[IconSource], px: i32, stop: &StopToken) -> Vec<Vec<u8>> {
            self.0.icons(apps, px, stop)
        }
        fn uninstall(&self, _: &str, _: &StopToken) -> Result<String, String> {
            unreachable!()
        }
        fn clear_data(&self, _: &str, _: &StopToken) -> Result<String, String> {
            unreachable!()
        }
        fn launch(&self, _: &str) -> Result<()> {
            unreachable!()
        }
        fn open_store(&self, _: &str) {
            unreachable!()
        }
        fn desktop_shortcut(&self, _: &Path, _: &str) -> Result<()> {
            unreachable!()
        }
        fn launch_button_app(&self) -> String {
            unreachable!()
        }
        fn set_launch_button_app(&self, _: &str) -> bool {
            unreachable!()
        }
    }
    let _com = ComApartment::mta();
    let system = ReadOnly(system::Windows::new());
    let loaded = read_apps(&system, 32, &StopToken::never()).unwrap();
    let count = |what: fn(&state::App) -> bool| loaded.apps.iter().filter(|a| what(a)).count();
    println!(
        "{} apps: {} open, {} with an icon, {} the user's; split known: {}",
        loaded.apps.len(),
        count(state::App::opens),
        count(|a| a.icon_px == 32),
        count(|a| a.user),
        loaded.known
    );
    assert!(loaded.apps.iter().all(|a| !a.label.is_empty() && !a.package.is_empty()));
}
