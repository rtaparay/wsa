// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The USB devices dialog: port of `legacy/src/gui/UsbDialog.{h,cpp}`. The background host owns the
//! transfer; this dialog reads its state and the inventory, and sends requests: connect a device to
//! Android, give it back, switch a device's driver to WinUSB and back.
//!
//! Everything slow runs on a worker, one thing at a time: an operation if there is one, then the state
//! of the host, WSA and the devices ([`Probe`]). `view` says what that means for the controls and
//! draws them, `controls` holds the calls on the native ones.

mod controls;
#[cfg(test)]
mod tests;
mod view;

use self::controls::{DeviceWatch, List, Scheme};
use self::view::{Entry, Model, RowState, View, columns, draw_check_box, draw_header, draw_row};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{HDC, HFONT};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ICC_LISTVIEW_CLASSES, LVN_ITEMCHANGED, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED, SM_CXVSCROLL, WM_ACTIVATE, WM_APP,
    WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DEVICECHANGE, WM_DRAWITEM, WM_ERASEBKGND, WM_MEASUREITEM,
    WM_NOTIFY, WM_PAINT, WM_PRINTCLIENT,
};
use wsa_gui::d2d::{self, Canvas, Font, SharedFonts};
use wsa_gui::dialogs::{self, DialogBody, DialogSpec, EXTRA, OK};
use wsa_gui::gdi::{self, Brush};
use wsa_gui::geom::{RectI, mul_div};
use wsa_gui::win::{self, Handler, Msg};
use wsa_gui::work::{EventWatch, Inbox, Worker};
use wsa_gui::{sys, text, theme};
use wsa_lang::ids::{
    IDS_CLOSE, IDS_USB_CONFIRM, IDS_USB_CONNECT, IDS_USB_DISCONNECT, IDS_USB_DRIVER_NOTICE, IDS_USB_FAILED,
    IDS_USB_HINT, IDS_USB_NOTICE, IDS_USB_REFRESH, IDS_USB_RESTORE_DRIVER, IDS_USB_SHOW_ALL, IDS_USB_SWITCH_DRIVER,
    IDS_USB_TITLE,
};
use wsa_usb::{Device, Kind, State, Status};
use wsa_win::com::ComApartment;

/// The host signalled a change.
const WM_CHANGED: u32 = WM_APP + 51;
/// The worker's probe waits in the inbox.
const WM_PROBED: u32 = WM_APP + 52;
// The controls (`IDC_USB_*` of `resources/resource.h`).
const LIST: u32 = 4203;
const SHOW_ALL: u32 = 4206;
const DRIVER: u32 = 4207;
/// The height of the controls' area, DIP.
const HEIGHT: i32 = 224;
/// The list's columns, shares of its width.
const WEIGHTS: [i32; 4] = [41, 21, 15, 23];

/// What the dialog asks of the host and of Windows. Slow: called on its worker only.
trait UsbSystem: Send + Sync {
    /// The named event the host signals when its state changed.
    fn changed_event(&self) -> String {
        wsa_usb::USB_CHANGED_EVENT.to_owned()
    }
    fn devices(&self) -> Vec<Device>;
    fn has_driver_backup(&self, device: &Device) -> bool;
    /// The host's bridge.
    fn status(&self) -> Status;
    fn wsa_runs(&self) -> bool;
    fn connect(&self, device: &Device) -> bool;
    fn disconnect(&self) -> bool;
    fn switch_driver(&self, device: &Device) -> wsa_core::Result<()>;
    fn restore_driver(&self, device: &Device) -> wsa_core::Result<()>;
}

/// This PC.
struct Windows;

