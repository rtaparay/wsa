// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the USB dialog knows ([`Model`]), what that means for its controls ([`View`]) and how the
//! parts it draws itself look (`Update`, `Cells`, `PaintControl` and the `WM_DRAWITEM` of
//! `legacy/src/gui/UsbDialog.cpp`). No window here.
use crate::nls::shown;
use wsa_gui::button::draw_list_selection;
use wsa_gui::d2d::{Align, Canvas, Font};
use wsa_gui::geom::RectF;
use wsa_gui::{icon, text, theme};
use wsa_lang::ids::{
    IDS_APK_CONNECTING, IDS_SYS_READING, IDS_UNKNOWN, IDS_USB_CONNECTED, IDS_USB_DESCRIPTION, IDS_USB_EMPTY,
    IDS_USB_FAILED, IDS_USB_OFFLINE, IDS_USB_PORT, IDS_USB_SHOW_ALL, IDS_USB_START_WSA, IDS_USB_TYPE,
};
use wsa_usb::{Device, Kind, State, Status};

/// A device of the inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub device: Device,
    /// Its original driver can be put back.
    pub backup: bool,
}

impl Entry {
    /// It can be connected to Android.
    pub fn supported(&self) -> bool {
        !self.device.path.is_empty() && wsa_usb::can_attach(self.device.kind)
    }

    /// There is something to do with it.
    pub fn useful(&self) -> bool {
        self.supported() || self.device.kind == Kind::NeedsDriver || self.backup
    }

    /// The columns' texts.
    pub fn cells(&self) -> [String; 4] {
        let d = &self.device;
        let (name, location) = (shown(&d.name), shown(&d.location));
        [
            if name.is_empty() { text::get(IDS_UNKNOWN) } else { name },
            if location.is_empty() { "—".into() } else { location },
            if d.vid == 0 {
                "—".into()
            } else {
                format!("{:04X}:{:04X}", d.vid, d.pid)
            },
            text::get(wsa_usb::label(d.kind)),
        ]
    }

    /// The same device in a later inventory: by its path, or its instance when it has none.
    pub fn same(&self, other: &Entry) -> bool {
        wsa_usb::public_id(&self.device) == wsa_usb::public_id(&other.device)
    }
}

/// What the dialog knows.
#[derive(Debug, Clone, Default)]
pub(super) struct Model {
    pub inventory: Vec<Entry>,
    /// The rows of the list.
    pub rows: Vec<Entry>,
    pub status: Status,
    /// WSA runs.
    pub running: bool,
    /// A worker runs.
    pub busy: bool,
    /// Why the last operation failed. It stays until the user does something or a device is
    /// connected: the changes of the devices that follow a failure must not wipe it away.
    pub error: Option<String>,
}

impl Model {
    /// A device is connected to Android, or on its way.
    pub fn active(&self) -> bool {
        matches!(self.status.state, State::Connected | State::Connecting)
    }
}

/// The button for drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DriverButton {
    /// Puts the original driver back; else switches to WinUSB.
    pub restore: bool,
    pub enabled: bool,
}

/// How the controls stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct View {
    /// The list and the check box.
    pub choose: bool,
    pub driver: Option<DriverButton>,
    /// The main button disconnects; else it connects.
    pub disconnect: bool,
    /// The main button.
    pub action: bool,
    pub note: String,
    pub caution: bool,
}

