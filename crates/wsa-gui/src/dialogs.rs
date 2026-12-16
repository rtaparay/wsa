// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Modal dialogs in the same Mica style as the main window (instead of light message boxes): port of
//! `legacy/src/gui/Dialogs.{h,cpp}`. A heading, a message, edit fields with their labels (and a
//! Browse button), a scrollable text (the command line's help), controls of the caller's own
//! ([`DialogBody`]) and up to three buttons.
//!
//! [`run`], [`confirm`] and [`inform`] run a message loop until the dialog closes: no `RefCell`
//! borrow of the caller's state may be alive across them.
#![allow(unsafe_code)]

use crate::access::{Content, Element, Role, Speech};
use crate::button::{self, ButtonKind, ButtonLook};
use crate::d2d::{Align, Canvas, Font, Fonts, SharedFonts, apply_backdrop, has_family, paint};
use crate::gdi::{self, Brush, GdiFont};
use crate::geom::{RectF, RectI};
use crate::help;
use crate::shell::{Pick, pick};
use crate::tooltip::Tooltip;
use crate::win::{self, Class, ClassLook, Create, Handler, Msg};
use crate::{icon, sys, text, theme, uia};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Gdi::{HDC, HFONT};
use windows::Win32::UI::Controls::RichEdit::MSFTEDIT_CLASS;
use windows::Win32::UI::Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETSEL, SetWindowTheme};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DC_HASDEFID, DM_GETDEFID, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE,
    ES_READONLY, HMENU, IDCANCEL, IDOK, LWA_ALPHA, SetLayeredWindowAttributes, WINDOW_STYLE, WM_ACTIVATE, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DEVICECHANGE,
    WM_DPICHANGED, WM_DRAWITEM, WM_DWMCOMPOSITIONCHANGED, WM_ERASEBKGND, WM_MEASUREITEM, WM_NOTIFY, WM_PAINT,
    WM_PRINTCLIENT, WM_SETFONT, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_TIMER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_DLGMODALFRAME, WS_EX_LAYERED, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows_core::{HSTRING, PCWSTR, w};
use wsa_core::config::PRODUCT;
use wsa_lang::ids::{IDS_BROWSE, IDS_CANCEL, IDS_OK};

pub use crate::help::HelpEntry;

/// The id of the third button ([`DialogSpec::extra`]), for a [`DialogBody`] that takes its click.
pub const EXTRA: u32 = 3;
/// The id of the OK button.
pub const OK: u32 = IDOK.0 as u32;
/// The id of the Cancel button.
pub const CANCEL: u32 = IDCANCEL.0 as u32;
const FIELD_BASE: u32 = 100;
const BROWSE_BASE: u32 = 200;
const MONOSPACE: u32 = 300;

/// An edit field.
#[derive(Debug, Clone, Default)]
pub struct DialogField {
    pub label: String,
    pub value: String,
    /// Placeholder text.
    pub cue: String,
    /// (name, "*.a;*.b") pairs for a Browse button; empty: no button.
    pub filter: Vec<(String, String)>,
}

/// Native controls of the caller between the standard message and the footer (the device picker).
/// Like a window's object, it keeps its state in cells.
pub trait DialogBody {
    /// The dialog exists: create the controls in it.
    fn build(&self, dialog: HWND);
    /// Place the controls in `bounds` (client pixels) and give them `font`; again at another DPI.
    fn layout(&self, bounds: RectI, font: HFONT);
    /// Timers, commands, notifications, owner drawing, colours, device changes, activation and
    /// messages from `WM_APP` on, before the dialog; Some: handled.
    fn handle(&self, msg: &Msg) -> Option<isize>;
    /// The palette changed (light, dark, high contrast): the colours given to the controls too.
    fn theme_changed(&self) {}
    /// The controls in reading order, for screen readers.
    fn controls(&self) -> Vec<HWND>;
    /// The line under the controls, and whether it is a warning. Invalidate the dialog to show it.
    fn note(&self) -> (String, bool);
    /// The height of the controls' area, DIP.
    fn height(&self) -> i32;
}

/// Looks at the values as OK is pressed: an error keeps the dialog open and is shown in it.
pub type Validate = dyn Fn(&[String]) -> Option<String>;

/// A dialog.
pub struct DialogSpec {
    pub heading: String,
    /// A wrapped paragraph, may be empty.
    pub message: String,
    /// A scrollable read-only text (help), may be empty.
    pub monospace: String,
    /// A help listing shown instead of `monospace`: terms in the accent colour, their descriptions
    /// wrapped in a column of their own at any width. `monospace` stands in without the rich edit.
    pub help: Vec<HelpEntry>,
    pub fields: Vec<DialogField>,
    /// Empty: "OK" in the current language.
    pub ok: String,
    /// Empty: "Cancel" in the current language.
    pub cancel: String,
    /// False: only OK (and the extra button); Esc and the title bar's X are OK then.
    pub cancel_button: bool,
    /// An optional third button.
    pub extra: String,
    /// The heading in the critical colour.
    pub danger: bool,
    /// DIP.
    pub width: i32,
    pub body: Option<Rc<dyn DialogBody>>,
    pub validate: Option<Box<Validate>>,
}

impl Default for DialogSpec {
    fn default() -> Self {
        Self {
            heading: String::new(),
            message: String::new(),
            monospace: String::new(),
            help: Vec::new(),
            fields: Vec::new(),
            ok: String::new(),
            cancel: String::new(),
            cancel_button: true,
            extra: String::new(),
            danger: false,
            width: 460,
            body: None,
            validate: None,
        }
    }
}

