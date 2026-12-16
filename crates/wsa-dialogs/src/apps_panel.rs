// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The apps panel of the main window: port of `legacy/src/gui/AppsPanel.{h,cpp}`. A card beside the
//! others, at the window's right (the window grows for it), lists the Android apps: the ones the
//! user installed (green) apart from those that came with Android (blue). Launch, uninstall, clear
//! data, the app's Google Play page, a desktop shortcut, the package name; Android apps dropped on the
//! panel (or chosen from its drop area) install.
//!
//! The list needs no running Android: WSA's Start menu entries name every app with a launcher entry,
//! and the icons are WSA's own (`LocalState\<package>.png`). Which apps the user installed is asked
//! from an Android that runs, never started for the panel, and kept, so a look without Android shows
//! the same split. Typing filters the list; Enter launches, Delete uninstalls, Esc clears the filter
//! or closes the panel.
//!
//! `state` holds what is shown and where (no window, unit-tested), `paint` draws it, `system` asks
//! Windows and Android ([`AppsSystem`]; tests and previews put made-up apps there with
//! [`AppsPanel::with_system`]); this module is the window.
//!
//! No borrow of the state is alive while a hook, a dialog, the focus or a screen reader is called.

mod paint;
mod state;
mod system;
#[cfg(test)]
mod tests;

pub use crate::icons::IconSource;
pub use system::AppsSystem;

use self::state::{ACC_CLOSE, ACC_DROP, ACC_LIST, ACC_REFRESH, ACC_SEARCH, Hit, ICON, ROW_H, State};
use self::system::{Loaded, read_apps};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_MENU, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_UP, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DLGC_WANTARROWS, DLGC_WANTCHARS, DLGC_WANTMESSAGE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CONTEXTMENU, WM_CREATE,
    WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_GETDLGCODE, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT, WM_SETFOCUS, WM_SIZE, WS_CHILD,
    WS_CLIPSIBLINGS, WS_TABSTOP,
};
use wsa_core::{Level, Result};
use wsa_gui::access::{Action, Content, Element, Speech};
use wsa_gui::d2d::{Fonts, SharedFonts};
use wsa_gui::geom::RectI;
use wsa_gui::scroll::wheel_step;
use wsa_gui::tooltip::Tooltip;
use wsa_gui::win::{Class, ClassLook, Create, Handler, Msg};
use wsa_gui::work::{Inbox, Worker};
use wsa_gui::{d2d, dialogs, gdi, sys, text, uia};
use wsa_lang::ids::{
    IDS_APPS_CLEAR_HEADING, IDS_APPS_CLEAR_OK, IDS_APPS_CLEAR_TEXT, IDS_APPS_CLEARING, IDS_APPS_NO_MATCH,
    IDS_APPS_TITLE, IDS_APPS_UNINSTALL_HEADING, IDS_APPS_UNINSTALL_OK, IDS_APPS_UNINSTALL_TEXT, IDS_APPS_UNINSTALLING,
    IDS_LOG_APP_CLEAR_FAILED, IDS_LOG_APP_CLEARED, IDS_LOG_APP_COPIED, IDS_LOG_APP_LAUNCH, IDS_LOG_APP_SHORTCUT,
    IDS_LOG_APP_UNINSTALL_FAILED, IDS_LOG_APP_UNINSTALLED, IDS_LOG_LAUNCH_APP_DEFAULT, IDS_LOG_LAUNCH_APP_SET,
};
use wsa_win::com::ComApartment;

/// The workers' results wait in the panel's inbox.
const WM_WORK: u32 = WM_APP + 40;
/// `WM_KEYDOWN`: the key was down already (it repeats).
const KEY_REPEATS: isize = 1 << 30;

/// What the window's menus and the panel's buttons do with the selected app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    Launch,
    Uninstall,
    ClearData,
    Store,
    Shortcut,
    CopyName,
    /// The Launch button opens the app from now on (#150), or again the default if it did.
    ForLaunch,
    Refresh,
}

