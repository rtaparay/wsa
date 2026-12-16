// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The window: creation, its messages, what it shows and its place on the screen. Port of
//! `legacy/src/gui/MainWindow.{h,cpp}`, of the window's half of `MainWindowLayout.cpp` (`Layout`,
//! `Paint`, `SetLogVisible`, `RestorePlacement`, `KeepOnScreen`, `FitApps`, `SavePlacement`) and of
//! the half of `MainWindowState.cpp` that shows (`UpdateControls`, `SetStatus`, `Log`,
//! `LogBlockedDevices`, `UpdateBluetoothRunning`).
//!
//! Differences from the C++ (faults fixed):
//! - Enter presses the focused button.
//! - Reading Windows and the release has a thread of its own: with one for both, a job started
//!   meanwhile (stopping WSA) froze the window until the network had answered.
//! - The taskbar button shows progress: the taskbar's message did not reach an elevated window.
//! - The keyboard never stays on a button or a log that was hidden under it.
//! - The log closes by as much as the window grew for it; the window grows when a translation, a
//!   newer app's button or a longer release no longer fits its size.
use crate::ids;
use crate::jobs::Event;
use crate::layout::{self, AppsGrowth, Content, Layout, SavedPlace};
use crate::menus::Menus;
use crate::model::{self, Job, Model, Now};
use crate::paint::{self, Bar, Scene};
use crate::panel::{MakePanel, Panel};
use crate::platform::Platform;
use crate::sys::{AndroidWatch, Taskbar, TaskbarButton};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, HMENU, IDCANCEL, IDOK, MSG, SC_KEYMENU, SHOW_WINDOW_CMD, SIZE_MINIMIZED, SPI_SETWORKAREA,
    WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_CREATE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DRAWITEM, WM_DROPFILES, WM_DWMCOMPOSITIONCHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_INITMENUPOPUP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT,
    WM_PRINTCLIENT, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE, WM_SYSCHAR, WM_SYSCOMMAND, WM_THEMECHANGED, WM_TIMER,
    WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};
use wsa_app::google_play;
use wsa_app::host::{self, KERNELSU, MAGISK, RootMode};
use wsa_bridges::registration::ID_KNOWN_SETTING;
use wsa_core::config::{APP_VERSION, PRODUCT};
use wsa_core::privacy::{Device, blocked};
use wsa_core::progress::Progress;
use wsa_core::{Level, Message};
use wsa_dialogs::apps_panel::Hooks;
use wsa_gui::access::{Content as AccessContent, Speech};
use wsa_gui::button::{self, ButtonKind, ButtonLook};
use wsa_gui::d2d::{self, SharedFonts};
use wsa_gui::gdi::{Icon, IconSize, with_paint};
use wsa_gui::geom::{RectF, RectI, lround, mul_div};
use wsa_gui::log::LogView;
use wsa_gui::menus::MenuBar;
use wsa_gui::tooltip::Tooltip;
use wsa_gui::win::{self, Class, ClassLook, Create, Handler, Msg};
use wsa_gui::work::{EventWatch, Inbox, Worker};
use wsa_gui::{dialogs, icon, sys, text, theme, uia};
use wsa_lang::LanguageInfo;
use wsa_lang::ids::*;
use wsa_win::settings::Store;

/// The icon of the program (`IDI_APP` of resources/resource.h).
const APP_ICON: u16 = 1;
const ANIMATION_TIMER: usize = 1;
const FRAME: Duration = Duration::from_millis(15);
/// One shot: a Launch got no Android window.
pub const LAUNCH_TIMER: usize = 2;

/// A worker left an [`Event`].
pub const WM_WORK: u32 = WM_APP + 1;
/// The background host signalled a change.
pub const WM_HOST_CHANGED: u32 = WM_APP + 2;
/// Posted on a display change, once Windows has moved its windows.
const WM_SCREENS_CHANGED: u32 = WM_APP + 3;
/// An Android app's window appeared while a Launch was watched.
pub const WM_ANDROID_SHOWN: u32 = WM_APP + 4;

/// The buttons in their Tab order, which is the order they are made in: the source, the folder, the
/// main buttons, the log's expander, then those on the menu bar's line from left to right.
pub const BUTTONS: [u32; 11] = [
    ids::SOURCE_MENU,
    ids::CHANGE_FOLDER,
    ids::BT_TOGGLE,
    ids::CANCEL,
    ids::LAUNCH,
    ids::INSTALL,
    ids::REGISTER,
    ids::EXPAND,
    ids::APPS,
    ids::UPDATE_APP,
    ids::SUPPORT,
];
/// Those that a state can disable.
const SWITCHED: [u32; 8] = [
    ids::INSTALL,
    ids::CANCEL,
    ids::LAUNCH,
    ids::CHANGE_FOLDER,
    ids::SOURCE_MENU,
    ids::BT_TOGGLE,
    ids::REGISTER,
    ids::UPDATE_APP,
];
/// Those of the right-hand columns, which share one width.
const COLUMNS: [u32; 8] = [
    ids::CANCEL,
    ids::LAUNCH,
    ids::INSTALL,
    ids::CHANGE_FOLDER,
    ids::BT_TOGGLE,
    ids::UPDATE_APP,
    ids::APPS,
    ids::SUPPORT,
];

/// What screen readers were last told about the running job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    pub phase: String,
    /// -1: none.
    pub tenth: i32,
    pub percent: i32,
}

impl Default for Spoken {
    fn default() -> Self {
        Self {
            phase: String::new(),
            tenth: -1,
            percent: -1,
        }
    }
}

/// See the [module docs](self).
pub struct MainWindow {
    pub me: Weak<Self>,
    pub platform: Arc<dyn Platform>,
    pub hwnd: Cell<HWND>,
    pub fonts: SharedFonts,
    tips: Tooltip,
    pub menu: MenuBar,
    pub menus: Cell<Menus>,
    /// The folders of the Windows folders menu, by command.
    pub folder_items: RefCell<Vec<String>>,
    pub languages: RefCell<Vec<LanguageInfo>>,
    pub log: Rc<LogView>,
    pub apps: Box<dyn Panel>,
    pub access: uia::Window,
    pub spoken: RefCell<Spoken>,
    _icons: [Option<Icon>; 2],