impl std::fmt::Debug for DialogSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DialogSpec")
            .field("heading", &self.heading)
            .finish_non_exhaustive()
    }
}

/// How a dialog ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// Cancel, Esc or the title bar's X.
    #[default]
    Cancel,
    Ok,
    /// [`DialogSpec::extra`].
    Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DialogResult {
    pub choice: Choice,
    /// What the fields held, without surrounding blanks and quotes.
    pub values: Vec<String>,
}

/// `RunDialog`: shows the dialog over `owner` (disabled meanwhile) and runs it until it closes. Needs
/// COM on the thread (an STA) for the Browse button and screen readers.
#[must_use]
pub fn run(owner: HWND, spec: DialogSpec) -> DialogResult {
    let dialog = Dialog::new(owner, spec);
    let Some(hwnd) = dialog.create() else {
        return DialogResult::default();
    };
    let owner_was_enabled = sys::is_window(owner) && !sys::enable(owner, false);
    sys::show_active(hwnd);
    dialog.shown();
    win::modal_loop(hwnd, || dialog.result.borrow().is_some());
    if owner_was_enabled {
        sys::enable(owner, true); // before destroying, so activation returns to the owner
    }
    sys::destroy(hwnd);
    dialog.result.take().unwrap_or_default()
}

/// `Confirm`: a question; `ok` names what OK does.
#[must_use]
pub fn confirm(owner: HWND, heading: &str, message: &str, ok: &str, danger: bool) -> bool {
    let spec = DialogSpec {
        heading: heading.to_owned(),
        message: message.to_owned(),
        ok: ok.to_owned(),
        danger,
        ..Default::default()
    };
    run(owner, spec).choice == Choice::Ok
}

/// `Inform`: a message with only OK.
pub fn inform(owner: HWND, heading: &str, message: &str) {
    let spec = DialogSpec {
        heading: heading.to_owned(),
        message: message.to_owned(),
        cancel_button: false,
        ..Default::default()
    };
    let _ = run(owner, spec);
}

/// Where everything is, in client pixels.
#[derive(Debug, Clone, PartialEq, Default)]
struct Layout {
    heading: RectF,
    message: RectF,
    labels: Vec<RectF>,
    fields: Vec<RectF>,
    browse: Vec<Option<RectF>>,
    mono: RectF,
    body: RectF,
    note: RectF,
    error: RectF,
    footer: RectF,
    /// From left to right.
    buttons: Vec<RectF>,
    width: f32,
    height: f32,
}

impl Layout {
    /// `mono`: the dialog shows a long text.
    fn of(spec: &DialogSpec, f: &Fonts, mono: bool, buttons: usize) -> Self {
        let width = f.f(spec.width as f32);
        let pad = f.f(24.0);
        let across = |top: f32, height: f32| RectF::new(pad, top, width - pad, top + f.f(height));
        let mut l = Self {
            width,
            heading: across(pad, 28.0),
            ..Default::default()
        };
        let mut y = pad + f.f(36.0);
        if !spec.message.is_empty() {
            let height = f.text_height(Font::Body, &spec.message, width - 2.0 * pad);
            l.message = RectF::new(pad, y, width - pad, y + height);
            y += height + f.f(16.0);
        }
        for field in &spec.fields {
            l.labels.push(across(y, 18.0));
            y += f.f(22.0);
            let mut field_box = across(y, 32.0);
            let browse = (!field.filter.is_empty()).then(|| RectF {
                left: field_box.right - f.f(36.0),
                ..field_box
            });
            if let Some(browse) = browse {
                field_box.right = browse.left - f.f(6.0);
            }
            l.fields.push(field_box);
            l.browse.push(browse);
            y += f.f(32.0) + f.f(12.0);
        }
        if mono {
            l.mono = across(y, 380.0);
            y = l.mono.bottom + f.f(12.0);
        }
        if let Some(body) = &spec.body {
            l.body = across(y, body.height() as f32);
            y = l.body.bottom + f.f(10.0);
            l.note = across(y, 42.0);
            y = l.note.bottom;
        }
        l.error = across(y, 20.0);
        y += f.f(24.0);
        // The footer with the buttons, right-aligned, all the same width.
        let footer = f.f(72.0);
        l.footer = RectF::new(0.0, y, width, y + footer);
        let (bw, bh) = (f.f(124.0), f.f(32.0));
        let top = y + (footer - bh) / 2.0;
        l.buttons = (0..buttons)
            .map(|i| {
                let right = width - pad - (buttons - 1 - i) as f32 * (bw + f.f(8.0));
                RectF::new(right - bw, top, right, top + bh)
            })
            .collect();
        l.height = y + footer;
        l
    }
}

/// Over the owner (centred, a third of the way down), but always whole on its screen: an owner at the
/// screen's edge, or a minimized one, would put the dialog where nobody can reach it.
fn position(owner: Option<RectI>, (width, height): (i32, i32), work: RectI) -> (i32, i32) {
    let over = owner.unwrap_or(work);
    let x = over.left + (over.width() - width) / 2;
    let y = over.top + (over.height() - height) / 3;
    (
        x.min(work.right - width).max(work.left),
        y.min(work.bottom - height).max(work.top),
    )
}

/// A value without surrounding blanks and quotes (paths pasted from Explorer's "Copy as path").
fn trimmed(value: &str) -> String {
    value.trim_matches([' ', '\t', '"']).to_owned()
}