/// What the panel asks of the window. Called on the window's thread, with no borrow of the panel alive:
/// a hook may call any method of the panel.
#[allow(missing_debug_implementations)]
pub struct Hooks {
    /// Into the window's log and status line.
    #[allow(clippy::type_complexity)]
    pub log: Box<dyn Fn(Level, &str)>,
    /// The window's "Install Android app" dialog.
    pub pick: Box<dyn Fn()>,
    /// Files dropped on the panel install as on the window.
    pub dropped: Box<dyn Fn(Vec<PathBuf>)>,
    /// The window's context menu for the selected app, at this screen point.
    pub menu: Box<dyn Fn(i32, i32)>,
    /// The panel opened or closed.
    pub toggled: Box<dyn Fn(bool)>,
}

/// What a worker hands over.
enum Event {
    Loaded(Loaded),
    Managed(Managed),
}

/// An uninstallation or a data clearing that ended.
struct Managed {
    package: String,
    label: String,
    uninstall: bool,
    /// The package manager's message, or the error.
    result: Result<String, String>,
}

/// The panel. The main window keeps it; its own window goes with the parent's.
#[allow(missing_debug_implementations)]
pub struct AppsPanel {
    fonts: SharedFonts,
    hooks: Hooks,
    system: Arc<dyn AppsSystem>,
    hwnd: Cell<HWND>,
    open: Cell<bool>,
    /// The size of the icons read last, pixels.
    icon_px: Cell<i32>,
    /// `WM_MOUSELEAVE` was asked for.
    tracking: Cell<bool>,
    /// The first half of a character `WM_CHAR` brings in two.
    half_char: Cell<Option<u16>>,
    state: RefCell<State>,
    /// Package names and labels cut short.
    tips: Tooltip,
    access: uia::Window,
    inbox: Inbox<Event>,
    loader: RefCell<Option<Worker>>,
    manager: RefCell<Option<Worker>>,
}

impl AppsPanel {
    #[must_use]
    pub fn new(fonts: SharedFonts, hooks: Hooks) -> Rc<Self> {
        Self::with_system(fonts, hooks, Arc::new(system::Windows::new()))
    }

    /// A panel over another [`AppsSystem`] than this PC (tests, previews).
    #[must_use]
    pub fn with_system(fonts: SharedFonts, hooks: Hooks, system: Arc<dyn AppsSystem>) -> Rc<Self> {
        Rc::new(Self {
            tips: Tooltip::new(&fonts),
            fonts,
            hooks,
            system,
            hwnd: Cell::default(),
            open: Cell::new(false),
            icon_px: Cell::new(0),
            tracking: Cell::new(false),
            half_char: Cell::new(None),
            state: RefCell::default(),
            access: uia::Window::new(),
            inbox: Inbox::new(WM_WORK),
            loader: RefCell::new(None),
            manager: RefCell::new(None),
        })
    }

    /// The child window, hidden until [`open`](Self::open).
    pub fn create(self: &Rc<Self>, parent: HWND, id: i32) -> Result<HWND> {
        let class = Class::<Self>::register("WSARust.AppsPanel", ClassLook::default())?;
        let with = Create {
            title: &text::get(IDS_APPS_TITLE),
            style: WS_CHILD | WS_CLIPSIBLINGS | WS_TABSTOP,
            parent: Some(parent),
            id,
            ..Default::default()
        };
        Ok(class.create(self, &with)?)
    }

    /// Invalid before [`create`](Self::create) and once the window is gone.
    #[must_use]
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// Shows it (and reads the apps) or hides it.
    pub fn open(self: &Rc<Self>, open: bool) {
        let hwnd = self.hwnd.get();
        if hwnd.is_invalid() || open == self.open.get() {
            return;
        }
        self.open.set(open);
        sys::show(hwnd, open);
        if open {
            sys::set_focus(hwnd); // typing filters at once
            self.reload();
        }
        (self.hooks.toggled)(open); // the window makes room and places the panel (place)
    }

    /// Where it stands in the parent while open.
    pub fn place(&self, area: RectI) {
        if self.open.get() {
            sys::place_on_top(self.hwnd.get(), area);
        }
    }

    /// Reads the apps again (Android started, an app installed).
    pub fn reload(self: &Rc<Self>) {
        if self.hwnd.get().is_invalid() {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.loading {
                state.reload_pending = true; // the running load may have started before the change
                return;
            }
        }
        self.load();
    }