    // What is known and shown.
    pub model: RefCell<Model>,
    pub layout: Cell<Layout>,
    pub status: RefCell<(Level, String)>,
    pub log_visible: Cell<bool>,
    /// Log lines since the log was last seen.
    pub unread: Cell<usize>,
    pub progress: RefCell<Progress>,
    /// The bar as painted, 0..1: it glides to the progress.
    pub shown: Cell<f32>,
    /// The last job failed (true) or succeeded.
    pub failed: Cell<Option<bool>>,
    animation: Cell<Instant>,
    /// The microphone and the camera: said in the log as blocked by Windows.
    device_blocked: Cell<[bool; 2]>,
    /// The message about the BIOS/UEFI was shown.
    pub virtualization_told: Cell<bool>,

    // Work.
    pub inbox: Inbox<Event>,
    pub job: Cell<Job>,
    pub worker: RefCell<Option<Worker>>,
    pub refreshing: Cell<bool>,
    pub reader: RefCell<Option<Worker>>,
    pub closing: Cell<bool>,
    /// "Remove everything" deleted the settings: they are not written again.
    pub forget_settings: Cell<bool>,
    /// Magisk or KernelSU-Next mode changed: Android restarts once it confirms that.
    pub root_mode_restart: Cell<Option<RootMode>>,
    /// A setting Android reads at its start changed: it opens again after the stop.
    pub relaunch_after_stop: Cell<bool>,
    /// Android did not answer a Launch: Launch again after the stop.
    pub launch_after_stop: Cell<bool>,
    pub launch_watch: RefCell<Option<AndroidWatch>>,
    host_changed: RefCell<Option<EventWatch>>,

    // Windows.
    focus: sys::FocusKeeper,
    tracking_mouse: Cell<bool>,
    taskbar_created: u32,
    taskbar: RefCell<Option<TaskbarButton>>,
    pub taskbar_shows: Cell<Taskbar>,
    /// The window grew for the apps panel.
    apps_growth: Cell<Option<AppsGrowth>>,
    /// ... and for the log: pixels, at a DPI.
    log_growth: Cell<Option<(i32, u32)>>,
}

