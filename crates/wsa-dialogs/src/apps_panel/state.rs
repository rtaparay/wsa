// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the panel shows and where: the apps, the rows of the list (sections and the apps that match
//! the filter), the selection, the layout, hit testing, what can be done, and what screen readers
//! find. No window here: [`super::AppsPanel`] applies it to one.
use super::AppAction;
use super::system::Loaded;
use crate::nls;
use std::path::PathBuf;
use wsa_gui::access::{Element, Role};
use wsa_gui::d2d::{Font, Fonts};
use wsa_gui::geom::{RectF, RectI};
use wsa_gui::scroll::Scroller;
use wsa_gui::text;
use wsa_lang::ids::{
    IDS_ACC_MORE, IDS_APPS_ALL, IDS_APPS_BUILTIN, IDS_APPS_DROP, IDS_APPS_LOADING, IDS_APPS_NO_MATCH, IDS_APPS_NONE,
    IDS_APPS_OFFLINE, IDS_APPS_SEARCH, IDS_APPS_TITLE, IDS_APPS_UNKNOWN, IDS_APPS_USER, IDS_CLOSE, IDS_MI_APP_LAUNCH,
    IDS_MI_APP_UNINSTALL, IDS_MI_APPS_REFRESH,
};

/// The longest filter, UTF-16 units.
pub(super) const MAX_FILTER: usize = 40;

// Layout, DIP
pub(super) const PAD: f32 = 16.0;
const HEADER_H: f32 = 56.0;
const SEARCH_H: f32 = 34.0;
const SECTION_H: f32 = 34.0;
pub(super) const ROW_H: f32 = 52.0;
pub(super) const ICON: i32 = 32;
const ACTION: f32 = 30.0;
const DROP_H: f32 = 64.0;
/// The main window's cards.
pub(super) const CORNER: f32 = 8.0;

// Screen readers' element ids. An app: ACC_APP + 4 * a slot from its package (the same app keeps its
// id when the list is read again), its buttons +1 open, +2 uninstall, +3 more.
const ACC_HEADING: i32 = 1;
pub(super) const ACC_REFRESH: i32 = 2;
pub(super) const ACC_CLOSE: i32 = 3;
pub(super) const ACC_SEARCH: i32 = 4;
const ACC_NOTE: i32 = 5;
pub(super) const ACC_LIST: i32 = 6;
const ACC_EMPTY: i32 = 7;
pub(super) const ACC_DROP: i32 = 8;
const ACC_SECTION: i32 = 10;
const ACC_APP: i32 = 0x10000;
const ACC_SLOTS: u32 = 0x1F_FFFF;

/// An Android app.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct App {
    pub package: String,
    pub label: String,
    /// WSA's Start menu entry, empty: no launcher entry.
    pub shortcut: PathBuf,
    /// Installed by the user: can be uninstalled.
    pub user: bool,
    /// Premultiplied BGRA, `icon_px` square; 0: no icon.
    pub icon: Vec<u8>,
    pub icon_px: u32,
    /// An action in progress ("Uninstalling…").
    pub busy: String,
}

impl App {
    /// With a label fit to show: the package stands in for none.
    pub fn new(package: &str, label: &str) -> Self {
        let label = nls::shown(label);
        Self {
            package: package.to_owned(),
            label: if label.is_empty() { package.to_owned() } else { label },
            ..Default::default()
        }
    }