impl UsbSystem for Windows {
    fn devices(&self) -> Vec<Device> {
        wsa_usb::enumerate()
    }
    fn has_driver_backup(&self, device: &Device) -> bool {
        wsa_usb::has_driver_backup(device)
    }
    fn status(&self) -> Status {
        wsa_usb::query()
    }
    fn wsa_runs(&self) -> bool {
        wsa_hyperv::find_wsa_vm().is_some()
    }
    fn connect(&self, device: &Device) -> bool {
        wsa_usb::connect(device)
    }
    fn disconnect(&self) -> bool {
        wsa_usb::disconnect()
    }
    fn switch_driver(&self, device: &Device) -> wsa_core::Result<()> {
        wsa_usb::switch_driver(device)
    }
    fn restore_driver(&self, device: &Device) -> wsa_core::Result<()> {
        wsa_usb::restore_driver(device)
    }
}

/// What a worker found, and the error of the operation it did first.
struct Probe {
    inventory: Vec<Entry>,
    status: Status,
    running: bool,
    error: Option<String>,
    /// The user wanted it; else something changed.
    asked: bool,
}

/// What the worker does first; its error, ready to show.
type Operation = Box<dyn FnOnce(&dyn UsbSystem) -> Option<String> + Send>;

/// What a [`Painter`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Header,
    CheckBox,
    /// Only the list's background, where there are no rows: its own GDI one shows white on Mica.
    List,
}

/// Draws a native control on the same surface as the rest of the dialog.
struct Painter {
    part: Part,
    fonts: SharedFonts,
}

impl Painter {
    fn attach(control: HWND, part: Part, fonts: &SharedFonts) {
        let painter = Self {
            part,
            fonts: fonts.clone(),
        };
        win::subclass(control, 1, Rc::new(painter));
    }

    fn paint(&self, control: HWND, dc: HDC) {
        let (f, client) = (self.fonts.get(), sys::client_rect(control));
        // Asked before drawing: a paint sends no messages.
        let (checked, focus) = match self.part {
            Part::CheckBox => (controls::is_checked(control), controls::shows_focus(control)),
            Part::Header | Part::List => (false, false),
        };
        let cells = match self.part {
            Part::Header => [0, 1, 2, 3].map(|i| controls::header_cell(control, i)),
            Part::CheckBox | Part::List => Default::default(),
        };
        let r = client.to_f();
        let draw = |c: &mut Canvas<'_>| {
            c.clear(theme::base());
            match self.part {
                Part::CheckBox => draw_check_box(c, r, checked, focus),
                Part::Header => draw_header(c, r, &cells),
                Part::List => c.fill(r, theme::palette().card, 0.0),
            }
        };
        d2d::paint(dc, client, &f, draw, None);
    }
}

impl Handler for Painter {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        match (msg.id, self.part) {
            (WM_ERASEBKGND, Part::List) => self.paint(msg.hwnd, HDC(msg.wparam as *mut _)),
            (WM_ERASEBKGND, _) => {}
            (WM_PAINT, Part::Header | Part::CheckBox) => {
                gdi::with_paint(msg.hwnd, |dc| self.paint(msg.hwnd, dc));
                return Some(0);
            }
            (WM_PRINTCLIENT, Part::Header | Part::CheckBox) => {
                self.paint(msg.hwnd, HDC(msg.wparam as *mut _));
                return Some(0);
            }
            _ => return None,
        }
        Some(1)
    }
}

/// The controls of the dialog and what they show.
struct Session {
    system: Arc<dyn UsbSystem>,
    window: Cell<HWND>,
    list: Cell<List>,
    filter: Cell<HWND>,
    driver: Cell<HWND>,
    fonts: SharedFonts,
    model: RefCell<Model>,
    note: RefCell<(String, bool)>,
    background: RefCell<Brush>,
    /// The list is being filled: its notifications say nothing.
    populating: Cell<bool>,
    /// Something changed while a worker ran.
    again: Cell<bool>,
    /// What the user asked for while a worker ran.
    queued: RefCell<Option<Operation>>,
    /// The control that lost the keyboard when it was disabled, and the one it fell to.
    focus_lost: Cell<(HWND, HWND)>,
    inbox: Inbox<Probe>,
    worker: RefCell<Option<Worker>>,
    changed: RefCell<Option<EventWatch>>,
    devices: RefCell<Option<DeviceWatch>>,
    #[cfg(test)]
    watch: Option<tests::Watch>,
}