impl std::fmt::Debug for MainWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainWindow")
            .field("hwnd", &self.hwnd)
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------------------------
// Creation
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// Makes the window, shows it and starts reading Windows and the release. `class`: its class name,
    /// by which a second instance and the background host's icon find it.
    pub fn open(
        platform: Arc<dyn Platform>,
        panel: MakePanel,
        class: &str,
        show: SHOW_WINDOW_CMD,
    ) -> wsa_win::Result<Rc<Self>> {
        let icons = [
            Icon::resource(APP_ICON, IconSize::Big),
            Icon::resource(APP_ICON, IconSize::Small),
        ];
        let handle = |icon: &Option<Icon>| icon.as_ref().map(Icon::get).unwrap_or_default();
        let look = ClassLook {
            black_background: true, // transparent on Mica
            icon: handle(&icons[0]),
            small_icon: handle(&icons[1]),
            ..ClassLook::default()
        };
        let class = Class::<Self>::register(class, look)?;
        if let Some(failure) = d2d::failure() {
            return Err(failure);
        }
        let window = Rc::new_cyclic(|me| Self::new(me, platform, panel, icons));
        let with = Create {
            title: PRODUCT,
            style: WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            rect: RectI::new(CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT + 640, CW_USEDEFAULT + 720),
            ..Create::default()
        };
        class.create(&window, &with)?;
        window.restore_placement(show);
        window.log(Level::Info, text::format(IDS_LOG_STARTED, &[&PRODUCT, &APP_VERSION]));
        window.refresh(false); // read after the window is visible
        Ok(window)
    }

    fn new(me: &Weak<Self>, platform: Arc<dyn Platform>, panel: MakePanel, icons: [Option<Icon>; 2]) -> Self {
        let fonts = SharedFonts::new(96);
        let saved = platform.system().store().read("InstallFolder", "");
        let folder = if saved.is_empty() {
            wsa_core::paths::default_folder()
        } else {
            saved.into()
        };
        let model = Model::new(folder, platform.system().official_features());
        Self {
            me: me.clone(),
            hwnd: Cell::default(),
            tips: Tooltip::new(&fonts),
            menu: MenuBar::new(&fonts),
            menus: Cell::default(),
            folder_items: RefCell::default(),
            languages: RefCell::default(),
            log: LogView::new(&fonts),
            apps: panel(fonts.clone(), Self::apps_hooks(me)),
            access: uia::Window::new(),
            spoken: RefCell::default(),
            _icons: icons,
            model: RefCell::new(model),
            layout: Cell::default(),
            status: RefCell::new((Level::Info, String::new())),
            log_visible: Cell::new(platform.system().store().read_dword("LogVisible", 0) != 0),
            unread: Cell::new(0),
            progress: RefCell::default(),
            shown: Cell::new(0.0),
            failed: Cell::new(None),
            animation: Cell::new(Instant::now()),
            device_blocked: Cell::default(),
            virtualization_told: Cell::new(false),
            inbox: Inbox::new(WM_WORK),
            job: Cell::default(),
            worker: RefCell::default(),
            refreshing: Cell::new(false),
            reader: RefCell::default(),
            closing: Cell::new(false),
            forget_settings: Cell::new(false),
            root_mode_restart: Cell::new(None),
            relaunch_after_stop: Cell::new(false),
            launch_after_stop: Cell::new(false),
            launch_watch: RefCell::default(),
            host_changed: RefCell::default(),
            focus: sys::FocusKeeper::default(),
            tracking_mouse: Cell::new(false),
            taskbar_created: sys::registered_message("TaskbarButtonCreated"),
            taskbar: RefCell::default(),
            taskbar_shows: Cell::default(),
            apps_growth: Cell::new(None),
            log_growth: Cell::new(None),
            fonts,
            platform,
        }
    }

    fn apps_hooks(me: &Weak<Self>) -> Hooks {
        let window = || {
            let me = me.clone();
            move || me.upgrade()
        };
        let (log, pick, dropped, menu, toggled) = (window(), window(), window(), window(), window());
        Hooks {
            log: Box::new(move |level, text| {
                let Some(w) = log() else { return };
                w.log(level, text);
                if level != Level::Info {
                    w.set_status(level, text);
                }
            }),
            pick: Box::new(move || {
                if let Some(w) = pick() {
                    w.pick_app_files();
                }
            }),
            dropped: Box::new(move |files| {
                if let Some(w) = dropped() {
                    w.install_app_files(&files);
                }
            }),
            menu: Box::new(move |x, y| {
                if let Some(w) = menu() {
                    w.menu.track_context(w.hwnd.get(), w.menus.get().app, (x, y));
                }
            }),
            toggled: Box::new(move |open| {
                let Some(w) = toggled() else { return };
                w.fit_apps(open);
                let button = w.child(ids::APPS);
                sys::invalidate(button);
                w.button_state_changed(ids::APPS);
                // Closed while it had the keyboard: the keyboard goes to the button that opens it again.
                // (Windows has given it to the window already; the C++ looked for it on the panel only.)
                let focus = sys::focus();
                let homeless = focus.is_invalid() || focus == w.apps.hwnd() || focus == w.hwnd.get();
                if !open && homeless {
                    sys::set_focus(button);
                }
            }),
        }
    }

    /// `WM_CREATE`.
    fn on_create(self: &Rc<Self>) {
        let hwnd = self.hwnd.get();
        d2d::apply_backdrop(hwnd);
        self.fonts.set_dpi(sys::dpi(hwnd));
        self.build_menus();

        for id in BUTTONS {
            let _ = button::create(hwnd, id, &self.label(id));
        }
        self.describe_buttons();
        let content: Rc<dyn AccessContent> = self.clone();
        self.access.attach(hwnd, Rc::downgrade(&content));
        let problems = [
            self.log.create(hwnd, ids::LOG).err().map(Message::from),
            self.apps.create(hwnd, ids::APPS_PANEL.cast_signed()).err(),
        ];
        sys::show(self.log.hwnd(), self.log_visible.get());
        self.inbox.attach(hwnd);
        for problem in problems.iter().flatten() {
            self.log(Level::Error, text::render(problem));
        }
        self.set_status(Level::Info, text::get(IDS_STATUS_READING));
        self.update_controls();

        // The background host runs in its own process: it signals its changes.
        let event = self.platform.host_changed_event();
        *self.host_changed.borrow_mut() = EventWatch::new(&event, hwnd, WM_HOST_CHANGED).ok();
        self.update_host_state();
        // Windows Hello (and Bluetooth when it is on) for Android: the background host keeps serving
        // them after this window closes.
        if let Err(e) = self.platform.system().host().start() {
            self.log(Level::Warning, text::render(&e));
        }

        // Android apps dropped on the window install as on a double click.
        sys::accept_files(hwnd);
        // The taskbar runs in Explorer, which is not elevated.
        crate::sys::allow_message(hwnd, self.taskbar_created);
    }

    /// The message loop, until the window closes; then waits for its workers. The exit code.
    pub fn run(&self) -> i32 {
        let accelerators = crate::menus::accelerators();
        let code = win::message_loop(self.hwnd.get(), accelerators.as_ref(), |msg| self.before_message(msg));
        self.finish();
        code
    }

    /// The workers were told to stop as the window closed; what they still post goes nowhere.
    pub fn finish(&self) {
        drop(self.worker.take());
        drop(self.reader.take());
    }

    /// A message of the loop before anything else sees it; true: handled.
    pub fn before_message(&self, msg: &MSG) -> bool {
        let hwnd = self.hwnd.get();
        match msg.message {
            // Alt+letter opens the client-area menu bar (no native menu does it).
            WM_SYSCHAR if sys::root(msg.hwnd) == hwnd => {
                char_of(msg.wParam.0).is_some_and(|key| self.menu.open_by_mnemonic(hwnd, key))
            }
            // Enter held down presses a button once.
            WM_KEYDOWN if msg.wParam.0 == usize::from(VK_RETURN.0) => {
                let again = msg.lParam.0 & (1 << 30) != 0;
                again && self.focused_button().is_some()
            }
            _ => false,
        }
    }
}

/// The character of a `WM_SYSCHAR` or an `SC_KEYMENU`.
fn char_of(code: usize) -> Option<char> {
    u32::try_from(code).ok().and_then(char::from_u32)
}

// ---------------------------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------------------------

impl Handler for MainWindow {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        if msg.id == WM_NCCREATE {
            self.hwnd.set(msg.hwnd);
            return None;
        }
        if msg.id == self.taskbar_created && self.taskbar_created != 0 {
            // The first time, and again when Explorer was started anew.
            let button = TaskbarButton::new();
            if let Some(button) = &button {
                button.show(msg.hwnd, self.taskbar_shows.get());
            }
            *self.taskbar.borrow_mut() = button;
            return Some(0);
        }
        // The keyboard goes back where it was when the window was left (a dialog, another program),
        // before screen readers are told that the window itself has it.
        if msg.id == WM_SETFOCUS && self.focus.restore(msg.hwnd) {
            return Some(0);
        }
        self.tips.handle(msg);
        if let Some(result) = self.access.handle(msg) {
            return Some(result);
        }
        if let Some(result) = self.menu.handle(msg) {
            return Some(result);
        }
        self.on_message(msg)
    }
}