    /// WSA can open it.
    pub fn opens(&self) -> bool {
        !self.shortcut.as_os_str().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    /// The user's apps.
    User,
    /// Android's own.
    BuiltIn,
    /// Not known which.
    All,
}

impl Section {
    pub fn title(self) -> String {
        text::get(match self {
            Self::User => IDS_APPS_USER,
            Self::BuiltIn => IDS_APPS_BUILTIN,
            Self::All => IDS_APPS_ALL,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RowKind {
    /// A section's header, and how many apps it shows.
    Section(Section, usize),
    /// Index of the app.
    App(usize),
}

/// `top` is in the list's content, pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Row {
    pub kind: RowKind,
    pub top: f32,
    pub height: f32,
}

/// What is under the mouse; the numbers are rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Hit {
    #[default]
    None,
    Row(usize),
    Launch(usize),
    Uninstall(usize),
    More(usize),
    Refresh,
    Close,
    Search,
    Drop,
}

impl Hit {
    /// The app's row hit, on a button of it or beside.
    pub fn row(self) -> Option<usize> {
        match self {
            Self::Row(row) | Self::Launch(row) | Self::Uninstall(row) | Self::More(row) => Some(row),
            _ => None,
        }
    }
}

/// An app's buttons by their place, 0 the rightmost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slot {
    More = 0,
    Uninstall = 1,
    Launch = 2,
}

/// Where the parts are, client pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Parts {
    pub header: RectF,
    pub refresh: RectF,
    pub close: RectF,
    pub search: RectF,
    pub note: RectF,
    pub list: RectF,
    pub drop: RectF,
}

#[derive(Debug, Default)]
pub(super) struct State {
    /// Sorted by label.
    pub apps: Vec<App>,
    pub rows: Vec<Row>,
    pub loading: bool,
    pub loaded: bool,
    /// Asked again while a load ran.
    pub reload_pending: bool,
    /// An uninstallation or a data clearing runs (one at a time).
    pub managing: bool,
    /// See [`Loaded`].
    pub live: bool,
    pub known: bool,
    pub filter: String,
    pub focused: bool,
    /// Index of an app's row.
    pub selected: Option<usize>,
    pub hot: Hit,
    pub scroll: Scroller,
    pub parts: Parts,
}

impl State {
    /// Why the list may not be what Android has now; empty when it is.
    pub fn note(&self) -> String {
        if !self.loaded || self.live {
            return String::new();
        }
        text::get(if self.known { IDS_APPS_OFFLINE } else { IDS_APPS_UNKNOWN })
    }

    /// What stands in an empty list.
    pub fn empty_text(&self) -> String {
        if !self.loaded {
            text::get(IDS_APPS_LOADING)
        } else if self.filter.is_empty() {
            text::get(IDS_APPS_NONE)
        } else {
            text::format(IDS_APPS_NO_MATCH, &[&self.filter])
        }
    }

    /// Places the parts in a panel `width` x `height` pixels big.
    pub fn layout(&mut self, f: &Fonts, width: f32, height: f32) {
        let p = f.f(PAD);
        let mut l = Parts {
            header: RectF::new(0.0, 0.0, width, f.f(HEADER_H)),
            ..Default::default()
        };
        let b = f.f(32.0);
        let by = (l.header.bottom - b) / 2.0 + f.f(2.0);
        let right = width - p + f.f(6.0);
        l.close = RectF::new(right - b, by, right, by + b);
        let right = l.close.left - f.f(2.0);
        l.refresh = RectF::new(right - b, by, right, by + b);
        l.search = RectF::new(p, l.header.bottom, width - p, l.header.bottom + f.f(SEARCH_H));
        let mut y = l.search.bottom;
        let note = self.note();
        l.note = RectF::new(p, y, width - p, y);
        if !note.is_empty() {
            l.note.top = y + f.f(10.0);
            l.note.bottom = l.note.top + f.text_height(Font::Caption, &note, width - 2.0 * p);
            y = l.note.bottom;
        }
        l.drop = RectF::new(p, height - p - f.f(DROP_H), width - p, height - p);
        let top = y + f.f(10.0);
        l.list = RectF::new(0.0, top, width, top.max(l.drop.top - f.f(10.0)));
        self.parts = l;
        self.scroll.view = l.list.height();
        self.scroll.clamp();
    }

    fn matches(&self, app: &App) -> bool {
        self.filter.is_empty() || nls::contains(&app.label, &self.filter) || nls::contains(&app.package, &self.filter)
    }

