// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Push buttons drawn with Direct2D, and the selection of the lists: port of the button half of
//! `legacy/src/gui/Widgets.{h,cpp}` (`CreateButton`, `DrawButton`, `DescribeButton`,
//! `ButtonAccessibility`, `DrawListSelection`). They are real child windows (`BS_OWNERDRAW`), so Tab,
//! focus and the keyboard work as usual.
//!
//! The parent keeps a [`ButtonLook`] for each button, and answers `WM_DRAWITEM` with
//! `draw(&item, &fonts, &look)`; a click comes as `WM_COMMAND` with the button's id.
#![allow(unsafe_code)]

use crate::access::{Action, Content, Element, Role};
use crate::d2d::{Align, Canvas, Font, Fonts, paint};
use crate::geom::{Color, RectF, RectI};
use crate::theme::{self, Palette};
use crate::win::{self, Handler, Msg};
use crate::{icon, sys, text, uia};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FLAGS, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, WM_MOUSELEAVE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_OWNERDRAW, CreateWindowExW, HMENU, SendMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND,
    WM_ENABLE, WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WS_CHILD, WS_CLIPSIBLINGS,
    WS_TABSTOP, WS_VISIBLE,
};
use windows_core::{HSTRING, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonKind {
    #[default]
    Standard,
    /// Filled with the accent: the one thing to do.
    Accent,
    /// Opens a menu.
    Combo,
    /// Opens or closes what is below it.
    Expander,
    /// Only the icon.
    Icon,
}

/// A colour taken from the palette as the button is drawn, so it follows a theme switch:
/// `|p| p.bluetooth`. (The C++ kept the colour itself: a button made under the dark theme kept the
/// dark theme's blue on the light one.)
pub type Tint = fn(&Palette) -> Color;

#[derive(Debug, Clone)]
pub struct ButtonLook {
    pub kind: ButtonKind,
    /// [`crate::icon`].
    pub icon: Option<char>,
    /// Sits on a card layer (else directly on the window background).
    pub on_card: bool,
    /// Expander.
    pub expanded: bool,
    /// Expander: a small count next to the label.
    pub badge: String,
    /// The icon's colour when enabled.
    pub icon_color: Option<Tint>,
    /// The icon's colour under the mouse, pressed or focused.
    pub icon_hot_color: Option<Tint>,
    /// Glows (fill and border) while what it switches is on.
    pub glow: Option<Tint>,
}

impl Default for ButtonLook {
    fn default() -> Self {
        Self {
            kind: ButtonKind::Standard,
            icon: None,
            on_card: true,
            expanded: false,
            badge: String::new(),
            icon_color: None,
            icon_hot_color: None,
            glow: None,
        }
    }
}

impl ButtonLook {
    /// A look of a kind with an icon, on a card.
    #[must_use]
    pub fn new(kind: ButtonKind, icon: Option<char>) -> Self {
        Self {
            kind,
            icon,
            ..Default::default()
        }
    }
}

type Describe = dyn Fn(&mut Element);

/// What stands behind a button: the hover state and its side of UI Automation.
struct Button {
    hwnd: HWND,
    describe: RefCell<Option<Rc<Describe>>>,
    access: uia::Window,
}

thread_local! {
    /// Only one control can be under the mouse.
    static HOT: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static BUTTONS: RefCell<HashMap<usize, Rc<Button>>> = RefCell::default();
}

fn find(button: HWND) -> Option<Rc<Button>> {
    BUTTONS.with_borrow(|all| all.get(&(button.0 as usize)).cloned())
}

/// Creates a button (visible, a Tab stop); place it with [`sys::place`].
#[must_use]
pub fn create(parent: HWND, id: u32, label: &str) -> Option<HWND> {
    let label = HSTRING::from(label);
    // WS_CLIPSIBLINGS: the apps panel slides over the window's buttons; one repainting under it
    // (hover, a new text) must not draw over the panel.
    let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_CLIPSIBLINGS | WINDOW_STYLE(BS_OWNERDRAW as u32);
    // SAFETY: a system class, the strings live across the call, no creation parameter.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            &label,
            style,
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(win::instance()),
            None,
        )
    }
    .ok()?;
    let button = Rc::new(Button {
        hwnd,
        describe: RefCell::new(None),
        access: uia::Window::new(),
    });
    let content: Rc<dyn Content> = button.clone();
    button.access.attach(hwnd, Rc::downgrade(&content));
    if win::subclass(hwnd, 1, Rc::clone(&button)) {
        BUTTONS.with_borrow_mut(|all| all.insert(hwnd.0 as usize, button));
    }
    Some(hwnd)
}