impl MainWindow {
    #[allow(clippy::too_many_lines)] // one arm per message
    fn on_message(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        let hwnd = msg.hwnd;
        match msg.id {
            WM_CREATE => self.on_create(),
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => with_paint(hwnd, |dc| self.paint(dc)),
            WM_PRINTCLIENT => self.paint(HDC(msg.wparam as *mut _)),
            WM_SIZE => {
                if msg.wparam != SIZE_MINIMIZED as usize {
                    self.lay_out();
                }
            }
            WM_GETMINMAXINFO => {
                let (width, height) = self.smallest_window();
                msg.set_min_track(width, height);
            }
            WM_DPICHANGED => {
                let (dpi, r) = msg.dpi_changed()?;
                self.fonts.set_dpi(dpi);
                self.menu.remeasure();
                self.log.relayout();
                self.apps.relayout();
                sys::place(hwnd, r);
                self.lay_out();
                sys::redraw_all(hwnd);
            }
            WM_DISPLAYCHANGE => {
                // Posted: Windows moves the windows off an unplugged screen around this message.
                sys::post(hwnd, WM_SCREENS_CHANGED, 0, 0);
                return None;
            }
            WM_SCREENS_CHANGED => self.keep_on_screen(),
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => {
                if msg.id == WM_SETTINGCHANGE && msg.wparam == SPI_SETWORKAREA.0 as usize {
                    sys::post(hwnd, WM_SCREENS_CHANGED, 0, 0); // the taskbar
                }
                // Windows' light / dark app mode or high contrast: with "Follow Windows" the palette
                // changes with it, everything else repaints on the same one.
                if theme::refresh_theme() {
                    self.apply_theme();
                } else {
                    d2d::apply_backdrop(hwnd);
                    sys::redraw_all(hwnd);
                }
            }
            WM_MOUSEMOVE => {
                if !self.tracking_mouse.get() {
                    self.tracking_mouse.set(sys::track_mouse(hwnd, false));
                }
                self.set_hot_menu(self.menu.hit_test(msg.point()));
            }
            WM_MOUSELEAVE => {
                self.tracking_mouse.set(false);
                self.set_hot_menu(None);
            }
            WM_LBUTTONDOWN => {
                if let Some(index) = self.menu.hit_test(msg.point()) {
                    self.menu.open(hwnd, index, false);
                }
            }
            WM_SYSCOMMAND => {
                if msg.wparam & 0xFFF0 != SC_KEYMENU as usize {
                    return None;
                }
                let key = msg.lparam.cast_unsigned();
                if key == 0 {
                    self.menu.open(hwnd, 0, true); // Alt alone or F10
                } else if key == usize::from(b' ') || !char_of(key).is_some_and(|c| self.menu.open_by_mnemonic(hwnd, c))
                {
                    return None; // Alt+Space: the window's own menu
                }
            }
            WM_INITMENUPOPUP => self.on_menu_opens(HMENU(msg.wparam as *mut _)),
            WM_DRAWITEM => {
                let item = msg.draw_item()?;
                button::draw(&item, &self.fonts.get(), &self.look(item.CtlID));
                return Some(1);
            }
            WM_CONTEXTMENU => {
                let (target, at) = msg.context_menu()?;
                // Asked with the keyboard: at the control.
                let at = at.unwrap_or_else(|| {
                    let (r, inset) = (sys::window_rect(target), self.fonts.get().s(24));
                    (r.left + inset, r.top + inset)
                });
                if target == self.log.hwnd() {
                    self.menu.track_context(hwnd, self.menus.get().log, at);
                }
            }
            WM_COMMAND => {
                let (id, _, _) = msg.command()?;
                if id == IDOK.0.cast_unsigned() {
                    self.enter();
                } else if id == IDCANCEL.0.cast_unsigned() {
                    self.on_command(ids::CANCEL); // Esc
                } else {
                    self.on_command(id);
                }
            }
            WM_DROPFILES => {
                let files = msg.dropped_files().unwrap_or_default();
                self.install_app_files(&files);
            }
            WM_HOST_CHANGED => self.update_host_state(),
            WM_ACTIVATE => {
                // Besides the host's notifications: a host that ended without telling (killed) is seen
                // here. The apps panel reads the apps again: one may have been installed meanwhile (the
                // install dialog is a process of its own), or Android started.
                if msg.activated()? {
                    self.update_host_state();
                    if self.apps.is_open() {
                        self.apps.reload();
                    }
                } else {
                    self.focus.leave(hwnd);
                }
                return None;
            }
            WM_ANDROID_SHOWN => self.end_launch_watch(), // Android answered the Launch
            WM_TIMER => match msg.wparam {
                LAUNCH_TIMER => self.on_launch_silent(),
                ANIMATION_TIMER => self.animate(),
                _ => return None,
            },
            WM_WORK => {
                while let Some(event) = self.inbox.next() {
                    self.on_event(event);
                }
            }
            WM_CLOSE => self.close(),
            WM_DESTROY => {
                sys::kill_timer(hwnd, ANIMATION_TIMER);
                self.end_launch_watch();
                self.access.detach();
                drop(self.host_changed.take());
                self.inbox.close();
                win::quit(0);
            }
            _ => return None,
        }
        Some(0)
    }

    fn close(&self) {
        // A removal takes seconds and cannot stop half-way.
        if self.closing.get() || self.job.get() == Job::Removing {
            return;
        }
        if self.busy() && !self.confirm(IDS_CLOSE_HEADING, &text::get(IDS_CLOSE_MESSAGE), IDS_CLOSE_OK, false) {
            return;
        }
        if self.closing.replace(true) {
            return; // asked twice, and the other question was answered first
        }
        for worker in [&self.worker, &self.reader] {
            if let Some(worker) = &*worker.borrow() {
                worker.request_stop();
            }
        }
        if !self.forget_settings.get() {
            self.save_placement(); // after "Remove everything" nothing is written again
        }
        sys::destroy(self.hwnd.get());
    }

    fn set_hot_menu(&self, index: Option<usize>) {
        if self.menu.set_hot(index) {
            sys::invalidate(self.hwnd.get());
        }
    }

    /// The button with the keyboard.
    fn focused_button(&self) -> Option<u32> {
        let focus = sys::focus();
        let id = sys::control_id(focus);
        let button = sys::parent(focus) == self.hwnd.get() && BUTTONS.contains(&id);
        (button && sys::is_enabled(focus)).then_some(id)
    }