    /// DPI, language or theme changed.
    pub fn relayout(&self) {
        let hwnd = self.hwnd.get();
        if hwnd.is_invalid() {
            return;
        }
        self.layout();
        sys::set_window_text(hwnd, &text::get(IDS_APPS_TITLE));
        // The icons are scaled for the new DPI, also those a running load reads for the old one.
        let reload = {
            let mut state = self.state.borrow_mut();
            let stale = self.icon_px.get() != self.fonts.get().s(ICON);
            state.reload_pending |= stale && state.loading;
            stale && state.loaded && !state.loading
        };
        if reload {
            self.load();
        }
        sys::invalidate(hwnd);
    }

    /// Whether `action` is possible for the selected app.
    #[must_use]
    pub fn can(&self, action: AppAction) -> bool {
        self.state.borrow().can(action)
    }

    /// Does it, when it is possible. Uninstalling and clearing data ask first (a modal dialog).
    pub fn run(self: &Rc<Self>, action: AppAction) {
        if !self.can(action) {
            return;
        }
        if action == AppAction::Refresh {
            return self.reload();
        }
        let Some((package, label, shortcut)) = self.selected() else {
            return;
        };
        let log = |level, text: String| (self.hooks.log)(level, &text);
        match action {
            AppAction::Launch => {
                log(Level::Info, text::format(IDS_LOG_APP_LAUNCH, &[&label]));
                if let Err(e) = self.system.launch(&package) {
                    log(Level::Error, text::render(&e));
                }
            }
            AppAction::Uninstall | AppAction::ClearData => {
                self.manage(action == AppAction::Uninstall, package, label);
            }
            AppAction::Store => self.system.open_store(&package),
            AppAction::Shortcut => match self.system.desktop_shortcut(&shortcut, &package) {
                Ok(()) => log(Level::Success, text::format(IDS_LOG_APP_SHORTCUT, &[&label])),
                Err(e) => log(Level::Error, text::render(&e)),
            },
            AppAction::CopyName => {
                if sys::copy_to_clipboard(self.hwnd.get(), &package) {
                    log(Level::Info, text::format(IDS_LOG_APP_COPIED, &[&package]));
                }
            }
            AppAction::ForLaunch => {
                if self.system.launch_button_app() == package {
                    self.system.set_launch_button_app("");
                    log(Level::Success, text::get(IDS_LOG_LAUNCH_APP_DEFAULT));
                } else if self.system.set_launch_button_app(&package) {
                    log(Level::Success, text::format(IDS_LOG_LAUNCH_APP_SET, &[&label]));
                }
            }
            AppAction::Refresh => {} // above
        }
    }

    /// The Launch button opens the selected app.
    #[must_use]
    pub fn selected_is_launch_button_app(&self) -> bool {
        self.selected()
            .is_some_and(|(package, ..)| package == self.system.launch_button_app())
    }

    /// The selected app's package, label and shortcut.
    fn selected(&self) -> Option<(String, String, PathBuf)> {
        let state = self.state.borrow();
        let app = state.selected_app()?;
        Some((app.package.clone(), app.label.clone(), app.shortcut.clone()))
    }

    // -----------------------------------------------------------------------------------------
    // The apps
    // -----------------------------------------------------------------------------------------

    fn load(&self) {
        {
            let mut state = self.state.borrow_mut();
            (state.loading, state.reload_pending) = (true, false);
        }
        let px = self.fonts.get().s(ICON);
        self.icon_px.set(px);
        if let Some(before) = self.loader.take() {
            before.join(); // its result arrived already: it is ending
        }
        let (system, out) = (Arc::clone(&self.system), self.inbox.outbox());
        let worker = Worker::spawn("apps", move |stop| {
            let _com = ComApartment::mta();
            if let Some(loaded) = read_apps(&*system, px, stop) {
                out.post(Event::Loaded(loaded));
            }
        });
        if worker.is_none() {
            self.state.borrow_mut().loading = false;
        }
        self.loader.replace(worker);
        sys::invalidate(self.hwnd.get());
    }

    fn on_loaded(&self, loaded: Loaded) {
        let size = self.size();
        let again = {
            let mut state = self.state.borrow_mut();
            state.loading = false;
            state.apply(&self.fonts.get(), loaded, size);
            state.reload_pending
        };
        self.rows_changed();
        if again {
            self.load();
        }
    }