/// Screen readers: what a button says besides its text (a note, pressed or expanded). Asked each
/// time, so it reads the owner's state: capture a `Weak` to it.
pub fn describe(button: HWND, describe: impl Fn(&mut Element) + 'static) {
    if let Some(b) = find(button) {
        *b.describe.borrow_mut() = Some(Rc::new(describe));
    }
}

/// Events about what [`describe`] adds (element 0 is the button):
/// `button::with_access(b, |a| a.toggle_changed(0, on))`.
pub fn with_access(button: HWND, event: impl FnOnce(&uia::Window)) {
    if let Some(b) = find(button) {
        event(&b.access);
    }
}

/// The pointer is on this button.
#[must_use]
pub fn is_hot(button: HWND) -> bool {
    !button.is_invalid() && HOT.get() == button
}

impl Content for Button {
    /// A button as screen readers see it: its text as the name, a click as Invoke.
    fn access_root(&self, root: &mut Element) {
        root.role = Role::Button;
        root.name = text::plain(&sys::window_text(self.hwnd));
        root.enabled = sys::is_enabled(self.hwnd);
        root.focusable = true;
        root.invoke = true;
        let describe = self.describe.borrow().clone();
        if let Some(describe) = describe {
            describe(root);
        }
    }

    fn access_action(self: Rc<Self>, _: i32, action: Action, _: &str) {
        let mut root = Element::default();
        self.access_root(&mut root);
        match action {
            Action::Focus => return sys::set_focus(self.hwnd),
            Action::Expand if root.expanded == Some(true) => return,
            Action::Collapse if root.expanded != Some(true) => return,
            Action::Invoke | Action::Toggle | Action::Expand | Action::Collapse => {}
            Action::Select | Action::ScrollIntoView | Action::SetValue => return,
        }
        if !sys::is_enabled(self.hwnd) || !sys::is_visible(self.hwnd) {
            return;
        }
        // What a click does, without moving the focus.
        let command = win::make_long(sys::control_id(self.hwnd), BN_CLICKED);
        // SAFETY: WM_COMMAND carries the control's handle, as the button itself would send it.
        unsafe {
            SendMessageW(
                sys::parent(self.hwnd),
                WM_COMMAND,
                Some(WPARAM(command)),
                Some(LPARAM(self.hwnd.0 as isize)),
            )
        };
    }
}

impl Handler for Button {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        if let Some(result) = self.access.handle(msg) {
            return Some(result);
        }
        let hot = is_hot(self.hwnd);
        match msg.id {
            WM_MOUSEMOVE if !hot => {
                sys::invalidate(HOT.replace(self.hwnd));
                sys::track_mouse(self.hwnd, false);
                sys::invalidate(self.hwnd);
            }
            WM_MOUSELEAVE if hot => {
                HOT.set(HWND::default());
                sys::invalidate(self.hwnd);
            }
            WM_LBUTTONDBLCLK => {
                // Owner-drawn buttons turn a quick second click into BN_DOUBLECLICKED; treat it as a
                // click, so a button pressed twice quickly acts twice.
                // SAFETY: the same parameters as the message being handled, on the same control.
                let result = unsafe { sys::send(self.hwnd, WM_LBUTTONDOWN, msg.wparam, msg.lparam) };
                return Some(result);
            }
            WM_ERASEBKGND => return Some(1),
            WM_ENABLE if msg.wparam == 0 && hot => HOT.set(HWND::default()),
            WM_NCDESTROY => {
                if hot {
                    HOT.set(HWND::default());
                }
                self.access.detach();
                drop(BUTTONS.with_borrow_mut(|all| all.remove(&(self.hwnd.0 as usize))));
            }
            _ => {}
        }
        None
    }
}

/// How a button is at the moment of a paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ButtonState {
    pub disabled: bool,
    pub pressed: bool,
    pub focused: bool,
    pub hot: bool,
}