impl View {
    pub fn of(m: &Model, selected: Option<usize>) -> Self {
        let state = m.status.state;
        let active = m.active();
        let idle = matches!(state, State::Idle | State::Failed);
        let selected = selected.and_then(|i| m.rows.get(i));
        let driver = selected
            .filter(|e| e.backup || e.device.kind == Kind::NeedsDriver)
            .map(|e| DriverButton {
                restore: e.backup,
                enabled: !active && !m.busy,
            });
        let can_connect = idle && m.running && selected.is_some_and(Entry::supported);
        let note = if m.busy {
            text::get(IDS_SYS_READING)
        } else if let Some(error) = &m.error {
            error.clone()
        } else if active {
            let note = text::get(if state == State::Connected {
                IDS_USB_CONNECTED
            } else {
                IDS_APK_CONNECTING
            });
            let path = &m.status.path;
            match m.inventory.iter().find(|e| !path.is_empty() && e.device.path == *path) {
                Some(attached) => format!("{}\n{note}", attached.cells()[0]),
                None => note,
            }
        } else if !m.running {
            text::get(IDS_USB_START_WSA)
        } else if state == State::Offline {
            text::get(IDS_USB_OFFLINE)
        } else if state == State::Failed {
            text::get(IDS_USB_FAILED)
        } else if m.rows.is_empty() {
            text::get(IDS_USB_EMPTY)
        } else {
            selected.map_or_else(String::new, |e| {
                let [name, location, ids, _] = e.cells();
                format!("{name}   ·   {location}   ·   {ids}")
            })
        };
        Self {
            choose: !active && !m.busy,
            driver,
            disconnect: active,
            action: !m.busy && (active || can_connect),
            note,
            caution: m.error.is_some() || matches!(state, State::Failed | State::Offline) || !m.running,
        }
    }
}

/// The columns' names.
pub(super) fn columns() -> [String; 4] {
    [
        text::get(IDS_USB_DESCRIPTION),
        text::get(IDS_USB_PORT),
        "VID:PID".into(),
        text::get(IDS_USB_TYPE),
    ]
}

pub(super) fn draw_check_box(c: &mut Canvas<'_>, r: RectF, checked: bool, focus: bool) {
    let (f, p) = (c.fonts(), theme::palette());
    let y = ((r.bottom - f.f(15.0)) / 2.0).round();
    let mark = RectF::new(1.0, y, 1.0 + f.f(15.0), y + f.f(15.0));
    c.fill(mark, if checked { p.accent } else { p.control }, f.f(4.0));
    c.stroke(mark, if checked { p.accent } else { p.text3 }, f.f(4.0), 1.0);
    if checked {
        c.icon(icon::CHECK, mark, Font::IconSmall, p.on_accent);
    }
    let label = RectF::new(f.f(23.0), 0.0, r.right, r.bottom);
    c.text(&text::get(IDS_USB_SHOW_ALL), label, Font::Body, p.text, Align::Left);
    if focus {
        c.stroke(r.inset(1.0, 1.0), p.text2, f.f(4.0), 1.0);
    }
}

/// The list's header. `cells`: its columns.
pub(super) fn draw_header(c: &mut Canvas<'_>, r: RectF, cells: &[RectF; 4]) {
    let (f, p) = (c.fonts(), theme::palette());
    c.fill(r, p.card, 0.0);
    for (i, (label, cell)) in columns().iter().zip(cells).enumerate() {
        let place = RectF {
            left: cell.left + f.f(if i == 0 { 15.0 } else { 6.0 }),
            ..*cell
        };
        c.text(label, place, Font::Strong, p.text2, Align::Left);
    }
    let y = r.bottom - 0.5;
    c.line((0.0, y), (r.right, y), p.card_stroke, 1.0);
}

/// How a row of the list is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct RowState {
    pub selected: bool,
    /// The list has the keyboard.
    pub focused: bool,
    pub hot: bool,
}

/// A row of the list. `widths`: its columns.
pub(super) fn draw_row(c: &mut Canvas<'_>, row: RectF, entry: &Entry, widths: [i32; 4], state: RowState) {
    let (f, p) = (c.fonts(), theme::palette());
    let available = entry.supported();
    c.clear(theme::base());
    c.fill(row, p.card, 0.0);
    let accent = if available { p.accent_text } else { p.text3 };
    let inner = row.inset(f.f(5.0), f.f(1.0));
    draw_list_selection(c, inner, state.selected, state.focused, state.hot, accent);
    let mut left = row.left;
    for (i, (value, width)) in entry.cells().iter().zip(widths).enumerate() {
        let right = left + width as f32;
        let place = RectF::new(
            left + f.f(if i == 0 { 15.0 } else { 6.0 }),
            row.top,
            right - f.f(4.0),
            row.bottom,
        );
        let color = match i {
            _ if !available => p.text2,
            0 => p.text,
            3 => p.accent_text,
            _ => p.text2,
        };
        let font = if i == 0 { Font::Body } else { Font::Caption };
        c.text(value, place, font, color, Align::Left);
        left = right;
    }
}
