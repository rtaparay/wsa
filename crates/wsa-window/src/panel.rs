// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The apps panel as the window uses it, so that the tests can put another one in its place: the
//! real one asks the running Android for its apps.
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use wsa_core::Result;
use wsa_dialogs::apps_panel::{AppAction, AppsPanel, Hooks};
use wsa_gui::d2d::SharedFonts;
use wsa_gui::geom::RectI;

/// See [`AppsPanel`].
pub trait Panel {
    fn create(&self, parent: HWND, id: i32) -> Result<HWND>;
    fn hwnd(&self) -> HWND;
    fn is_open(&self) -> bool;
    fn open(&self, open: bool);
    fn place(&self, area: RectI);
    fn reload(&self);
    fn relayout(&self);
    fn can(&self, action: AppAction) -> bool;
    fn run(&self, action: AppAction);
    fn selected_is_launch_button_app(&self) -> bool;
}

/// Makes the window's panel.
pub type MakePanel = fn(SharedFonts, Hooks) -> Box<dyn Panel>;

struct Real(Rc<AppsPanel>);

/// The panel of `wsa-dialogs`.
pub fn apps_panel(fonts: SharedFonts, hooks: Hooks) -> Box<dyn Panel> {
    Box::new(Real(AppsPanel::new(fonts, hooks)))
}

impl Panel for Real {
    fn create(&self, parent: HWND, id: i32) -> Result<HWND> {
        self.0.create(parent, id)
    }
    fn hwnd(&self) -> HWND {
        self.0.hwnd()
    }
    fn is_open(&self) -> bool {
        self.0.is_open()
    }
    fn open(&self, open: bool) {
        self.0.open(open);
    }
    fn place(&self, area: RectI) {
        self.0.place(area);
    }
    fn reload(&self) {
        self.0.reload();
    }
    fn relayout(&self) {
        self.0.relayout();
    }
    fn can(&self, action: AppAction) -> bool {
        self.0.can(action)
    }
    fn run(&self, action: AppAction) {
        self.0.run(action);
    }
    fn selected_is_launch_button_app(&self) -> bool {
        self.0.selected_is_launch_button_app()
    }
}