    /// The client area.
    fn size(&self) -> (f32, f32) {
        let client = sys::client_rect(self.hwnd.get()).to_f();
        (client.right, client.bottom)
    }

    /// The parts and the rows for the size and the fonts now.
    fn layout(&self) {
        let (f, (width, height)) = (self.fonts.get(), self.size());
        {
            let mut state = self.state.borrow_mut();
            state.layout(&f, width, height);
            state.build_rows(&f);
        }
        self.rows_changed();
    }

    fn rows_changed(&self) {
        sys::invalidate(self.hwnd.get());
        self.access.children_changed(ACC_LIST);
    }

    /// Changes the selection with `change` (true when another app is selected then).
    fn select(&self, change: impl FnOnce(&mut State, &Fonts) -> bool) {
        let changed = change(&mut self.state.borrow_mut(), &self.fonts.get());
        sys::invalidate(self.hwnd.get());
        if changed {
            self.say_selection();
        }
    }

    /// Screen readers hear which app is selected now.
    fn say_selection(&self) {
        if !uia::clients_listening() {
            return;
        }
        let id = self.state.borrow().selected_id();
        if let Some(id) = id {
            self.access.selected(id);
        }
        self.access.focus_changed(); // nothing selected: the focus is on the search field
    }

    /// Changes the filter with `change`; nothing when that is false.
    fn filter(&self, change: impl FnOnce(&mut State) -> bool) {
        let no_match = {
            let mut state = self.state.borrow_mut();
            if !change(&mut state) {
                return;
            }
            state.filter_changed(&self.fonts.get());
            (state.selected.is_none() && state.loaded && !state.filter.is_empty())
                .then(|| text::format(IDS_APPS_NO_MATCH, &[&state.filter]))
        };
        self.rows_changed();
        self.say_selection();
        if let Some(text) = no_match {
            self.access.announce(&text, Speech::Polite);
        }
    }

    /// Uninstalling an app or clearing its data, after a question, on a worker: Android is started for
    /// it when it does not run, as for "WSA-Rust.exe uninstall-apk".
    fn manage(&self, uninstall: bool, package: String, label: String) {
        let (heading, message, ok, busy) = if uninstall {
            (
                IDS_APPS_UNINSTALL_HEADING,
                IDS_APPS_UNINSTALL_TEXT,
                IDS_APPS_UNINSTALL_OK,
                IDS_APPS_UNINSTALLING,
            )
        } else {
            (
                IDS_APPS_CLEAR_HEADING,
                IDS_APPS_CLEAR_TEXT,
                IDS_APPS_CLEAR_OK,
                IDS_APPS_CLEARING,
            )
        };
        let yes = dialogs::confirm(
            sys::root(self.hwnd.get()),
            &text::format(heading, &[&label]),
            &text::format(message, &[&package]),
            &text::get(ok),
            true,
        );
        // The question ran a message loop: the panel may be gone, or at work already.
        if !yes || self.hwnd.get().is_invalid() || self.state.borrow().managing {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.managing = true;
            for app in state.apps.iter_mut().filter(|a| a.package == package) {
                app.busy = text::get(busy);
            }
        }
        self.rows_changed();
        if let Some(before) = self.manager.take() {
            before.join(); // it reported already
        }
        let (system, out) = (Arc::clone(&self.system), self.inbox.outbox());
        let mut done = Managed {
            package: package.clone(),
            label: label.clone(),
            uninstall,
            result: Err(String::new()),
        };
        let worker = Worker::spawn("app", move |stop| {
            let _com = ComApartment::mta();
            done.result = if uninstall {
                system.uninstall(&done.package, stop)
            } else {
                system.clear_data(&done.package, stop)
            };
            out.post(Event::Managed(done));
        });
        if worker.is_none() {
            self.inbox.outbox().post(Event::Managed(Managed {
                package,
                label,
                uninstall,
                result: Err(text::error(&wsa_win::Error::last("CreateThread"))),
            }));
        }
        self.manager.replace(worker);
    }