/// The folder the Browse dialog starts in: that of the path in the field, not of a URL.
fn start_folder(current: &str) -> Option<PathBuf> {
    if current.is_empty() || current.contains("://") {
        return None;
    }
    let end = current.rfind(['\\', '/']).unwrap_or(current.len());
    Some(Path::new(&current[..end]).to_owned())
}

#[derive(Debug, Clone, Default)]
struct Controls {
    edits: Vec<HWND>,
    /// One for each field; invalid without a Browse button.
    browse: Vec<HWND>,
    /// From left to right.
    buttons: Vec<HWND>,
    /// The long text; invalid without one.
    mono: HWND,
    /// `mono` is the rich edit of a help listing.
    rich: bool,
}

/// What GDI draws the controls with.
struct Tools {
    /// The surface of the text boxes.
    field: Brush,
    edit_font: GdiFont,
    mono_font: GdiFont,
}

struct Dialog {
    owner: HWND,
    spec: DialogSpec,
    hwnd: Cell<HWND>,
    fonts: SharedFonts,
    tools: RefCell<Tools>,
    controls: RefCell<Controls>,
    looks: RefCell<Vec<(HWND, ButtonLook)>>,
    layout: RefCell<Layout>,
    error: RefCell<String>,
    /// Some: the dialog is over.
    result: RefCell<Option<DialogResult>>,
    is_shown: Cell<bool>,
    /// The palette (dark) and Mica its controls were made for.
    made_for: Cell<(bool, bool)>,
    tips: Tooltip,
    access: uia::Window,
}

impl Tools {
    fn new(f: &Fonts) -> Self {
        let pixels = |dip: f32| (f.f(dip) + 0.5) as i32;
        let mono = if has_family("Cascadia Mono") {
            "Cascadia Mono"
        } else {
            "Consolas"
        };
        Self {
            // The text boxes are GDI controls with a surface of their own (make_opaque): on Mica a GDI
            // pixel only adds to the backdrop, so the light theme's dark text would vanish.
            field: Brush::solid(theme::gdi_opaque(theme::palette().control)),
            edit_font: GdiFont::new(f.ui_family(), pixels(13.0)),
            mono_font: GdiFont::new(mono, pixels(11.5)),
        }
    }
}

/// A layered child (WS_EX_LAYERED, fully opaque) gets a surface of its own: DWM shows its GDI
/// pixels as they are instead of adding them to the window's Mica backdrop.
fn make_opaque(child: HWND) {
    // SAFETY: plain values; a stale handle only makes the call fail.
    let _ = unsafe { SetLayeredWindowAttributes(child, COLORREF(0), 255, LWA_ALPHA) };
}

fn set_font(control: HWND, font: HFONT) {
    // SAFETY: WM_SETFONT carries a font that its owner keeps until it has given the next one.
    unsafe { sys::send(control, WM_SETFONT, font.0 as usize, 1) };
}

fn create_text(parent: HWND, class: PCWSTR, text: &str, style: i32, id: u32) -> HWND {
    let text = HSTRING::from(text);
    let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style as u32);
    // SAFETY: a system class, the strings live across the call, no creation parameter.
    let created = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED,
            class,
            &text,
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
    };
    let hwnd = created.unwrap_or_default();
    make_opaque(hwnd);
    hwnd
}

impl Dialog {
    fn new(owner: HWND, spec: DialogSpec) -> Rc<Self> {
        let fonts = SharedFonts::new(sys::dpi(owner));
        Rc::new(Self {
            owner,
            spec,
            hwnd: Cell::default(),
            tools: RefCell::new(Tools::new(&fonts.get())),
            tips: Tooltip::new(&fonts),
            fonts,
            controls: RefCell::default(),
            looks: RefCell::default(),
            layout: RefCell::default(),
            error: RefCell::default(),
            result: RefCell::new(None),
            is_shown: Cell::new(false),
            made_for: Cell::new((theme::dark_theme(), theme::mica())),
            access: uia::Window::new(),
        })
    }

    /// The dialog's window, not shown yet.
    fn create(self: &Rc<Self>) -> Option<HWND> {
        let look = ClassLook {
            black_background: true,
            ..Default::default()
        };
        let with = Create {
            title: PRODUCT,
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            ex_style: WS_EX_DLGMODALFRAME,
            parent: sys::is_window(self.owner).then_some(self.owner),
            ..Default::default()
        };
        let class = Class::<Self>::register("WSARust.Dialog", look).ok()?;
        class.create(self, &with).ok()
    }

    /// The dialog is on the screen: where the keyboard starts.
    fn shown(&self) {
        self.is_shown.set(true);
        let c = self.controls.borrow().clone();
        // The rich edit was filled while the dialog was hidden and does not paint that on its own
        // (a layered child): it stayed blank until a selection redrew it.
        if c.rich {
            sys::redraw_now(c.mono);
        }
        if let Some(&first) = c.edits.first() {
            sys::set_focus(first);
            // SAFETY: plain values: everything selected.
            unsafe { sys::send(first, EM_SETSEL, 0, -1) };
        } else {
            let id = if self.spec.cancel_button { CANCEL } else { OK };
            sys::set_focus(sys::child(self.hwnd.get(), id));
        }
    }