impl ButtonState {
    fn of(item: &DRAWITEMSTRUCT) -> Self {
        let has = |flag: ODS_FLAGS| item.itemState.0 & flag.0 != 0;
        let disabled = has(ODS_DISABLED);
        Self {
            disabled,
            pressed: has(ODS_SELECTED) && !disabled,
            focused: has(ODS_FOCUS) && !has(ODS_NOFOCUSRECT),
            hot: is_hot(item.hwndItem) && !disabled,
        }
    }
}

impl ButtonState {
    fn pick<T>(self, normal: T, hot: T, pressed: T, disabled: T) -> T {
        match self {
            Self { disabled: true, .. } => disabled,
            Self { pressed: true, .. } => pressed,
            Self { hot: true, .. } => hot,
            _ => normal,
        }
    }
}

/// `DrawButton`: the parent's `WM_DRAWITEM`.
pub fn draw(item: &DRAWITEMSTRUCT, fonts: &Fonts, look: &ButtonLook) {
    let label = sys::window_text(item.hwndItem);
    let state = ButtonState::of(item);
    let r = RectI::new(item.rcItem.left, item.rcItem.top, item.rcItem.right, item.rcItem.bottom);
    paint(item.hDC, r, fonts, |c| draw_in(c, r.to_f(), &label, state, look), None);
}

/// A button drawn into `r` of a canvas: its whole rectangle, background included.
pub fn draw_in(c: &mut Canvas<'_>, r: RectF, label: &str, state: ButtonState, look: &ButtonLook) {
    let f = c.fonts();
    let p = theme::palette();
    let ButtonState {
        disabled,
        pressed,
        focused,
        hot,
    } = state;
    c.replace(
        r,
        if look.on_card {
            theme::surface(p.card)
        } else {
            theme::base()
        },
    );
    let radius = f.f(4.0);
    let mut fg = match (disabled, pressed) {
        (true, _) => p.text_disabled,
        (_, true) => p.text2,
        _ => p.text,
    };
    match look.kind {
        ButtonKind::Accent => {
            c.fill(
                r,
                state.pick(p.accent, p.accent_hot, p.accent_pressed, p.control_disabled),
                radius,
            );
            if disabled {
                c.stroke(r, p.control_stroke, radius, 1.0);
            } else {
                fg = if pressed { p.on_accent_pressed } else { p.on_accent };
            }
        }
        ButtonKind::Expander | ButtonKind::Icon => {
            if hot || pressed {
                c.fill(r, if pressed { p.control_pressed } else { p.hover }, radius);
            }
        }
        ButtonKind::Standard | ButtonKind::Combo => match look.glow.filter(|_| !disabled).map(|tint| tint(&p)) {
            Some(glow) => {
                c.fill(r, glow.mix(state.pick(0.20, 0.28, 0.14, 0.0)), radius);
                c.stroke(r.inset(f.f(1.0), f.f(1.0)), glow.mix(0.22), radius, f.f(2.5));
                c.stroke(r, glow.mix(if hot { 0.90 } else { 0.72 }), radius, 1.0);
            }
            None => {
                c.fill(
                    r,
                    state.pick(p.control, p.control_hot, p.control_pressed, p.control_disabled),
                    radius,
                );
                c.stroke(r, p.control_stroke, radius, 1.0);
            }
        },
    }

    let pad = f.f(10.0);
    let part = |left, right| RectF::new(left, r.top, right, r.bottom);
    match look.kind {
        ButtonKind::Combo => {
            c.text(
                label,
                part(r.left + pad, r.right - f.f(30.0)),
                Font::Body,
                fg,
                Align::Left,
            );
            let chevron = part(r.right - f.f(28.0), r.right - f.f(8.0));
            c.icon(
                icon::CHEVRON_DOWN,
                chevron,
                Font::IconSmall,
                if disabled { p.text_disabled } else { p.text2 },
            );
        }
        ButtonKind::Expander => {
            let chevron = if look.expanded {
                icon::CHEVRON_DOWN
            } else {
                icon::CHEVRON_RIGHT
            };
            c.icon(
                chevron,
                part(r.left + f.f(4.0), r.left + f.f(20.0)),
                Font::IconSmall,
                p.text2,
            );
            c.text(label, part(r.left + f.f(24.0), r.right), Font::Strong, fg, Align::Left);
            if !look.badge.is_empty() {
                let left = r.left + f.f(30.0) + f.text_width(Font::Strong, label);
                let width = f.text_width(Font::Label, &look.badge) + f.f(12.0);
                let b = RectF::new(left, r.top + f.f(6.0), left + width, r.bottom - f.f(6.0));
                c.fill(b, p.accent.mix(0.9), b.height() / 2.0);
                c.text(&look.badge, b, Font::Label, p.on_accent, Align::Center);
            }
        }
        ButtonKind::Icon => {
            if let Some(glyph) = look.icon {
                c.icon(glyph, r, Font::Icon, fg);
            }
        }
        ButtonKind::Standard | ButtonKind::Accent => {
            // Icon + label, centred as one group.
            let icon_width = if look.icon.is_some() { f.f(14.0) + f.f(8.0) } else { 0.0 };
            let label_width = f.text_width(Font::Body, label).min(r.width() - 2.0 * pad - icon_width);
            let mut x = r.left + (r.width() - icon_width - label_width) / 2.0;
            if let Some(glyph) = look.icon {
                let color = match (look.icon_hot_color, look.icon_color) {
                    _ if disabled => fg,
                    (Some(tint), _) if hot || pressed || focused => tint(&p),
                    (_, Some(tint)) => tint(&p),
                    _ if look.kind == ButtonKind::Accent => fg,
                    _ => p.text2,
                };
                c.icon(glyph, part(x, x + f.f(14.0)), Font::Icon, color);
                x += icon_width;
            }
            c.text(label, part(x, x + label_width + 1.0), Font::Body, fg, Align::Left);
        }
    }
    if focused {
        c.stroke(r, p.text, radius, f.f(1.5));
    }
}