    fn on_managed(self: &Rc<Self>, done: Managed) {
        if let Some(worker) = self.manager.take() {
            worker.join(); // it posted this as its last step
        }
        {
            let mut state = self.state.borrow_mut();
            state.managing = false;
            for app in state.apps.iter_mut().filter(|a| a.package == done.package) {
                app.busy.clear();
            }
        }
        self.rows_changed();
        match &done.result {
            Ok(_) => {
                let id = if done.uninstall {
                    IDS_LOG_APP_UNINSTALLED
                } else {
                    IDS_LOG_APP_CLEARED
                };
                (self.hooks.log)(Level::Success, &text::format(id, &[&done.label]));
            }
            Err(why) => {
                let id = if done.uninstall {
                    IDS_LOG_APP_UNINSTALL_FAILED
                } else {
                    IDS_LOG_APP_CLEAR_FAILED
                };
                (self.hooks.log)(Level::Error, &text::format(id, &[&done.label, why]));
            }
        }
        if done.result.is_ok() && done.uninstall {
            self.reload();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Input
    // -----------------------------------------------------------------------------------------

    /// `WM_KEYDOWN`; false for a key that is not the panel's.
    fn key(self: &Rc<Self>, key: VIRTUAL_KEY, repeats: bool) -> bool {
        let (page, count) = {
            let state = self.state.borrow();
            let page = (state.scroll.view / self.fonts.get().f(ROW_H)) as isize - 1;
            (page.max(1), state.rows.len() as isize)
        };
        let steps = match key {
            VK_UP => -1,
            VK_DOWN => 1,
            VK_PRIOR => -page,
            VK_NEXT => page,
            VK_HOME => -count,
            VK_END => count,
            // Not while held down: the key that opened the panel or answered a question would start
            // the first app, or the same one again and again.
            VK_RETURN | VK_DELETE | VK_ESCAPE if repeats => return true,
            VK_RETURN => {
                self.run(AppAction::Launch);
                return true;
            }
            VK_DELETE => {
                self.run(AppAction::Uninstall);
                return true;
            }
            VK_ESCAPE => {
                if self.state.borrow().filter.is_empty() {
                    self.open(false);
                } else {
                    self.filter(|state| {
                        state.filter.clear();
                        true
                    });
                }
                return true;
            }
            VK_BACK => {
                self.filter(|state| state.filter.pop().is_some());
                return true;
            }
            // Not AltGr+V, which types a character on some keyboards.
            VK_V if sys::key_down(VK_CONTROL) && !sys::key_down(VK_MENU) => {
                let pasted = sys::clipboard_text(self.hwnd.get()).unwrap_or_default();
                let line = pasted.split(['\r', '\n']).next().unwrap_or_default();
                self.filter(|state| state.add_to_filter(line));
                return true;
            }
            _ => return false,
        };
        if steps != 0 {
            self.select(|state, f| state.step(f, steps));
        }
        true
    }

    /// `WM_CHAR`: one UTF-16 unit.
    fn char_typed(&self, unit: u16) {
        let typed = match (self.half_char.take(), unit) {
            (_, 0xD800..=0xDBFF) => {
                self.half_char.set(Some(unit));
                return;
            }
            (Some(high), 0xDC00..=0xDFFF) => String::from_utf16(&[high, unit]),
            _ => String::from_utf16(&[unit]),
        };
        if let Ok(text) = typed {
            self.filter(|state| state.add_to_filter(&text));
        }
    }

    fn mouse_move(&self, at: (i32, i32)) {
        if !self.tracking.get() {
            self.tracking.set(sys::track_mouse(self.hwnd.get(), false));
        }
        let f = self.fonts.get();
        let dirty = {
            let mut state = self.state.borrow_mut();
            let list = state.list_rect();
            let beside = (list.top..list.bottom).contains(&at.1);
            let mut dirty = (state.scroll.dragging || beside) && state.scroll.mouse_move(at, list, &f);
            if !state.scroll.dragging && !beside {
                dirty |= std::mem::take(&mut state.scroll.hot);
            }
            let hit = if state.scroll.dragging || state.scroll.hot {
                Hit::None
            } else {
                state.hit_test(&f, at)
            };
            dirty | (std::mem::replace(&mut state.hot, hit) != hit)
        };
        if dirty {
            sys::invalidate(self.hwnd.get());
        }
    }

    fn mouse_down(self: &Rc<Self>, at: (i32, i32), double: bool) {
        let (hwnd, f) = (self.hwnd.get(), self.fonts.get());
        sys::set_focus(hwnd);
        let on_bar = {
            let mut state = self.state.borrow_mut();
            let list = state.list_rect();
            (list.top..list.bottom).contains(&at.1) && state.scroll.mouse_down(at, list, &f)
        };
        if on_bar {
            sys::capture(hwnd);
            return sys::invalidate(hwnd);
        }
        let hit = self.state.borrow().hit_test(&f, at);
        if let Some(row) = hit.row() {
            let whole = matches!(hit, Hit::Row(_));
            self.select(|state, f| state.select(f, row, whole));
        }
        match hit {
            Hit::Refresh => self.run(AppAction::Refresh),
            Hit::Close => self.open(false),
            Hit::Drop => (self.hooks.pick)(),
            // The second click of a double one on the button is not another launch.
            Hit::Launch(_) if !double => self.run(AppAction::Launch),
            Hit::Row(_) if double => self.run(AppAction::Launch),
            Hit::Uninstall(_) => self.run(AppAction::Uninstall),
            Hit::More(row) => self.menu_at_row(row),
            Hit::None | Hit::Search | Hit::Row(_) | Hit::Launch(_) => {}
        }
    }

    /// The app's menu at its "More" button.
    fn menu_at_row(&self, row: usize) {
        let at = self.state.borrow().menu_point(&self.fonts.get(), row);
        if let Some(at) = at {
            let (x, y) = sys::to_screen(self.hwnd.get(), at);
            (self.hooks.menu)(x, y);
        }
    }

    fn show_menu(&self, row: usize) {
        self.select(|state, f| state.select(f, row, true));
        self.menu_at_row(row);
    }

    fn context_menu(&self, point: Option<(i32, i32)>) {
        let Some(point) = point else {
            // The keyboard: at the selected app's "More" button.
            let row = self.state.borrow().selected;
            if let Some(row) = row {
                self.show_menu(row);
            }
            return;
        };
        let at = sys::to_client(self.hwnd.get(), point);
        let row = self.state.borrow().hit_test(&self.fonts.get(), at).row();
        if let Some(row) = row {
            self.select(|state, f| state.select(f, row, false));
            (self.hooks.menu)(point.0, point.1);
        }
    }

    fn wheel(&self, delta: i32, point: (i32, i32)) {
        let (hwnd, f) = (self.hwnd.get(), self.fonts.get());
        let (at, step) = (sys::to_client(hwnd, point), wheel_step(&f, f.f(ROW_H)));
        let moved = {
            let mut state = self.state.borrow_mut();
            let moved = state.scroll.wheel(delta, step);
            if moved {
                state.hot = state.hit_test(&f, at);
            }
            moved
        };
        if moved {
            sys::invalidate(hwnd);
        }
    }

    fn paint(&self, dc: HDC) {
        let (f, client) = (self.fonts.get(), sys::client_rect(self.hwnd.get()));
        let state = self.state.borrow();
        let draw = |c: &mut d2d::Canvas<'_>| paint::draw(c, &state, client.to_f());
        d2d::paint(
            dc,
            client,
            &f,
            |c| {
                c.collect_cut(self.tips.cut());
                draw(c);
            },
            None,
        );
    }

    fn created(self: &Rc<Self>, hwnd: HWND) {
        self.hwnd.set(hwnd);
        let content: Rc<dyn Content> = self.clone();
        self.access.attach(hwnd, Rc::downgrade(&content));
        self.inbox.attach(hwnd);
        // Android apps dropped on the panel install as on the window (which runs elevated: the drop's
        // messages are let through as there).
        sys::accept_files(hwnd);
    }

    /// The window goes: what the workers still bring is dropped, an Android request is cancelled, and
    /// they are joined with the panel.
    fn destroyed(&self) {
        self.access.detach();
        self.inbox.close();
        for worker in [&self.loader, &self.manager] {
            if let Some(worker) = &*worker.borrow() {
                worker.request_stop();
            }
        }
        self.open.set(false);
    }
}

impl Handler for AppsPanel {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        self.tips.handle(msg); // only watches
        if let Some(result) = self.access.handle(msg) {
            return Some(result);
        }
        match msg.id {
            WM_CREATE => self.created(msg.hwnd),
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => gdi::with_paint(msg.hwnd, |dc| self.paint(dc)),
            WM_PRINTCLIENT => self.paint(HDC(msg.wparam as *mut _)),
            WM_SIZE => self.layout(),
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.state.borrow_mut().focused = msg.id == WM_SETFOCUS;
                sys::invalidate(msg.hwnd); // UI Automation asks which element has the focus itself
            }
            WM_GETDLGCODE => {
                // Arrows and typing for the list; Enter, Esc, Delete and Backspace too (the dialog
                // manager of the main window would turn Enter and Esc into its own commands).
                let ours = [VK_RETURN, VK_ESCAPE, VK_DELETE, VK_BACK].map(|key| usize::from(key.0));
                let asked = msg
                    .dialog_code_message()
                    .is_some_and(|(id, key)| id == WM_KEYDOWN && ours.contains(&key));
                let code = DLGC_WANTARROWS | DLGC_WANTCHARS | if asked { DLGC_WANTMESSAGE } else { 0 };
                return Some(code as isize);
            }
            WM_KEYDOWN => {
                let repeats = msg.lparam & KEY_REPEATS != 0;
                if !self.key(VIRTUAL_KEY(msg.wparam as u16), repeats) {
                    return None;
                }
            }
            WM_CHAR => self.char_typed(msg.wparam as u16),
            WM_MOUSEMOVE => self.mouse_move(msg.point()),
            WM_MOUSELEAVE => {
                self.tracking.set(false);
                {
                    let mut state = self.state.borrow_mut();
                    state.hot = Hit::None;
                    state.scroll.hot = false;
                }
                sys::invalidate(msg.hwnd);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => self.mouse_down(msg.point(), msg.id == WM_LBUTTONDBLCLK),
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                let dragged = std::mem::take(&mut self.state.borrow_mut().scroll.dragging);
                if dragged {
                    sys::release_capture(msg.hwnd);
                    sys::invalidate(msg.hwnd);
                }
            }
            WM_MOUSEWHEEL => self.wheel(msg.wheel_delta(), msg.point()),
            WM_CONTEXTMENU => self.context_menu(msg.context_menu()?.1),
            WM_DROPFILES => {
                if let Some(files) = msg.dropped_files() {
                    (self.hooks.dropped)(files);
                }
            }
            WM_WORK => {
                while let Some(event) = self.inbox.next() {
                    match event {
                        Event::Loaded(loaded) => self.on_loaded(loaded),
                        Event::Managed(done) => self.on_managed(done),
                    }
                }
            }
            WM_DESTROY => self.destroyed(),
            WM_NCDESTROY => {
                self.hwnd.set(HWND::default());
                return None;
            }
            _ => return None,
        }
        Some(0)
    }
}