    /// Enter: presses the button that has the keyboard, as Space does. (The C++ ignored Enter.)
    fn enter(&self) {
        if let Some(button) = self.focused_button() {
            self.on_command(button);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What it shows
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// The app's settings.
    pub fn store(&self) -> &Store {
        self.platform.system().store()
    }

    pub fn busy(&self) -> bool {
        self.job.get() != Job::None
    }

    pub fn child(&self, id: u32) -> HWND {
        sys::child(self.hwnd.get(), id)
    }

    /// Whether a command is possible now.
    pub fn can(&self, command: u32) -> bool {
        if let Some(action) = ids::app_action(command) {
            return self.job.get() != Job::Removing && self.apps.can(action);
        }
        let model = self.model.borrow();
        let now = Now {
            model: &model,
            job: self.job.get(),
            refreshing: self.refreshing.get(),
            log_lines: self.log.count(),
        };
        model::can(command, &now, &*self.platform)
    }

    /// A question; `ok` names what OK does.
    pub fn confirm(&self, heading: u32, message: &str, ok: u32, danger: bool) -> bool {
        dialogs::confirm(self.hwnd.get(), &text::get(heading), message, &text::get(ok), danger)
    }

    pub fn inform(&self, heading: u32, message: &str) {
        dialogs::inform(self.hwnd.get(), &text::get(heading), message);
    }

    /// What a button says.
    pub fn label(&self, id: u32) -> String {
        let text = match id {
            ids::SOURCE_MENU => return model::source_text(self.store()),
            ids::INSTALL => model::install_look(self.model.borrow().install()).0,
            ids::CHANGE_FOLDER => IDS_BTN_CHANGE,
            ids::BT_TOGGLE => IDS_SYS_BLUETOOTH,
            ids::CANCEL => IDS_CANCEL,
            ids::LAUNCH => IDS_BTN_LAUNCH,
            ids::REGISTER => IDS_BTN_REGISTER,
            ids::EXPAND => IDS_BTN_LOG,
            ids::APPS => IDS_BTN_APPS,
            ids::UPDATE_APP => IDS_BTN_APP_UPDATE,
            _ => IDS_BTN_SUPPORT,
        };
        text::get(text)
    }

    /// How a button looks now.
    fn look(&self, id: u32) -> ButtonLook {
        let plain = |icon| ButtonLook::new(ButtonKind::Standard, Some(icon));
        // On the menu bar's line: on the window's background, not on a card.
        let bar = |kind, icon| ButtonLook {
            on_card: false,
            ..ButtonLook::new(kind, Some(icon))
        };
        let (_, install_icon, install) = model::install_look(self.model.borrow().install());
        match id {
            ids::SOURCE_MENU => ButtonLook::new(ButtonKind::Combo, None),
            ids::CHANGE_FOLDER => plain(icon::FOLDER),
            ids::BT_TOGGLE => ButtonLook {
                icon_color: Some(|p| p.bluetooth),
                glow: if self.model.borrow().bluetooth.running {
                    Some(|p| p.bluetooth)
                } else {
                    None
                },
                ..plain(icon::BLUETOOTH)
            },
            ids::CANCEL => plain(icon::CANCEL),
            ids::LAUNCH => ButtonLook::new(model::kind(!install), Some(icon::PLAY)),
            ids::INSTALL => ButtonLook::new(model::kind(install), Some(install_icon)),
            ids::REGISTER => plain(icon::OPEN_IN_NEW),
            ids::EXPAND => ButtonLook {
                on_card: false,
                expanded: self.log_visible.get(),
                badge: match self.unread.get() {
                    0 => String::new(),
                    n if n > 99 => "99+".to_owned(),
                    n => n.to_string(),
                },
                ..ButtonLook::new(ButtonKind::Expander, None)
            },
            // Glows while the panel is open.
            ids::APPS => ButtonLook {
                glow: if self.apps.is_open() {
                    Some(|p| p.accent_text)
                } else {
                    None
                },
                ..bar(ButtonKind::Standard, icon::ALL_APPS)
            },
            ids::UPDATE_APP => bar(ButtonKind::Accent, icon::SYNC),
            // A quiet button: its heart is grey like the other icons and turns sponsor pink only under
            // the mouse (green stays for actions and status).
            _ => ButtonLook {
                icon_hot_color: Some(|p| p.support),
                ..bar(ButtonKind::Standard, icon::HEART_FILL)
            },
        }
    }

    pub fn set_status(&self, level: Level, text: impl Into<String>) {
        let text = text.into();
        let new = {
            let now = self.status.borrow();
            (now.0, now.1.as_str()) != (level, text.as_str())
        };
        if new {
            self.announce(level, &text);
        }
        self.show_status(level, text);
    }

    /// [`Self::set_status`] without a word to screen readers.
    pub fn show_status(&self, level: Level, text: String) {
        *self.status.borrow_mut() = (level, text);
        sys::invalidate_f(self.hwnd.get(), self.layout.get().status);
    }

    pub fn log(&self, level: Level, text: impl Into<String>) {
        self.log.append(level, text);
        if !self.log_visible.get() {
            self.unread.set(self.unread.get() + 1);
            sys::invalidate(self.child(ids::EXPAND));
        }
    }

    /// Into the log and the status line.
    pub fn report(&self, level: Level, text: impl Into<String>) {
        let text = text.into();
        self.log(level, text.clone());
        self.set_status(level, text);
    }

    /// An error, into the log and the status line.
    pub fn fail(&self, error: &Message) {
        self.report(Level::Error, text::render(error));
    }

    pub fn clear_log(&self) {
        self.log.clear();
        self.unread.set(0); // the C++ went on counting lines that were gone
        sys::invalidate(self.child(ids::EXPAND));
    }

    pub fn show_in_taskbar(&self, what: Taskbar) {
        self.taskbar_shows.set(what);
        if let Some(button) = &*self.taskbar.borrow() {
            button.show(self.hwnd.get(), what);
        }
    }

    /// The bar starts again from nothing.
    pub fn reset_progress(&self) {
        self.progress.replace(Progress::default());
        self.shown.set(0.0);
        self.failed.set(None);
    }

    pub fn start_animation(&self) {
        self.animation.set(Instant::now());
        self.keep_moving();
    }

    /// The bar glides to the progress of now.
    pub fn keep_moving(&self) {
        sys::set_timer(self.hwnd.get(), ANIMATION_TIMER, FRAME);
    }

    /// How far the job is is not known.
    fn sliding(&self) -> bool {
        (self.busy() || self.refreshing.get()) && self.progress.borrow().permille < 0
    }

    /// A frame of the bar.
    fn animate(&self) {
        let permille = self.progress.borrow().permille;
        let shown = self.shown.get();
        let target = if permille >= 0 { permille as f32 / 1000.0 } else { shown };
        let next = shown + (target - shown) * 0.18;
        let there = (target - next).abs() < 0.001;
        self.shown.set(if there { target } else { next });
        if !self.sliding() && there {
            sys::kill_timer(self.hwnd.get(), ANIMATION_TIMER);
        }
        sys::invalidate_f(self.hwnd.get(), self.layout.get().progress);
    }

    fn bar(&self) -> Bar {
        const ROUND: u128 = 1600; // milliseconds
        if self.sliding() {
            let at = self.animation.get().elapsed().as_millis() % ROUND;
            #[allow(clippy::cast_precision_loss)]
            return Bar::Sliding(at as f32 / ROUND as f32);
        }
        Bar::At(self.shown.get())
    }

    fn paint(&self, dc: HDC) {
        let fonts = self.fonts.get();
        let (model, status) = (self.model.borrow(), self.status.borrow());
        let rows = model.rows();
        let layout = self.layout.get();
        let scene = Scene {
            model: &model,
            rows: &rows,
            layout: &layout,
            status: (status.0, &status.1),
            bar: self.bar(),
            failed: self.failed.get().filter(|_| !self.busy()),
        };
        let draw = |c: &mut d2d::Canvas<'_>| {
            c.clear(theme::base());
            self.menu.paint(c);
            paint::cards(c, &scene);
        };
        d2d::paint(
            dc,
            sys::client_rect(self.hwnd.get()),
            &fonts,
            |c| {
                c.collect_cut(self.tips.cut());
                draw(c);
            },
            None,
        );
    }

    /// Enables what is possible now.
    pub fn update_controls(&self) {
        let states = SWITCHED.map(|id| (id, self.can(id)));
        for (id, on) in states {
            sys::enable_control(self.hwnd.get(), self.child(id), on);
        }
    }

    /// The plan is another one: the buttons' texts and looks, the cards.
    pub fn show_plan(&self) {
        sys::set_window_text(self.child(ids::INSTALL), &self.label(ids::INSTALL));
        for id in [ids::INSTALL, ids::LAUNCH] {
            sys::invalidate(self.child(id));
        }
        sys::invalidate(self.hwnd.get());
    }

    /// What the source offers, compared with what is installed, as the status line.
    pub fn status_from_plan(&self) {
        let (level, text) = self.model.borrow().status();
        self.set_status(level, text);
    }

    /// The source's button after another choice.
    pub fn show_source(&self) {
        sys::set_window_text(self.child(ids::SOURCE_MENU), &self.label(ids::SOURCE_MENU));
    }

    /// The palette may have changed: the title bar and backdrop, the menus (their background brush) and
    /// every surface are redone.
    pub fn apply_theme(&self) {
        d2d::apply_backdrop(self.hwnd.get());
        self.build_menus();
        self.lay_out();
        self.apps.relayout();
        sys::redraw_all(self.hwnd.get());
    }

    /// Everything that shows text is made again; the layout follows (labels change width).
    pub fn apply_language(&self) {
        self.build_menus();
        self.apps.relayout();
        self.log.relayout();
        for id in BUTTONS {
            sys::set_window_text(self.child(id), &self.label(id));
        }
        if self.busy() {
            // Its next progress is in the new language.
        } else if self.refreshing.get() {
            self.set_status(Level::Info, text::get(IDS_STATUS_READING));
        } else {
            self.status_from_plan();
        }
        self.fit_content();
        sys::redraw_all(self.hwnd.get());
        self.access.children_changed(0);
    }

    /// Windows' consent for WSA's microphone and camera: Android shows its own permission as allowed
    /// while Windows blocks the device. Said once while blocked, again after it was allowed in between;
    /// the host's change notice comes with every change of the consent.
    fn log_blocked_devices(&self) {
        let devices = [
            (Device::Microphone, IDS_LOG_MIC_BLOCKED),
            (Device::Camera, IDS_LOG_CAMERA_BLOCKED),
        ];
        let now = devices.map(|(device, _)| blocked(self.platform.system().device_access(device)));
        let before = self.device_blocked.replace(now);
        for (i, (_, text)) in devices.into_iter().enumerate() {
            if now[i] && !before[i] {
                self.log(Level::Warning, text::get(text));
            }
        }
    }

    /// The background host's state, on its notice and as the window comes to the front
    /// (`UpdateBluetoothRunning`).
    pub fn update_host_state(&self) {
        self.log_blocked_devices();
        let (sys, store) = (self.platform.system(), self.store());
        let running = sys.host().running() && host::bluetooth_enabled(store);
        let connected = running && self.platform.bluetooth_connected();
        let release = wsa_win::release::host_verdict_in(store);
        // Google Play registration: Google's answer at the last refresh, or registered from this PC, for
        // the ID Android handed over last; and - after the button started Android - whether the host has
        // the ID now and opened Google's page.
        let google = google_play::read(store, google_play::unix_ms_now());
        let mut waiting = self.model.borrow().google_waiting;
        if waiting && store.read_dword(ID_KNOWN_SETTING, 0) != 0 {
            waiting = false;
            self.set_status(Level::Info, text::get(IDS_STATUS_REGISTER));
        }
        self.restart_for_root_mode();

        let toggled = {
            let mut m = self.model.borrow_mut();
            let mut bluetooth = m.bluetooth;
            (bluetooth.running, bluetooth.connected) = (running, connected);
            if (bluetooth, release, google, waiting) == (m.bluetooth, m.release, m.google, m.google_waiting) {
                return;
            }
            let toggled = running != m.bluetooth.running;
            (m.bluetooth, m.release, m.google, m.google_waiting) = (bluetooth, release, google, waiting);
            toggled
        };
        self.update_controls();
        sys::invalidate(self.child(ids::BT_TOGGLE));
        if toggled {
            self.button_state_changed(ids::BT_TOGGLE);
        }
        self.access.children_changed(0); // the rows of "This PC" (Bluetooth's among them)
        sys::invalidate_f(self.hwnd.get(), self.layout.get().system_card);
    }

    /// Magisk or KernelSU-Next mode changed here: Android takes it at its next start, so once Android
    /// confirms it has the new state of both, it restarts and opens again. A release without
    /// KernelSU-Next never has it on.
    fn restart_for_root_mode(&self) {
        let Some(mode) = self.root_mode_restart.get() else {
            return;
        };
        let store = self.store();
        let wanted = |mode| host::elevation_enabled(store) && host::mode_enabled(store, mode);
        let settled = |mode| host::mode_in_android(store, mode) == Some(wanted(mode));
        let offered = {
            let m = self.model.borrow();
            m.system.as_ref().is_some_and(|s| s.kernelsu.is_some())
        };
        let kernelsu = if offered {
            settled(KERNELSU)
        } else {
            host::mode_in_android(store, KERNELSU) != Some(true)
        };
        if self.busy() || !settled(MAGISK) || !kernelsu {
            return;
        }
        self.root_mode_restart.set(None);
        self.relaunch_after_stop.set(true);
        let why = if mode == KERNELSU {
            IDS_LOG_KERNELSU_RESTART
        } else {
            IDS_LOG_MAGISK_RESTART
        };
        self.log(Level::Info, text::get(why));
        self.stop_wsa();
    }

    pub fn announce(&self, level: Level, text: &str) {
        let speech = match level {
            Level::Error | Level::Warning => Speech::Important,
            Level::Info | Level::Success => Speech::Polite,
        };
        self.access.announce(text, speech);
    }
}

// ---------------------------------------------------------------------------------------------
// The layout and the window's place
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// What decides the layout now.
    pub fn content(&self) -> Content {
        let f = self.fonts.get();
        let buttons = COLUMNS.map(|id| self.label(id));
        let labels = [IDS_LABEL_SOURCE, IDS_LABEL_FOLDER, IDS_LABEL_DOWNLOAD].map(text::get);
        let model = self.model.borrow();
        let rows = model.rows();
        Content {
            components: model.manifest.as_ref().map_or(0, |m| m.components.len()),
            rows: rows.len(),
            google_row: rows.iter().position(|r| r.label == IDS_SYS_GOOGLE),
            update: !model.app_update.is_empty(),
            apps_open: self.apps.is_open(),
            log: self.log_visible.get(),
            bar_end: self.menu.bounds().right,
            button_width: layout::button_width(&f, &buttons),
            label_width: layout::label_width(&f, &labels),
            register_width: layout::register_width(&f, &text::get(IDS_BTN_REGISTER)),
        }
    }