impl Session {
    fn new(system: Arc<dyn UsbSystem>) -> Self {
        Self {
            system,
            window: Cell::default(),
            list: Cell::default(),
            filter: Cell::default(),
            driver: Cell::default(),
            fonts: SharedFonts::new(96),
            model: RefCell::default(),
            note: RefCell::default(),
            background: RefCell::new(background()),
            populating: Cell::new(false),
            again: Cell::new(false),
            queued: RefCell::new(None),
            focus_lost: Cell::default(),
            inbox: Inbox::new(WM_PROBED),
            worker: RefCell::new(None),
            changed: RefCell::new(None),
            devices: RefCell::new(None),
            #[cfg(test)]
            watch: None,
        }
    }

    /// Puts the controls as the model says.
    fn update(&self) {
        let (window, list) = (self.window.get(), self.list.get());
        let selected = list.selected();
        let view = View::of(&self.model.borrow(), selected);
        let (filter, driver, action) = (self.filter.get(), self.driver.get(), sys::child(window, OK));
        let label = if view.disconnect {
            IDS_USB_DISCONNECT
        } else {
            IDS_USB_CONNECT
        };
        sys::set_window_text(action, &text::get(label));
        if let Some(button) = view.driver {
            sys::set_window_text(driver, &driver_title(button.restore));
        }
        let before = sys::focus();
        sys::enable_control(window, list.0, view.choose);
        sys::enable_control(window, filter, view.choose);
        sys::enable_control(window, driver, view.driver.is_some_and(|b| b.enabled));
        sys::enable_control(window, action, view.action);
        sys::show(driver, view.driver.is_some());
        self.keep_focus(before);
        self.note.replace((view.note, view.caution));
        sys::invalidate(window);
    }

    /// A control that is disabled (for a worker, or while a device is connected) loses the keyboard.
    /// It gets it back once it is enabled, unless the user went on to another one meanwhile.
    /// `before`: what had the keyboard before this update.
    fn keep_focus(&self, before: HWND) {
        let now = sys::focus();
        let (mut lost, mut fell_to) = self.focus_lost.get();
        if before != now {
            if lost.is_invalid() || before != fell_to {
                lost = before;
            }
            fell_to = now;
        }
        if lost.is_invalid() || now != fell_to {
            return self.focus_lost.set(Default::default());
        }
        let back = sys::is_enabled(lost) && sys::is_visible(lost);
        self.focus_lost
            .set(if back { Default::default() } else { (lost, fell_to) });
        if back {
            sys::set_focus(lost);
        }
    }

    fn selected(&self) -> Option<Entry> {
        let row = self.list.get().selected()?;
        self.model.borrow().rows.get(row).cloned()
    }

    /// Fills the list; the device selected stays so.
    fn populate(&self) {
        let (list, prior) = (self.list.get(), self.selected());
        let all = controls::is_checked(self.filter.get());
        let inventory = self.model.borrow().inventory.clone();
        self.populating.set(true);
        list.clear();
        let mut rows: Vec<Entry> = Vec::new();
        for entry in inventory.into_iter().filter(|e| all || e.useful()) {
            if list.add(rows.len(), &entry.cells()) {
                rows.push(entry);
            }
        }
        let selected = prior.and_then(|prior| rows.iter().position(|e| e.same(&prior)));
        self.model.borrow_mut().rows = rows;
        if let Some(row) = selected {
            list.select(row);
        }
        self.populating.set(false);
        self.update();
    }