    fn build(&self) {
        let hwnd = self.hwnd.get();
        apply_backdrop(hwnd);
        self.fonts.set_dpi(sys::dpi(self.owner)); // the dialog goes to the owner's screen
        self.tools.replace(Tools::new(&self.fonts.get()));
        self.made_for.set((theme::dark_theme(), theme::mica()));

        let mut c = Controls::default();
        let mut looks = Vec::new();
        for (i, field) in (0u32..).zip(&self.spec.fields) {
            let edit = create_text(hwnd, w!("EDIT"), &field.value, ES_AUTOHSCROLL, FIELD_BASE + i);
            let cue = HSTRING::from(field.cue.as_str());
            // SAFETY: the cue is a NUL-terminated string alive across the call (the edit copies it).
            unsafe {
                if !cue.is_empty() {
                    sys::send(edit, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
                }
                sys::send(edit, EM_SETLIMITTEXT, 4096, 0);
            }
            uia::name_control(edit, &field.label); // the label above it is drawn
            c.edits.push(edit);
            let mut browse = HWND::default();
            if !field.filter.is_empty() {
                browse = button::create(hwnd, BROWSE_BASE + i, &text::get(IDS_BROWSE)).unwrap_or_default();
                looks.push((browse, footer_look(ButtonKind::Icon, Some(icon::FOLDER))));
            }
            c.browse.push(browse);
        }
        // A help listing goes into a rich edit: colours, and hanging indents it wraps itself. Without
        // Msftedit the plain text stands in.
        let style = WS_VSCROLL.0 as i32 | ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL;
        if !self.spec.help.is_empty() && help::load_rich_edit() {
            c.mono = create_text(hwnd, MSFTEDIT_CLASS, "", style, MONOSPACE);
            c.rich = !c.mono.is_invalid();
        }
        if !c.rich && !self.spec.monospace.is_empty() {
            let text = self.spec.monospace.replace('\n', "\r\n"); // the EDIT control wants CRLF
            c.mono = create_text(hwnd, w!("EDIT"), &text, style, MONOSPACE);
        }
        set_explorer_theme(c.mono);
        uia::name_control(c.mono, &self.spec.heading);

        let or = |text: &str, id: u32| {
            if text.is_empty() {
                text::get(id)
            } else {
                text.to_owned()
            }
        };
        let mut button = |id: u32, label: &str, kind: ButtonKind| {
            let b = button::create(hwnd, id, label).unwrap_or_default();
            looks.push((b, footer_look(kind, None)));
            c.buttons.push(b);
        };
        if !self.spec.extra.is_empty() {
            button(EXTRA, &self.spec.extra, ButtonKind::Standard);
        }
        button(OK, &or(&self.spec.ok, IDS_OK), ButtonKind::Accent);
        if self.spec.cancel_button {
            button(CANCEL, &or(&self.spec.cancel, IDS_CANCEL), ButtonKind::Standard);
        }
        self.controls.replace(c);
        self.looks.replace(looks);
        if let Some(body) = &self.spec.body {
            body.build(hwnd);
        }
        self.arrange(None);
    }

    /// Lays everything out for the fonts in use, and sizes the dialog. `at`: its top left corner
    /// (a move to a screen with another DPI); None: over the owner.
    fn arrange(&self, at: Option<(i32, i32)>) {
        let (hwnd, f) = (self.hwnd.get(), self.fonts.get());
        let c = self.controls.borrow().clone();
        let l = Layout::of(&self.spec, &f, !c.mono.is_invalid(), c.buttons.len());
        self.layout.replace(l.clone());
        // The fonts before stay alive until every control has its new one.
        let before = self.tools.replace(Tools::new(&f));
        let (edit_font, mono_font) = {
            let tools = self.tools.borrow();
            (tools.edit_font.get(), tools.mono_font.get())
        };
        for (&edit, r) in c.edits.iter().zip(&l.fields) {
            let line = f.s(18);
            let top = f32::midpoint(r.top, r.bottom) as i32 - line / 2;
            let left = (r.left + f.f(10.0)) as i32;
            let width = (r.width() - f.f(20.0)) as i32;
            sys::place(edit, RectI::new(left, top, left + width, top + line));
            set_font(edit, edit_font);
        }
        for (&browse, r) in c.browse.iter().zip(&l.browse) {
            if let Some(r) = r {
                sys::place(browse, r.truncate());
            }
        }
        if !c.mono.is_invalid() {
            let inner = RectF::new(
                l.mono.left + f.f(8.0),
                l.mono.top + f.f(6.0),
                l.mono.right - f.f(2.0),
                l.mono.bottom - f.f(6.0),
            );
            sys::place(c.mono, inner.truncate());
            set_font(c.mono, mono_font);
            self.fill_help();
        }
        if let Some(body) = &self.spec.body {
            body.layout(l.body.truncate(), edit_font);
        }
        drop(before);
        for (&b, r) in c.buttons.iter().zip(&l.buttons) {
            sys::place(b, r.truncate());
        }
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let size = sys::window_size(l.width as i32, l.height as i32, style, WS_EX_DLGMODALFRAME, f.dpi());
        let (x, y) = at.unwrap_or_else(|| {
            let has_place = sys::is_window(self.owner) && !sys::is_minimized(self.owner);
            let owner = has_place.then(|| sys::window_rect(self.owner));
            position(owner, size, sys::monitor_of_window(self.owner).1)
        });
        sys::place(hwnd, RectI::new(x, y, x + size.0, y + size.1));
    }

    fn fill_help(&self) {
        let c = self.controls.borrow().clone();
        if c.rich {
            help::fill(c.mono, &self.fonts.get(), &self.spec.help);
            if sys::is_visible(self.hwnd.get()) {
                sys::redraw_now(c.mono);
            }
        }
    }

    /// Windows changed its colours or the user the theme: the GDI controls keep what they were given,
    /// so they get it again.
    fn refresh_theme(&self) {
        let hwnd = self.hwnd.get();
        apply_backdrop(hwnd);
        let now = (theme::dark_theme(), theme::mica());
        if self.made_for.replace(now) != now {
            let brush = Brush::solid(theme::gdi_opaque(theme::palette().control));
            self.tools.borrow_mut().field = brush;
            set_explorer_theme(self.controls.borrow().mono);
            self.fill_help();
            if let Some(body) = &self.spec.body {
                body.theme_changed();
            }
        }
        sys::redraw_all(hwnd);
    }

    fn paint(&self, dc: HDC) {
        let (f, l) = (self.fonts.get(), self.layout.borrow().clone());
        let client = sys::client_rect(self.hwnd.get());
        let c = self.controls.borrow().clone();
        let focus = sys::focus();
        let note = self.spec.body.as_ref().map(|b| b.note());
        let boxes: Vec<RectF> = l
            .fields
            .iter()
            .copied()
            .chain((!c.mono.is_invalid()).then_some(l.mono))
            .collect();
        paint(
            dc,
            client,
            &f,
            |canvas| {
                canvas.collect_cut(self.tips.cut());
                self.draw(canvas, &l, &c, focus, note.as_ref());
            },
            // The EDIT controls paint with GDI; the padding around them is filled the same way, so
            // field and control are one surface.
            Some(&|dc| {
                for r in &boxes {
                    let inside = r.inset(f.f(3.0), f.f(3.0)).truncate();
                    gdi::fill(dc, inside, &self.tools.borrow().field);
                }
            }),
        );
    }

    fn draw(&self, c: &mut Canvas<'_>, l: &Layout, controls: &Controls, focus: HWND, note: Option<&(String, bool)>) {
        let (f, p, spec) = (c.fonts(), theme::palette(), &self.spec);
        c.clear(theme::base());
        let heading = if spec.danger { p.critical } else { p.text };
        c.text(&spec.heading, l.heading, Font::Title, heading, Align::Left);
        if !spec.message.is_empty() {
            c.paragraph(&spec.message, l.message, Font::Body, p.text2);
        }
        for (i, (field, r)) in spec.fields.iter().zip(&l.fields).enumerate() {
            c.text(&field.label, l.labels[i], Font::Caption, p.text2, Align::Left);
            c.fill(*r, p.control, f.f(4.0));
            c.stroke(*r, p.control_stroke, f.f(4.0), 1.0);
            let focused = controls.edits.get(i) == Some(&focus) && !focus.is_invalid();
            let line = RectF::new(
                r.left + f.f(1.0),
                r.bottom - f.f(if focused { 2.0 } else { 1.0 }),
                r.right - f.f(1.0),
                r.bottom,
            );
            c.fill(line, if focused { p.accent } else { p.input_stroke }, 0.0);
        }
        if !controls.mono.is_invalid() {
            c.fill(l.mono, p.control, f.f(4.0));
            c.stroke(l.mono, p.control_stroke, f.f(4.0), 1.0);
        }
        if let Some((note, caution)) = note
            && !note.is_empty()
        {
            c.paragraph(note, l.note, Font::Body, if *caution { p.caution } else { p.text2 });
        }
        let error = self.error.borrow();
        if !error.is_empty() {
            c.text(&error, l.error, Font::Caption, p.critical, Align::Left);
        }
        c.fill(l.footer, p.footer, 0.0);
        let top = l.footer.top + 0.5;
        c.line((l.footer.left, top), (l.footer.right, top), p.footer_line, 1.0);
    }

    fn finish(&self, choice: Choice) {
        let edits = self.controls.borrow().edits.clone();
        let values: Vec<String> = edits.iter().map(|&e| trimmed(&sys::window_text(e))).collect();
        if choice == Choice::Ok
            && let Some(validate) = &self.spec.validate
            && let Some(error) = validate(&values)
        {
            self.error.replace(error.clone());
            sys::invalidate(self.hwnd.get());
            self.access.children_changed(0);
            self.access.announce(&error, Speech::Important);
            return;
        }
        self.result.replace(Some(DialogResult { choice, values }));
    }

    /// Esc or the title bar's X.
    fn dismissed(&self) -> Choice {
        if self.spec.cancel_button {
            Choice::Cancel
        } else {
            Choice::Ok
        }
    }

    fn command(&self, id: u32, code: u32) {
        let field = |base: u32| (id >= base && id < base + 100).then(|| (id - base) as usize);
        if let Some(i) = field(BROWSE_BASE) {
            let edit = self.controls.borrow().edits.get(i).copied();
            if let (Some(edit), Some(field)) = (edit, self.spec.fields.get(i)) {
                let start = start_folder(&trimmed(&sys::window_text(edit)));
                let picked = pick(self.hwnd.get(), Pick::File, "", &field.filter, start.as_deref());
                if let Some(path) = picked.first() {
                    sys::set_window_text(edit, &path.to_string_lossy());
                }
            }
        } else if field(FIELD_BASE).is_some() {
            if matches!(code, EN_SETFOCUS | EN_KILLFOCUS) {
                sys::invalidate(self.hwnd.get());
            }
        } else {
            match id {
                OK => self.finish(Choice::Ok),
                CANCEL => self.finish(self.dismissed()),
                EXTRA => self.finish(Choice::Extra),
                _ => {}
            }
        }
    }

    /// What Enter presses: the button that has the focus, else OK. (The dialog manager finds the
    /// focused button itself only among Windows' own push buttons: the owner-drawn ones got OK's
    /// click, even on a Cancel that was highlighted.)
    fn default_button(&self) -> u32 {
        let focus = sys::focus();
        let c = self.controls.borrow();
        let ours = !focus.is_invalid() && c.buttons.iter().chain(&c.browse).any(|&b| b == focus);
        if ours { sys::control_id(focus) } else { OK }
    }
}

/// A button on the dialog's own background.
fn footer_look(kind: ButtonKind, icon: Option<char>) -> ButtonLook {
    ButtonLook {
        on_card: false,
        ..ButtonLook::new(kind, icon)
    }
}

/// Scroll bars in the palette's colours.
fn set_explorer_theme(control: HWND) {
    if control.is_invalid() {
        return;
    }
    let name = if theme::dark_theme() {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    // SAFETY: static strings.
    let _ = unsafe { SetWindowTheme(control, name, None) };
}

/// The messages a [`DialogBody`] sees first: it waits on events, not on a timer, so its own messages,
/// device changes and activation must reach it too.
fn is_for_body(id: u32) -> bool {
    matches!(
        id,
        WM_TIMER
            | WM_COMMAND
            | WM_NOTIFY
            | WM_CTLCOLORSTATIC
            | WM_CTLCOLORBTN
            | WM_MEASUREITEM
            | WM_DRAWITEM
            | WM_DEVICECHANGE
            | WM_ACTIVATE
            | WM_APP..=0xBFFF
    )
}

impl Handler for Dialog {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        self.tips.handle(msg); // only watches
        if let Some(result) = self.access.handle(msg) {
            return Some(result);
        }
        if is_for_body(msg.id)
            && let Some(result) = self.spec.body.as_ref().and_then(|b| b.handle(msg))
        {
            return Some(result);
        }
        match msg.id {
            WM_CREATE => {
                self.hwnd.set(msg.hwnd);
                self.build();
                let content: Rc<dyn Content> = self.clone();
                self.access.attach(msg.hwnd, Rc::downgrade(&content));
            }
            WM_DESTROY => {
                self.access.detach();
                let c = self.controls.borrow().clone();
                for control in c.edits.into_iter().chain([c.mono]) {
                    uia::name_control(control, "");
                }
                // Destroyed with its owner, not by `run`: its loop ends.
                self.result.borrow_mut().get_or_insert_default();
            }
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => gdi::with_paint(msg.hwnd, |dc| self.paint(dc)),
            WM_PRINTCLIENT => self.paint(HDC(msg.wparam as *mut _)),
            WM_DPICHANGED => {
                let (dpi, suggested) = msg.dpi_changed()?;
                self.fonts.set_dpi(dpi);
                // Where Windows says, so a dialog dragged to another screen stays under the pointer.
                let at = self.is_shown.get().then_some((suggested.left, suggested.top));
                self.arrange(at);
                sys::redraw_all(msg.hwnd);
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => self.refresh_theme(),
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let (dc, _) = msg.control_color()?;
                let p = theme::palette();
                gdi::set_text_colors(dc, theme::gdi_opaque(p.text), theme::gdi_opaque(p.control));
                return Some(self.tools.borrow().field.get().0 as isize);
            }
            WM_DRAWITEM => {
                let item = msg.draw_item()?;
                let look = {
                    let looks = self.looks.borrow();
                    looks.iter().find(|(b, _)| *b == item.hwndItem).map(|(_, l)| l.clone())
                };
                if let Some(look) = look {
                    button::draw(&item, &self.fonts.get(), &look);
                }
                return Some(1);
            }
            DM_GETDEFID => return Some(win::make_long(self.default_button(), DC_HASDEFID) as isize),
            WM_COMMAND => {
                let (id, code, _) = msg.command()?;
                self.command(id, code);
            }
            WM_CLOSE => self.finish(self.dismissed()),
            _ => return None,
        }
        Some(0)
    }
}

/// Screen readers: a dialog named by its heading, read whole as it opens; the edit fields carry their
/// drawn labels as names.
impl Content for Dialog {
    fn access_root(&self, root: &mut Element) {
        root.name.clone_from(&self.spec.heading);
        root.dialog = true;
    }