    /// Places everything (`Layout`).
    pub fn lay_out(&self) {
        if self.log.hwnd().is_invalid() {
            return; // the window is being made
        }
        let hwnd = self.hwnd.get();
        let f = self.fonts.get();
        self.menu.layout(f.f(6.0), f.f(4.0), f.f(ids::BAR_H));
        let client = sys::client_rect(hwnd);
        let content = self.content();
        let l = Layout::of(&f, (client.width(), client.height()), &content);
        self.layout.set(l);
        let buttons = [
            (ids::SUPPORT, l.support),
            (ids::UPDATE_APP, l.update),
            (ids::APPS, l.apps_button),
            (ids::SOURCE_MENU, l.source),
            (ids::CHANGE_FOLDER, l.change),
            (ids::BT_TOGGLE, l.bluetooth),
            (ids::INSTALL, l.install),
            (ids::LAUNCH, l.launch),
            (ids::CANCEL, l.cancel),
            (ids::EXPAND, l.expander),
            (ids::REGISTER, l.register.unwrap_or_default()),
        ];
        for (id, r) in buttons {
            sys::place(self.child(id), pixels(r));
        }
        if content.log {
            sys::place(self.log.hwnd(), pixels(l.log));
        }
        self.show_child(self.child(ids::UPDATE_APP), content.update);
        self.show_child(self.child(ids::REGISTER), l.register.is_some());
        if content.apps_open {
            self.apps.place(l.apps);
        }
        sys::invalidate(hwnd);
    }