    /// Reads everything again, after `operation` if there is one. `asked`: the user wants it.
    fn work(&self, operation: Option<Operation>, asked: bool) {
        if self.model.borrow().busy {
            // Closing the confirmation activates this window, and activation starts a refresh:
            // Connect or a driver switch must run right after it, not get lost.
            if operation.is_some() {
                self.queued.replace(operation);
            } else {
                self.again.set(true);
            }
            return;
        }
        {
            let mut model = self.model.borrow_mut();
            model.busy = true;
            if asked {
                model.error = None;
            }
        }
        self.update();
        if let Some(before) = self.worker.take() {
            before.join(); // it posted its probe as its last step
        }
        let (system, out) = (Arc::clone(&self.system), self.inbox.outbox());
        let worker = Worker::spawn("usb", move |_| {
            let _com = ComApartment::mta();
            let error = operation.and_then(|operation| operation(&*system));
            let (status, running) = (system.status(), system.wsa_runs());
            let entry = |device: Device| Entry {
                backup: system.has_driver_backup(&device),
                device,
            };
            let mut inventory: Vec<Entry> = system.devices().into_iter().map(entry).collect();
            inventory.sort_by_key(|e| !e.supported()); // stable: those that can be connected first
            out.post(Probe {
                inventory,
                status,
                running,
                error,
                asked,
            });
        });
        if worker.is_none() {
            self.model.borrow_mut().busy = false;
            self.update();
        }
        self.worker.replace(worker);
    }

    fn probed(&self, probe: Probe) {
        {
            let mut model = self.model.borrow_mut();
            model.busy = false;
            model.running = probe.running;
            model.status = probe.status;
            model.inventory = probe.inventory;
            if probe.asked || model.active() {
                model.error = probe.error;
            }
        }
        self.populate();
        #[cfg(test)]
        if let Some(watch) = &self.watch {
            watch(self);
        }
        let (next, again) = (self.queued.take(), self.again.take());
        if next.is_some() {
            self.work(next, true);
        } else if again {
            self.work(None, false);
        }
    }

    /// The main button.
    fn act(&self) {
        let (busy, active, state, running) = {
            let model = self.model.borrow();
            (model.busy, model.active(), model.status.state, model.running)
        };
        if busy {
            return;
        }
        let failed = |ok: bool| (!ok).then(|| text::get(IDS_USB_FAILED));
        if active {
            return self.work(Some(Box::new(move |system| failed(system.disconnect()))), true);
        }
        let Some(entry) = self.selected().filter(Entry::supported) else {
            return;
        };
        if !running || state == State::Offline {
            return;
        }
        let [name, location, ids, _] = entry.cells();
        let message = format!("{name}\n{location}   ·   {ids}\n\n{}", text::get(IDS_USB_NOTICE));
        let (heading, connect) = (text::get(IDS_USB_CONFIRM), text::get(IDS_USB_CONNECT));
        if dialogs::confirm(self.window.get(), &heading, &message, &connect, false) {
            let device = entry.device;
            self.work(Some(Box::new(move |system| failed(system.connect(&device)))), true);
        }
    }

    fn change_driver(&self) {
        let (busy, active) = {
            let model = self.model.borrow();
            (model.busy, model.active())
        };
        let Some(entry) = self.selected() else { return };
        let restore = entry.backup;
        if busy || active || (!restore && entry.device.kind != Kind::NeedsDriver) {
            return;
        }
        let title = driver_title(restore);
        let message = format!("{}\n\n{}", entry.cells()[0], text::get(IDS_USB_DRIVER_NOTICE));
        if dialogs::confirm(self.window.get(), &title, &message, &title, false) {
            let operation = move |system: &dyn UsbSystem| {
                let changed = if restore {
                    system.restore_driver(&entry.device)
                } else {
                    system.switch_driver(&entry.device)
                };
                changed.err().map(|e| text::render(&e))
            };
            self.work(Some(Box::new(operation)), true);
        }
    }