/// The selection of a list row, the same in the apps panel and the device picker. `focused`: the
/// list has the keyboard.
pub fn draw_list_selection(c: &mut Canvas<'_>, r: RectF, selected: bool, focused: bool, hot: bool, accent: Color) {
    let f = c.fonts();
    let p = theme::palette();
    if selected {
        c.fill(r, if focused { p.selected } else { p.hover }, f.f(4.0));
        let mid = f32::midpoint(r.top, r.bottom);
        let bar = RectF::new(r.left, mid - f.f(8.0), r.left + f.f(3.0), mid + f.f(8.0));
        c.fill(bar, accent, f.f(1.5));
    } else if hot {
        c.fill(r, p.hover, f.f(4.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::{Class, ClassLook, Create};
    use windows::Win32::UI::WindowsAndMessaging::{WM_DRAWITEM, WS_POPUP};

    #[derive(Default)]
    struct Parent(RefCell<Vec<(u32, u32)>>);
    impl Handler for Parent {
        fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
            if let Some((id, code, _)) = msg.command() {
                self.0.borrow_mut().push((id, code));
                return Some(0);
            }
            (msg.id == WM_DRAWITEM).then_some(1)
        }
    }

    #[test]
    fn a_button_lives_with_its_window() {
        crate::preview::on_hidden_desktop(|| {
            let class = Class::<Parent>::register("WSARust.Test.Buttons", ClassLook::default()).unwrap();
            let parent = Rc::new(Parent::default());
            let with = Create {
                style: WS_POPUP | WS_VISIBLE,
                rect: RectI::new(0, 0, 100, 100),
                ..Default::default()
            };
            let hwnd = class.create(&parent, &with).unwrap();
            let b = create(hwnd, 100, "&Open").unwrap();
            let button = find(b).unwrap();
            describe(b, |e| e.expanded = Some(false));
            let mut root = Element::default();
            button.access_root(&mut root);
            assert_eq!(
                (root.name.as_str(), root.role, root.expanded),
                ("Open", Role::Button, Some(false))
            );
            // Collapse a collapsed one: nothing. Expand: a click.
            Rc::clone(&button).access_action(0, Action::Collapse, "");
            assert!(parent.0.borrow().is_empty());
            Rc::clone(&button).access_action(0, Action::Expand, "");
            assert_eq!(*parent.0.borrow(), [(100, BN_CLICKED)]);
            sys::enable(b, false);
            Rc::clone(&button).access_action(0, Action::Invoke, "");
            assert_eq!(parent.0.borrow().len(), 1, "a disabled button does nothing");
            sys::destroy(hwnd);
            assert!(find(b).is_none());
            assert_eq!(Rc::strong_count(&button), 1);
        });
    }
}