impl Content for AppsPanel {
    fn access_elements(&self, out: &mut Vec<Element>) {
        self.state.borrow().elements(&self.fonts.get(), out);
    }

    fn access_focus(&self) -> i32 {
        self.state.borrow().selected_id().unwrap_or(ACC_SEARCH) // typing filters the list
    }

    fn access_action(self: Rc<Self>, id: i32, action: Action, value: &str) {
        match (id, action) {
            (ACC_REFRESH, Action::Invoke) => return self.run(AppAction::Refresh),
            (ACC_CLOSE, Action::Invoke) => return self.open(false),
            (ACC_DROP, Action::Invoke) => return (self.hooks.pick)(),
            (ACC_SEARCH, Action::SetValue) => {
                return self.filter(|state| {
                    state.filter.clear();
                    state.add_to_filter(value);
                    true
                });
            }
            (ACC_SEARCH, Action::Focus) => return sys::set_focus(self.hwnd.get()),
            _ => {}
        }
        let found = self.state.borrow().row_of_element(id);
        let Some((row, part)) = found else { return };
        if action == Action::ScrollIntoView {
            self.state.borrow_mut().ensure_visible(&self.fonts.get(), row);
            return sys::invalidate(self.hwnd.get());
        }
        if part == 3 && action == Action::Invoke {
            return self.show_menu(row);
        }
        self.select(|state, f| state.select(f, row, true));
        match action {
            Action::Focus => sys::set_focus(self.hwnd.get()), // after: the focus lands on the app
            Action::Invoke if part == 2 => self.run(AppAction::Uninstall),
            Action::Invoke => self.run(AppAction::Launch),
            _ => {}
        }
    }
}