    fn draw_item(&self, item: &DRAWITEMSTRUCT) {
        let (list, row) = (self.list.get(), item.itemID as usize);
        let Some(entry) = self.model.borrow().rows.get(row).cloned() else {
            return;
        };
        let r = RectI::new(
            item.rcItem.left,
            item.rcItem.top,
            sys::client_rect(list.0).right,
            item.rcItem.bottom,
        );
        let widths = [0, 1, 2, 3].map(|i| list.column_width(i));
        let state = RowState {
            selected: item.itemState.0 & ODS_SELECTED.0 != 0,
            focused: sys::has_focus(list.0),
            hot: list.hot() == Some(row),
        };
        let draw = |c: &mut Canvas<'_>| draw_row(c, r.to_f(), &entry, widths, state);
        d2d::paint(item.hDC, r, &self.fonts.get(), draw, None);
    }

    fn command(&self, id: u32, code: u32) -> Option<isize> {
        match (id, code) {
            (SHOW_ALL, BN_CLICKED) => self.populate(),
            (DRIVER, BN_CLICKED) => self.change_driver(),
            (SHOW_ALL | DRIVER, _) => {}
            (EXTRA, _) => self.work(None, true),
            (OK, _) => {
                if sys::is_enabled(sys::child(self.window.get(), OK)) {
                    self.act();
                }
            }
            _ => return None,
        }
        Some(0)
    }

    /// The DPI the controls are laid out for.
    fn dpi(&self) -> u32 {
        #[cfg(test)]
        if let Some(dpi) = tests::DPI.get() {
            return dpi;
        }
        sys::dpi(self.window.get())
    }

    /// The colours the native controls keep.
    fn set_theme(&self) {
        let (list, dark, p) = (self.list.get(), theme::dark_theme(), theme::palette());
        self.background.replace(background());
        controls::set_scheme(self.filter.get(), Scheme::Explorer, dark);
        controls::set_scheme(self.driver.get(), Scheme::Explorer, dark);
        controls::set_scheme(list.0, Scheme::Explorer, dark);
        controls::set_scheme(list.header(), Scheme::Header, dark);
        list.set_colors(p.text.to_colorref(), theme::gdi_surface(p.card));
    }
}

fn background() -> Brush {
    Brush::solid(theme::palette().opaque_base.to_colorref())
}

fn driver_title(restore: bool) -> String {
    text::get(if restore {
        IDS_USB_RESTORE_DRIVER
    } else {
        IDS_USB_SWITCH_DRIVER
    })
}

impl DialogBody for Session {
    fn build(&self, dialog: HWND) {
        self.window.set(dialog);
        self.fonts.set_dpi(self.dpi());
        controls::round_window(dialog);
        let list = List::new(dialog, &text::get(IDS_USB_TITLE), &columns(), LIST);
        let filter = controls::check_box(dialog, &text::get(IDS_USB_SHOW_ALL), SHOW_ALL);
        self.list.set(list);
        self.filter.set(filter);
        self.driver.set(controls::push_button(dialog, "", DRIVER));
        self.set_theme();
        Painter::attach(list.header(), Part::Header, &self.fonts);
        Painter::attach(filter, Part::CheckBox, &self.fonts);
        Painter::attach(list.0, Part::List, &self.fonts);
        self.inbox.attach(dialog);
        self.changed
            .replace(EventWatch::new(&self.system.changed_event(), dialog, WM_CHANGED).ok());
        self.devices.replace(DeviceWatch::new(dialog));
        self.work(None, true);
    }