    fn access_elements(&self, out: &mut Vec<Element>) {
        let (l, c) = (self.layout.borrow().clone(), self.controls.borrow().clone());
        let text = |out: &mut Vec<Element>, id, role, name: &str, r: RectF| {
            if !name.is_empty() {
                out.push(Element {
                    level: 1,
                    ..Element::new(id, 0, role, name, r.truncate())
                });
            }
        };
        let window = |out: &mut Vec<Element>, id, hwnd: HWND, name: &str| {
            if !hwnd.is_invalid() {
                out.push(Element {
                    name: name.to_owned(),
                    ..Element::window(id, 0, hwnd, RectI::default())
                });
            }
        };
        text(out, 1, Role::Heading, &self.spec.heading, l.heading);
        text(out, 2, Role::Text, &self.spec.message, l.message);
        for (i, (&edit, &browse)) in (0i32..).zip(c.edits.iter().zip(&c.browse)) {
            window(out, 100 + i, edit, &self.spec.fields[i as usize].label);
            window(out, 200 + i, browse, "");
        }
        window(out, 300, c.mono, &self.spec.heading);
        if let Some(body) = &self.spec.body {
            let visible = body.controls().into_iter().filter(|&control| sys::is_visible(control));
            for (id, control) in (500i32..).zip(visible) {
                window(out, id, control, "");
            }
            text(out, 4, Role::Text, &body.note().0, l.note);
        }
        text(out, 3, Role::Text, &self.error.borrow(), l.error);
        for (id, &b) in (400i32..).zip(&c.buttons) {
            window(out, id, b, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_stay_reachable() {
        let work = RectI::new(0, 0, 1920, 1040);
        let owner = RectI::new(500, 100, 1300, 900);
        assert_eq!(position(Some(owner), (460, 200), work), (670, 300));
        // At the edges, and an owner whose place is far outside.
        assert_eq!(
            position(Some(RectI::new(1700, 900, 2500, 1700)), (460, 200), work),
            (1460, 840)
        );
        assert_eq!(
            position(Some(RectI::new(-32000, -32000, -31840, -31972)), (460, 200), work),
            (0, 0)
        );
        assert_eq!(position(None, (460, 200), work), (730, 280));
        assert_eq!(
            position(Some(owner), (460, 2000), work).1,
            0,
            "the heading, not the footer"
        );
    }

    #[test]
    fn values_and_folders() {
        assert_eq!(trimmed("  \"C:\\My Apps\\a.apk\"\t"), r"C:\My Apps\a.apk");
        assert_eq!(trimmed(" \" "), "");
        assert_eq!(start_folder(r"C:\a\b.json"), Some(PathBuf::from(r"C:\a")));
        assert_eq!(start_folder("https://example.com/x"), None);
        assert_eq!(start_folder(""), None);
    }

    #[test]
    fn the_layout_has_room_for_everything() {
        let spec = DialogSpec {
            heading: "Source".into(),
            message: "Where the release comes from.".into(),
            fields: vec![
                DialogField::default(),
                DialogField {
                    filter: vec![("JSON".into(), "*.json".into())],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        for dpi in [96, 144, 192] {
            let f = Fonts::new(dpi);
            let l = Layout::of(&spec, &f, false, 3);
            assert_eq!(l.width, f.f(460.0));
            assert!(l.browse[0].is_none());
            let browse = l.browse[1].unwrap();
            assert!((l.fields[0].right - browse.right).abs() < 0.01);
            assert!(l.fields[1].right < browse.left);
            assert!(l.message.bottom < l.labels[0].top && l.fields[1].bottom < l.error.top);
            assert!(l.error.bottom <= l.footer.top && l.footer.bottom == l.height);
            assert_eq!(l.buttons.len(), 3);
            assert!((l.buttons[2].right - (l.width - f.f(24.0))).abs() < 0.01);
            assert!(l.buttons[0].right < l.buttons[1].left && l.buttons[0].left > 0.0);
        }
    }

    #[test]
    fn the_body_gets_its_messages() {
        assert!(is_for_body(WM_APP + 1) && is_for_body(WM_DRAWITEM) && is_for_body(WM_ACTIVATE));
        assert!(!is_for_body(WM_PAINT) && !is_for_body(0xC001));
    }

    fn created(spec: DialogSpec) -> (Rc<Dialog>, HWND) {
        let dialog = Dialog::new(HWND::default(), spec);
        let hwnd = dialog.create().unwrap();
        (dialog, hwnd)
    }

    /// What the dialogs look like, hidden: text boxes, buttons and the drawn parts together.
    #[test]
    fn dialogs_are_drawn() {
        use crate::preview::{SHEETS, name, window};
        let _com = wsa_win::com::ComApartment::sta_gui();
        for at in SHEETS {
            // Created under the palette of the user's Windows; then as `refresh_theme` would.
            let show = |what: &str, spec: DialogSpec| {
                let (dialog, hwnd) = created(spec);
                theme::use_palette(at.1);
                theme::set_mica(false);
                dialog.fonts.set_dpi(at.0);
                let controls = dialog.controls.borrow().clone();
                set_explorer_theme(controls.mono);
                dialog.arrange(None);
                let picture = window(hwnd);
                picture.save(&name(what, at));
                sys::destroy(hwnd);
                picture
            };
            let fields = DialogSpec {
                heading: "Custom source".into(),
                message: "The address of a release's manifest.json, or a file on this PC. A long message \
                          wraps and the rest moves down."
                    .into(),
                fields: vec![
                    DialogField {
                        label: "Manifest".into(),
                        value: "https://example.com/wsa/manifest.json".into(),
                        filter: vec![("Manifest".into(), "*.json".into())],
                        ..Default::default()
                    },
                    DialogField {
                        label: "Folder".into(),
                        cue: "Where it goes".into(),
                        ..Default::default()
                    },
                ],
                extra: "Reset".into(),
                ..Default::default()
            };
            let picture = show("dialog-fields", fields);
            let (base, accent) = (if at.1 { 0x20_2020 } else { 0xF3_F3F3 }, 0x1F_8F55);
            assert_eq!(picture.at(picture.width / 2, 60), base);
            assert!(picture.count(accent) > 1000, "the OK button");
            let danger = DialogSpec {
                heading: "Uninstall everything?".into(),
                message: "Android's data is deleted too.".into(),
                ok: "Uninstall".into(),
                danger: true,
                ..Default::default()
            };
            show("dialog-danger", danger);
            let term = |term: &str, text: &str| HelpEntry::Term {
                term: term.into(),
                text: text.into(),
            };
            let help = DialogSpec {
                heading: "Command line".into(),
                help: vec![
                    HelpEntry::Title("WSA-Rust 0.5.0".into()),
                    HelpEntry::Text("WSA-Rust.exe <command> [options]".into()),
                    HelpEntry::Heading("Installation".into()),
                    term(
                        "install [--folder <f>]",
                        "Installs or updates Android. ".repeat(5).trim(),
                    ),
                    term(
                        "uninstall [--everything] [--yes]",
                        "Removes it, and asks before it does. ".repeat(4).trim(),
                    ),
                    term("status", "What is installed."),
                ],
                width: 720,
                cancel_button: false,
                ..Default::default()
            };
            show("dialog-help", help);
        }
    }

    #[test]
    fn a_dialog_runs_its_life() {
        let _com = wsa_win::com::ComApartment::sta_gui();
        let spec = DialogSpec {
            heading: "Rename".into(),
            fields: vec![DialogField {
                label: "Name".into(),
                value: " \"old\" ".into(),
                ..Default::default()
            }],
            extra: "Reset".into(),
            validate: Some(Box::new(|v| (v[0] == "old").then(|| "Choose another name".to_owned()))),
            ..Default::default()
        };
        let (dialog, hwnd) = created(spec);
        let mut all = Vec::new();
        dialog.access_elements(&mut all);
        let names: Vec<(i32, &str)> = all.iter().map(|e| (e.id, e.name.as_str())).collect();
        assert_eq!(names, [(1, "Rename"), (100, "Name"), (400, ""), (401, ""), (402, "")]);
        let press = |id: u32| {
            // SAFETY: WM_COMMAND with the id of a button of ours.
            unsafe { sys::send(hwnd, WM_COMMAND, id as usize, sys::child(hwnd, id).0 as isize) }
        };
        press(OK);
        assert!(dialog.result.borrow().is_none(), "the value is refused");
        assert_eq!(*dialog.error.borrow(), "Choose another name");
        all.clear();
        dialog.access_elements(&mut all);
        assert!(all.iter().any(|e| e.id == 3));
        let edit = dialog.controls.borrow().edits[0];
        sys::set_window_text(edit, "new");
        press(OK);
        let result = dialog.result.take().unwrap();
        assert_eq!((result.choice, result.values), (Choice::Ok, vec!["new".to_owned()]));
        press(EXTRA);
        assert_eq!(dialog.result.take().unwrap().choice, Choice::Extra);

        // Enter presses the button with the focus, else OK.
        // SAFETY: plain query.
        let enter = || unsafe { sys::send(hwnd, DM_GETDEFID, 0, 0) } as usize;
        assert_eq!(win::hiword(enter()), DC_HASDEFID);
        sys::set_focus(edit);
        assert_eq!(win::loword(enter()), OK);
        sys::set_focus(sys::child(hwnd, CANCEL));
        assert!(sys::has_focus(sys::child(hwnd, CANCEL)));
        assert_eq!(win::loword(enter()), CANCEL);

        assert!(dialog.result.borrow().is_none());
        sys::destroy(hwnd);
        assert_eq!(dialog.result.take().unwrap().choice, Choice::Cancel, "a loop would end");
        assert_eq!(Rc::strong_count(&dialog), 1);
    }

    /// The modal loop, on a desktop nobody sees: what Enter, Tab and Esc do.
    #[test]
    fn the_keyboard_answers_a_question() {
        use crate::preview::on_hidden_desktop;
        use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_TAB};
        use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WS_OVERLAPPEDWINDOW};

        struct Owner {
            keys: RefCell<Vec<VIRTUAL_KEY>>,
            enabled: Cell<bool>,
        }
        impl Handler for Owner {
            fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
                if msg.id != WM_TIMER {
                    return None;
                }
                self.enabled.set(sys::is_enabled(msg.hwnd));
                let next = self.keys.borrow_mut().pop();
                if let Some(key) = next {
                    sys::post(sys::focus(), WM_KEYDOWN, usize::from(key.0), 0);
                }
                Some(0)
            }
        }
        // The keys, last first. The focus starts on Cancel.
        let questions: [(&[VIRTUAL_KEY], bool, bool); 4] = [
            (&[VK_RETURN], true, false), // Cancel has the focus: Enter is Cancel, not OK
            (&[VK_ESCAPE], true, false),
            (&[VK_RETURN, VK_TAB], true, true), // on to OK
            (&[VK_ESCAPE], false, true),        // only OK: Esc is OK too
        ];
        for (keys, cancel_button, yes) in questions {
            on_hidden_desktop(move || {
                let class = Class::<Owner>::register("WSARust.Test.DialogOwner", ClassLook::default()).unwrap();
                let owner = Rc::new(Owner {
                    keys: RefCell::new(keys.to_vec()),
                    enabled: Cell::new(true),
                });
                let with = Create {
                    style: WS_OVERLAPPEDWINDOW,
                    rect: RectI::new(50, 50, 800, 600),
                    ..Default::default()
                };
                let hwnd = class.create(&owner, &with).unwrap();
                sys::show_active(hwnd);
                sys::set_timer(hwnd, 1, std::time::Duration::from_millis(40));
                let spec = DialogSpec {
                    heading: "Sure?".into(),
                    cancel_button,
                    danger: true,
                    ..Default::default()
                };
                assert_eq!(run(hwnd, spec).choice == Choice::Ok, yes, "{keys:?}");
                assert!(!owner.enabled.get(), "the owner is disabled meanwhile");
                assert!(sys::is_enabled(hwnd), "and enabled again");
                sys::destroy(hwnd);
            });
        }
    }
}