    /// Shows or hides a child window. The keyboard does not stay on a hidden one, where it would be
    /// dead: it goes to the window, from where Tab goes on.
    fn show_child(&self, child: HWND, visible: bool) {
        let focused = sys::has_focus(child);
        sys::show(child, visible);
        if focused && !visible {
            sys::set_focus(self.hwnd.get());
        }
    }

    /// The smallest size of the window, frame included.
    fn smallest_window(&self) -> (i32, i32) {
        let f = self.fonts.get();
        let (width, height) = layout::smallest(&f, &self.content());
        sys::window_size(width, height, WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), f.dpi())
    }

    /// Lays out again after what it shows grew: a window smaller than it needs now grows with it.
    pub fn fit_content(&self) {
        let hwnd = self.hwnd.get();
        self.lay_out();
        if self.sized_by_windows() {
            return;
        }
        let now = sys::window_rect(hwnd);
        let smallest = self.smallest_window();
        let place = layout::at_least(now, smallest, sys::work_area_of(now));
        if place != now {
            sys::place(hwnd, place);
            self.lay_out();
        }
    }

    /// Maximized, minimized or snapped.
    fn sized_by_windows(&self) -> bool {
        let hwnd = self.hwnd.get();
        crate::sys::is_maximized(hwnd) || sys::is_minimized(hwnd)
    }

    /// The log opens or closes, and the window grows or shrinks with it (like "More details" in the
    /// copy dialog).
    pub fn set_log_visible(&self, visible: bool) {
        if visible == self.log_visible.get() {
            return;
        }
        let hwnd = self.hwnd.get();
        self.log_visible.set(visible);
        if !self.forget_settings.get() {
            let _ = self.store().write_dword("LogVisible", u32::from(visible));
        }
        if visible {
            self.unread.set(0);
        }
        if !visible && sys::has_focus(self.log.hwnd()) {
            sys::set_focus(self.child(ids::EXPAND));
        }
        sys::show(self.log.hwnd(), visible);
        self.button_state_changed(ids::EXPAND);
        let grown = self.log_growth.take();
        if !self.sized_by_windows() {
            let dpi = self.fonts.get().dpi();
            #[allow(clippy::cast_possible_truncation)]
            let full = mul_div(ids::LOG_H as i32, dpi.cast_signed(), 96);
            // It closes by what it grew: at the foot of a screen that may have been less.
            let delta = match grown {
                _ if visible => full,
                Some((pixels, then)) => -mul_div(pixels, dpi.cast_signed(), then.cast_signed()),
                None => -full,
            };
            let before = sys::window_rect(hwnd);
            let work = sys::monitor_of_window(hwnd).1;
            sys::place(hwnd, layout::taller(before, delta, work));
            if visible {
                let grown = sys::window_rect(hwnd).height() - before.height();
                self.log_growth.set(Some((grown.max(0), dpi)));
            }
        }
        self.lay_out();
        sys::invalidate(self.child(ids::EXPAND));
    }

    /// Where the window was the last time, if that screen is still there.
    fn restore_placement(&self, show: SHOW_WINDOW_CMD) {
        let hwnd = self.hwnd.get();
        let dpi = sys::dpi(hwnd);
        let (width, height) = layout::first_size(&self.content(), dpi);
        let (width, height) = sys::window_size(width, height, WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), dpi);
        let first = RectI::new(0, 0, width, height).centred_in(&sys::monitor_of_window(hwnd).1);
        let saved = SavedPlace::parse(&self.store().read("WindowRect", ""));
        let place = saved.map_or(first, |s| s.restore(sys::work_area_of(s.window)));
        sys::place(hwnd, place);
        self.lay_out();
        crate::sys::show_window(hwnd, show);
        sys::update(hwnd);
    }

    /// A screen unplugged or plugged in, its resolution or the taskbar changed: a window no longer
    /// wholly on its screen is centred on it (maximized and minimized ones Windows places itself).
    fn keep_on_screen(&self) {
        let hwnd = self.hwnd.get();
        if self.sized_by_windows() {
            return;
        }
        let now = sys::window_rect(hwnd);
        let work = sys::work_area_of(now);
        if !now.inside(&work) {
            sys::place(hwnd, now.centred_in(&work));
        }
    }

    /// From work-area to screen coordinates on the window's screen.
    fn work_offset(&self) -> (i32, i32) {
        let (monitor, work) = sys::monitor_of_window(self.hwnd.get());
        (work.left - monitor.left, work.top - monitor.top)
    }

    /// The panel stands beside the cards: opening it widens the window by the panel's width, closing it
    /// narrows the window back. A maximized window changes the place it goes back to instead, a snapped
    /// one keeps its size: the cards make room.
    fn fit_apps(&self, open: bool) {
        let hwnd = self.hwnd.get();
        if sys::is_minimized(hwnd) {
            return;
        }
        let zoomed = crate::sys::is_maximized(hwnd);
        let (dx, dy) = self.work_offset();
        let now = if zoomed {
            crate::sys::normal_place(hwnd).map(|r| r.offset(dx, dy))
        } else {
            Some(sys::window_rect(hwnd))
        };
        let Some(now) = now else { return self.lay_out() };
        let apply = |r: RectI| {
            if zoomed {
                crate::sys::set_normal_place(hwnd, r.offset(-dx, -dy));
            } else {
                sys::place(hwnd, r);
            }
        };
        if open {
            self.apps_growth.set(None);
            if zoomed || !crate::sys::is_arranged(hwnd) {
                // The frame is as wide maximized.
                let frame = sys::window_rect(hwnd).width() - sys::client_rect(hwnd).width();
                let mut growth = AppsGrowth::open(&self.fonts.get(), now, frame, sys::work_area_of(now));
                apply(growth.with);
                if !zoomed {
                    growth.with = sys::window_rect(hwnd); // where Windows put it
                }
                self.apps_growth.set(Some(growth));
            }
        } else if let Some(growth) = self.apps_growth.take() {
            let before = growth.close(now, self.panel_share(&growth, zoomed));
            if before != now {
                apply(before);
            }
        }
        self.lay_out();
    }

    /// What the window loses with the panel when it was resized since the panel opened: what the panel
    /// takes, or (maximized, where that says nothing about the normal size) what it grew by.
    fn panel_share(&self, growth: &AppsGrowth, zoomed: bool) -> i32 {
        if zoomed {
            growth.width()
        } else {
            self.layout.get().apps_width
        }
    }

    pub fn save_placement(&self) {
        let hwnd = self.hwnd.get();
        let (dx, dy) = self.work_offset();
        let Some(mut window) = crate::sys::normal_place(hwnd).map(|r| r.offset(dx, dy)) else {
            return;
        };
        // The next start opens without the apps panel: where the window was before it grew for it.
        if let Some(growth) = self.apps_growth.get().filter(|_| self.apps.is_open()) {
            window = growth.close(window, self.panel_share(&growth, crate::sys::is_maximized(hwnd)));
        }
        let place = SavedPlace {
            window,
            screen: Some(sys::work_area_of(window)),
        };
        let _ = self.store().write("WindowRect", &place.to_string());
    }
}

/// A child window's place: its position and its size, rounded each.
fn pixels(r: RectF) -> RectI {
    let (left, top) = (lround(r.left), lround(r.top));
    RectI::new(left, top, left + lround(r.width()), top + lround(r.height()))
}