    fn layout(&self, bounds: RectI, font: HFONT) {
        self.fonts.set_dpi(self.dpi());
        let (f, list) = (self.fonts.get(), self.list.get());
        let (filter, driver) = (self.filter.get(), self.driver.get());
        for control in [list.0, list.header(), filter, driver] {
            controls::set_font(control, font);
        }
        let (width, line) = (bounds.width(), f.s(24));
        let header = sys::window_rect(list.header()).height();
        let height = (bounds.height() - line - f.s(6)).min(header + 6 * f.s(27));
        sys::place(
            list.0,
            RectI::new(bounds.left, bounds.top, bounds.right, bounds.top + height),
        );
        controls::round_control(list.0, width, height, f.s(16)); // 8 DIP radius, as on the main cards
        let text_width = |id: u32| f.text_width(Font::Body, &text::get(id)) as i32;
        let top = bounds.bottom - line;
        let filter_width = width.min(text_width(IDS_USB_SHOW_ALL) + f.s(32));
        sys::place(
            filter,
            RectI::new(bounds.left, top, bounds.left + filter_width, bounds.bottom),
        );
        let driver_width = text_width(IDS_USB_SWITCH_DRIVER).max(text_width(IDS_USB_RESTORE_DRIVER)) + f.s(30);
        sys::place(
            driver,
            RectI::new(bounds.right - driver_width, top, bounds.right, bounds.bottom),
        );
        let available = width - sys::metric(SM_CXVSCROLL, f.dpi()) - 2;
        for (i, weight) in WEIGHTS.into_iter().enumerate() {
            list.set_column_width(i, mul_div(available, weight, 100));
        }
    }

    fn handle(&self, msg: &Msg) -> Option<isize> {
        match msg.id {
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let (dc, control) = msg.control_color()?;
                if control != self.filter.get() && control != self.driver.get() {
                    return None;
                }
                let p = theme::palette();
                gdi::set_text_colors(dc, p.text.to_colorref(), p.opaque_base.to_colorref());
                return Some(self.background.borrow().get().0 as isize);
            }
            WM_CHANGED => self.work(None, false),
            WM_PROBED => {
                while let Some(probe) = self.inbox.next() {
                    self.probed(probe);
                }
            }
            WM_DEVICECHANGE => {
                let changes = [DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED];
                if changes.contains(&(msg.wparam as u32)) {
                    self.work(None, false);
                }
                return None;
            }
            WM_ACTIVATE => {
                if msg.activated() == Some(true) && !self.list.get().0.is_invalid() {
                    self.work(None, false);
                }
                return None;
            }
            WM_MEASUREITEM if msg.wparam == LIST as usize => {
                msg.set_item_size(0, self.fonts.get().s(27) as u32);
                return Some(1);
            }
            WM_DRAWITEM if msg.wparam == LIST as usize => {
                self.draw_item(&msg.draw_item()?);
                return Some(1);
            }
            WM_NOTIFY => {
                let from = msg.notify()?;
                if from.hwndFrom == self.list.get().0 && from.code == LVN_ITEMCHANGED && !self.populating.get() {
                    self.update();
                }
                return None;
            }
            WM_COMMAND => {
                let (id, code, _) = msg.command()?;
                return self.command(id, code);
            }
            _ => return None,
        }
        Some(0)
    }

    fn theme_changed(&self) {
        self.set_theme();
    }

    fn controls(&self) -> Vec<HWND> {
        vec![self.list.get().0, self.filter.get(), self.driver.get()]
    }

    fn note(&self) -> (String, bool) {
        self.note.borrow().clone()
    }

    fn height(&self) -> i32 {
        HEIGHT
    }
}

/// `ShowUsbDialog`: modal, over `owner`, until the user closes it. Call it on the owner's thread, in an
/// STA, with no borrow of the owner's state alive: the owner gets messages meanwhile. Connecting and
/// the drivers need an elevated process (the main window's). An operation still running when the
/// dialog is closed is waited for.
pub fn show_usb_dialog(owner: HWND) {
    show(owner, Session::new(Arc::new(Windows)));
}

fn show(owner: HWND, session: Session) {
    crate::sys::common_controls(ICC_LISTVIEW_CLASSES);
    let spec = DialogSpec {
        heading: text::get(IDS_USB_TITLE),
        message: text::get(IDS_USB_HINT),
        extra: text::get(IDS_USB_REFRESH),
        ok: text::get(IDS_USB_CONNECT),
        cancel: text::get(IDS_CLOSE),
        width: 720,
        body: Some(Rc::new(session)),
        ..Default::default()
    };
    let _ = dialogs::run(owner, spec);
}