    /// The rows for the apps and the filter. The app selected stays so while it shows.
    pub fn build_rows(&mut self, f: &Fonts) {
        let selected = self.selected_app().map(|a| a.package.clone());
        let mut y = 0.0;
        let mut rows = Vec::new();
        let sections: &[Section] = if self.known {
            &[Section::User, Section::BuiltIn]
        } else {
            &[Section::All]
        };
        for &section in sections {
            let belongs = |a: &App| match section {
                Section::User => a.user,
                Section::BuiltIn => !a.user,
                Section::All => true,
            };
            let shown = |i: &usize| belongs(&self.apps[*i]) && self.matches(&self.apps[*i]);
            let items: Vec<usize> = (0..self.apps.len()).filter(shown).collect();
            if items.is_empty() {
                continue;
            }
            let mut add = |kind, height| {
                rows.push(Row { kind, top: y, height });
                y += height;
            };
            add(RowKind::Section(section, items.len()), f.f(SECTION_H));
            for i in items {
                add(RowKind::App(i), f.f(ROW_H));
            }
        }
        self.rows = rows;
        self.scroll.content = y + f.f(8.0);
        self.scroll.clamp();
        self.selected = selected.and_then(|package| self.row_of_package(&package));
    }

    fn row_of_package(&self, package: &str) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.app_at(i).is_some_and(|a| a.package == package))
    }

    /// The app of a row; None for a section's header.
    pub fn app_at(&self, row: usize) -> Option<&App> {
        match self.rows.get(row)?.kind {
            RowKind::App(app) => self.apps.get(app),
            RowKind::Section(..) => None,
        }
    }

    pub fn selected_app(&self) -> Option<&App> {
        self.app_at(self.selected?)
    }

    /// Selects an app's row; true when another one was.
    pub fn select(&mut self, f: &Fonts, row: usize, ensure_visible: bool) -> bool {
        if self.app_at(row).is_none() {
            return false;
        }
        if ensure_visible {
            self.ensure_visible(f, row);
        }
        self.selected.replace(row) != Some(row)
    }

    pub fn ensure_visible(&mut self, f: &Fonts, row: usize) {
        let Some(r) = self.rows.get(row).copied() else { return };
        // The section's header comes along when its first app is shown.
        let first = row > 0 && self.app_at(row - 1).is_none();
        let top = if first { r.top - f.f(SECTION_H) } else { r.top };
        self.scroll.ensure_visible(top, r.top + r.height);
    }

    /// Selects the app `steps` apps down (negative: up), stopping at the ends; true when the
    /// selection changed.
    pub fn step(&mut self, f: &Fonts, steps: isize) -> bool {
        let apps: Vec<usize> = (0..self.rows.len()).filter(|&row| self.app_at(row).is_some()).collect();
        let Some(last) = apps.len().checked_sub(1) else {
            return false;
        };
        let at = match self.selected.and_then(|row| apps.iter().position(|&r| r == row)) {
            Some(at) => at.saturating_add_signed(steps).min(last),
            // None yet: the first one down is the first app, the first one up the last.
            None if steps < 0 => last.saturating_sub(steps.unsigned_abs() - 1),
            None => (steps.unsigned_abs().max(1) - 1).min(last),
        };
        self.select(f, apps[at], true)
    }

    /// The filter changed: the first match is selected.
    pub fn filter_changed(&mut self, f: &Fonts) {
        self.selected = None;
        self.build_rows(f);
        self.scroll.offset = 0.0;
        self.step(f, 1);
    }

    /// Adds typed or pasted text to the filter, without control characters, as far as it fits.
    pub fn add_to_filter(&mut self, text: &str) -> bool {
        let before = self.filter.len();
        let mut room = MAX_FILTER.saturating_sub(self.filter.encode_utf16().count());
        for c in text.chars().filter(|c| !c.is_control()) {
            if c.len_utf16() > room {
                break;
            }
            room -= c.len_utf16();
            self.filter.push(c);
        }
        self.filter.len() != before
    }

    /// The apps as read: an action in progress keeps showing, and so does the selection.
    pub fn apply(&mut self, f: &Fonts, loaded: Loaded, (width, height): (f32, f32)) {
        let keep = self.selected_app().map(|a| a.package.clone());
        let before = std::mem::replace(&mut self.apps, loaded.apps);
        for app in &mut self.apps {
            if let Some(old) = before.iter().find(|old| old.package == app.package) {
                app.busy.clone_from(&old.busy);
            }
        }
        (self.live, self.known, self.loaded) = (loaded.live, loaded.known, true);
        self.layout(f, width, height);
        self.selected = None; // its row's number is of the apps before
        self.build_rows(f);
        self.selected = keep.and_then(|package| self.row_of_package(&package));
        if self.selected.is_none() {
            self.step(f, 1);
        }
    }

    /// The list as Windows' integer rectangles have it.
    pub fn list_rect(&self) -> RectI {
        self.parts.list.truncate()
    }

    /// A row's top in the window.
    pub fn row_top(&self, row: &Row) -> f32 {
        self.parts.list.top + row.top - self.scroll.offset
    }

    pub fn action_rect(&self, f: &Fonts, row_top: f32, row_height: f32, slot: Slot) -> RectF {
        let s = f.f(ACTION);
        let right = self.parts.list.right - f.f(18.0) - slot as u8 as f32 * (s + f.f(2.0));
        let mid = row_top + row_height / 2.0;
        RectF::new(right - s, mid - s / 2.0, right, mid + s / 2.0)
    }

    /// Where the menu of an app opens: at its "More" button.
    pub fn menu_point(&self, f: &Fonts, row: usize) -> Option<(i32, i32)> {
        let row = self.rows.get(row)?;
        let r = self
            .action_rect(f, self.row_top(row), row.height, Slot::More)
            .truncate();
        Some((r.left, r.bottom))
    }

    pub fn hit_test(&self, f: &Fonts, (x, y): (i32, i32)) -> Hit {
        let (x, y) = (x as f32, y as f32);
        let p = &self.parts;
        for (part, hit) in [
            (p.refresh, Hit::Refresh),
            (p.close, Hit::Close),
            (p.search, Hit::Search),
            (p.drop, Hit::Drop),
        ] {
            if part.contains(x, y) {
                return hit;
            }
        }
        if !p.list.contains(x, y) {
            return Hit::None;
        }
        let under = |row: &Row| {
            let top = self.row_top(row);
            y >= top && y < top + row.height
        };
        let Some(row) = self.rows.iter().position(under) else {
            return Hit::None;
        };
        let Some(app) = self.app_at(row) else { return Hit::None };
        let r = self.rows[row];
        let on = |slot| self.action_rect(f, self.row_top(&r), r.height, slot).contains(x, y);
        if app.busy.is_empty() {
            if on(Slot::More) {
                return Hit::More(row);
            }
            if app.user && on(Slot::Uninstall) {
                return Hit::Uninstall(row);
            }
            if app.opens() && on(Slot::Launch) {
                return Hit::Launch(row);
            }
        }
        Hit::Row(row)
    }

    /// `AppsPanel::Can`.
    pub fn can(&self, action: AppAction) -> bool {
        if action == AppAction::Refresh {
            return !self.loading;
        }
        let Some(app) = self.selected_app() else { return false };
        let idle = app.busy.is_empty();
        match action {
            AppAction::Launch => app.opens() && idle,
            AppAction::Uninstall => app.user && idle && !self.managing,
            AppAction::ClearData => idle && !self.managing,
            AppAction::Shortcut | AppAction::ForLaunch => app.opens(),
            AppAction::Store | AppAction::CopyName => true,
            AppAction::Refresh => false, // above
        }
    }

    /// Each app's element id, from its package. Two packages in one slot: the later one (by label)
    /// moves on.
    fn app_ids(&self) -> Vec<i32> {
        let mut taken = std::collections::HashSet::new();
        let slot = |package: &str| {
            let hash = package
                .bytes()
                .fold(0x811C_9DC5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
            ACC_APP + 4 * (hash % ACC_SLOTS) as i32
        };
        self.apps
            .iter()
            .map(|app| {
                let mut id = slot(&app.package);
                while !taken.insert(id) {
                    id += 4;
                }
                id
            })
            .collect()
    }

    /// The element of the app selected.
    pub fn selected_id(&self) -> Option<i32> {
        match self.rows.get(self.selected?)?.kind {
            RowKind::App(app) => self.app_ids().get(app).copied(),
            RowKind::Section(..) => None,
        }
    }

    /// The app's row an element belongs to, and which part of it: 0 the app itself, else a button.
    pub fn row_of_element(&self, id: i32) -> Option<(usize, i32)> {
        let part = (id >= ACC_APP).then(|| (id - ACC_APP) % 4)?;
        let app = self.app_ids().iter().position(|&base| base == id - part)?;
        let row = self.rows.iter().position(|r| r.kind == RowKind::App(app))?;
        Some((row, part))
    }

    /// What screen readers find: the header, the search field, the list with its sections, the drop area.
    pub fn elements(&self, f: &Fonts, out: &mut Vec<Element>) {
        let p = &self.parts;
        let element = |id, parent, role, name: String, r: RectF| Element::new(id, parent, role, name, r.round());
        let button = |id, parent, name: u32, r: RectF| Element {
            invoke: true,
            ..element(id, parent, Role::Button, text::get(name), r)
        };
        let mut title = text::get(IDS_APPS_TITLE);
        if self.loaded {
            title = format!("{title} ({})", self.apps.len());
        }
        let heading = RectF::new(f.f(PAD), p.header.top, p.refresh.left, p.header.bottom);
        out.push(Element {
            level: 1,
            ..element(ACC_HEADING, 0, Role::Heading, title, heading)
        });
        out.push(Element {
            enabled: !self.loading,
            ..button(ACC_REFRESH, 0, IDS_MI_APPS_REFRESH, p.refresh)
        });
        out.push(button(ACC_CLOSE, 0, IDS_CLOSE, p.close));
        out.push(Element {
            value: self.filter.clone(),
            editable: true,
            focusable: true,
            ..element(ACC_SEARCH, 0, Role::Edit, text::get(IDS_APPS_SEARCH), p.search)
        });
        let note = self.note();
        if !note.is_empty() {
            out.push(element(ACC_NOTE, 0, Role::Text, note, p.note));
        }
        out.push(Element {
            selectable: true,
            ..element(ACC_LIST, 0, Role::List, text::get(IDS_APPS_TITLE), p.list)
        });
        if self.rows.is_empty() {
            let r = RectF {
                bottom: p.list.top + f.f(60.0),
                ..p.list
            };
            out.push(element(ACC_EMPTY, ACC_LIST, Role::Text, self.empty_text(), r));
        }
        let ids = self.app_ids();
        let (mut group, mut position, mut count) = (ACC_LIST, 0, 0);
        for (i, row) in self.rows.iter().enumerate() {
            let top = self.row_top(row);
            let bottom = top + row.height;
            let index = match row.kind {
                RowKind::Section(section, apps) => {
                    group = ACC_SECTION + section as i32;
                    (position, count) = (0, apps as i32);
                    let r = RectF::new(p.list.left, top, p.list.right, bottom + apps as f32 * f.f(ROW_H));
                    let name = format!("{} ({apps})", section.title());
                    out.push(element(group, ACC_LIST, Role::Group, name, r));
                    continue;
                }
                RowKind::App(index) => index,
            };
            let (app, id) = (&self.apps[index], ids[index]);
            position += 1;
            let offscreen = bottom <= p.list.top || top >= p.list.bottom;
            let idle = app.busy.is_empty();
            let r = RectF::new(f.f(6.0), top, p.list.right - f.f(12.0), bottom);
            out.push(Element {
                help: app.package.clone(),
                status: app.busy.clone(),
                position,
                count,
                selectable: true,
                focusable: true,
                selected: self.selected == Some(i),
                invoke: app.opens() && idle,
                offscreen,
                ..element(id, group, Role::ListItem, app.label.clone(), r)
            });
            if !idle {
                continue;
            }
            // Its buttons (drawn under the mouse and on the selected app; Enter, Delete and the menu
            // key do the same).
            for (part, slot, name, shown) in [
                (1, Slot::Launch, IDS_MI_APP_LAUNCH, app.opens()),
                (2, Slot::Uninstall, IDS_MI_APP_UNINSTALL, app.user),
                (3, Slot::More, IDS_ACC_MORE, true),
            ] {
                if shown {
                    let r = self.action_rect(f, top, row.height, slot);
                    out.push(Element {
                        offscreen,
                        ..button(id + part, id, name, r)
                    });
                }
            }
        }
        out.push(button(ACC_DROP, 0, IDS_APPS_DROP, p.drop));
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
pub(super) mod state_tests;
