// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What screen readers find in the window and what they are told - the status line as it changes, a
//! job's phase and every tenth of its progress: port of `legacy/src/gui/MainWindowAccess.cpp`.
use crate::ids;
use crate::layout;
use crate::model::{self, Job};
use crate::window::MainWindow;
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::HWND;
use wsa_apk::format_bytes;
use wsa_core::config::PRODUCT;
use wsa_core::progress::Progress;
use wsa_gui::access::{Action, Content, Element, Role, Speech};
use wsa_gui::geom::{RectF, RectI};
use wsa_gui::{button, sys, text};
use wsa_lang::ids::*;

// Element ids. The window's child windows (the buttons, the log, the apps panel): CHILD + control id.
const MENU_BAR: i32 = 1;
const RELEASE: i32 = 2;
const TITLE: i32 = 3;
const INSTALLED: i32 = 4;
const META: i32 = 5;
const FOLDER: i32 = 6;
const DOWNLOAD: i32 = 7;
const PROGRESS: i32 = 8;
const STATUS: i32 = 9;
const SYSTEM: i32 = 10;
const SYSTEM_HEADING: i32 = 11;
const COMPONENTS: i32 = 12;
const COMPONENTS_HEADING: i32 = 13;
const COMPONENT_LIST: i32 = 14;
const COMPONENTS_EMPTY: i32 = 15;
const MENU_FIRST: i32 = 100;
const SYSTEM_ROW_FIRST: i32 = 200;
const COMPONENT_FIRST: i32 = 300;
pub const CHILD: i32 = 10_000;

fn labeled(label: u32, value: &str) -> String {
    format!("{}: {value}", text::get(label))
}

fn number(index: usize) -> i32 {
    i32::try_from(index).unwrap_or(i32::MAX)
}

/// Puts the elements of one window into a list, in reading order.
struct Tree<'a> {
    window: &'a MainWindow,
    out: &'a mut Vec<Element>,
}

impl Tree<'_> {
    fn add(&mut self, id: i32, parent: i32, role: Role, name: impl Into<String>, r: RectF) -> &mut Element {
        let at = self.out.len();
        self.out.push(Element::new(id, parent, role, name, r.round()));
        &mut self.out[at]
    }

    /// A child window at its place in the reading order, while it is shown.
    fn child(&mut self, parent: i32, control: u32, child: HWND) {
        if !sys::is_visible(child) {
            return;
        }
        let r = sys::window_rect(child);
        let (left, top) = sys::to_client(self.window.hwnd.get(), (r.left, r.top));
        let r = RectI::new(left, top, left + r.width(), top + r.height());
        self.out
            .push(Element::window(CHILD + control.cast_signed(), parent, child, r));
    }

    fn button(&mut self, parent: i32, id: u32) {
        self.child(parent, id, self.window.child(id));
    }
}

impl Content for MainWindow {
    fn access_elements(&self, out: &mut Vec<Element>) {
        let f = self.fonts.get();
        let l = self.layout.get();
        let model = self.model.borrow();
        let mut t = Tree { window: self, out };

        // The menu bar and the buttons on its line, left to right; the apps panel (beside the cards, at
        // the right) right after "Apps", which opens it.
        t.add(MENU_BAR, 0, Role::MenuBar, PRODUCT, self.menu.bounds());
        let open = self.menu.open_menu();
        for (i, menu) in self.menu.menus().into_iter().enumerate() {
            let item = t.add(MENU_FIRST + number(i), MENU_BAR, Role::MenuItem, menu.label, menu.rect);
            if let Some(key) = menu.mnemonic {
                item.access_key = format!("Alt+{}", key.to_uppercase());
            }
            item.invoke = true;
            item.expanded = Some(open == Some(i));
        }
        t.button(0, ids::APPS);
        t.child(0, ids::APPS_PANEL, self.apps.hwnd());
        t.button(0, ids::UPDATE_APP);
        t.button(0, ids::SUPPORT);

        // The release card.
        let release = text::get(IDS_CARD_RELEASE);
        t.add(RELEASE, 0, Role::Group, release.clone(), l.release_card);
        t.add(TITLE, RELEASE, Role::Heading, release, l.title).level = 1;
        t.add(INSTALLED, RELEASE, Role::Text, model.installed_text(), l.title);
        t.add(META, RELEASE, Role::Text, model.release_text(), l.meta);
        t.button(RELEASE, ids::SOURCE_MENU);
        let folder = labeled(IDS_LABEL_FOLDER, &model.folder.display().to_string());
        t.add(FOLDER, RELEASE, Role::Text, folder, l.row_folder);
        t.button(RELEASE, ids::CHANGE_FOLDER);
        let download = labeled(IDS_LABEL_DOWNLOAD, &model.summary_text());
        t.add(DOWNLOAD, RELEASE, Role::Text, download, l.row_download);
        t.button(RELEASE, ids::BT_TOGGLE);
        let progress = text::get(IDS_ACC_PROGRESS);
        t.add(PROGRESS, RELEASE, Role::ProgressBar, progress, l.progress)
            .percent = self.progress_percent();
        let status = self.status.borrow().1.clone();
        if !status.is_empty() {
            t.add(STATUS, RELEASE, Role::Text, status, l.status);
        }
        t.button(RELEASE, ids::CANCEL);
        t.button(RELEASE, ids::LAUNCH);
        t.button(RELEASE, ids::INSTALL);

        // This PC: "label: value", what the installation changes as the description.
        let heading = text::get(IDS_CARD_SYSTEM);
        let heading_at = layout::heading(&f, l.system_card);
        t.add(SYSTEM, 0, Role::Group, heading.clone(), l.system_card);
        t.add(SYSTEM_HEADING, SYSTEM, Role::Heading, heading, heading_at).level = 2;
        for (i, row) in model.rows().into_iter().enumerate() {
            let r = l.system_row(&f, i);
            let name = labeled(row.label, &row.value);
            let e = t.add(SYSTEM_ROW_FIRST + number(i), SYSTEM, Role::Text, name, r);
            e.help = row.note;
            e.offscreen = r.bottom > l.system_card.bottom;
        }
        t.button(SYSTEM, ids::REGISTER);

        // Components.
        let heading = text::get(IDS_CARD_COMPONENTS);
        let heading_at = layout::heading(&f, l.components_card);
        t.add(COMPONENTS, 0, Role::Group, heading.clone(), l.components_card);
        t.add(
            COMPONENTS_HEADING,
            COMPONENTS,
            Role::Heading,
            heading.clone(),
            heading_at,
        )
        .level = 2;
        let first = l.component_row(&f, 0);
        if model.manifest.is_none() {
            let rest = RectF {
                bottom: layout::inner(&f, l.components_card).bottom,
                ..first
            };
            let empty = text::get(IDS_COMPONENTS_EMPTY);
            t.add(COMPONENTS_EMPTY, COMPONENTS, Role::Text, empty, rest);
        } else {
            let end = l.components_card.bottom - f.f(6.0);
            let list = RectF { bottom: end, ..first };
            t.add(COMPONENT_LIST, COMPONENTS, Role::List, heading, list);
            let count = number(model.plan.items.len());
            for (i, (component, state)) in model.components().enumerate() {
                let name = format!(
                    "{}, {}, {}",
                    model::component_name(&component.id),
                    format_bytes(component.packed_size),
                    text::get(state)
                );
                let r = l.component_row(&f, i);
                let id = COMPONENT_FIRST + number(i);
                let e = t.add(id, COMPONENT_LIST, Role::ListItem, name, r);
                e.position = number(i) + 1;
                e.count = count;
                e.offscreen = r.bottom > end;
            }
        }

        // The log.
        t.button(0, ids::EXPAND);
        t.child(0, ids::LOG, self.log.hwnd());
    }

    fn access_action(self: Rc<Self>, id: i32, action: Action, _: &str) {
        // A menu on the bar opens as with Alt and its letter (with its first item highlighted).
        let menu = usize::try_from(id - MENU_FIRST).ok();
        let menu = menu.filter(|&menu| menu < self.menu.menus().len());
        if let (Some(menu), Action::Invoke | Action::Expand) = (menu, action) {
            self.menu.open(self.hwnd.get(), menu, true);
        }
    }
}

impl MainWindow {
    /// What the buttons say besides their text: a state, a note.
    pub fn describe_buttons(&self) {
        let describe = |id, what: fn(&MainWindow, &mut Element)| {
            let window: Weak<MainWindow> = self.me.clone();
            button::describe(self.child(id), move |e| {
                if let Some(window) = window.upgrade() {
                    what(&window, e);
                }
            });
        };
        // "Source: GitHub releases · rtaparay/wsa", a button that opens a menu.
        describe(ids::SOURCE_MENU, |_, e| {
            e.name = labeled(IDS_LABEL_SOURCE, &e.name);
            e.expanded = Some(false);
        });
        describe(ids::CHANGE_FOLDER, |w, e| {
            let folder = w.model.borrow().folder.display().to_string();
            e.help = labeled(IDS_LABEL_FOLDER, &folder);
        });
        describe(ids::BT_TOGGLE, |w, e| {
            e.toggled = Some(w.model.borrow().bluetooth.running);
        });
        describe(ids::APPS, |w, e| e.toggled = Some(w.apps.is_open()));
        describe(ids::EXPAND, |w, e| e.expanded = Some(w.log_visible.get()));
    }

    /// A toggle or the expander changed (Bluetooth, Apps, Log).
    pub fn button_state_changed(&self, id: u32) {
        let on = match id {
            ids::EXPAND => self.log_visible.get(),
            ids::APPS => self.apps.is_open(),
            _ => self.model.borrow().bluetooth.running,
        };
        button::with_access(self.child(id), |access| {
            if id == ids::EXPAND {
                access.expand_changed(0, on);
            } else {
                access.toggle_changed(0, on);
            }
        });
        if id != ids::BT_TOGGLE {
            self.access.children_changed(0); // the log or the apps panel came or went
        }
    }

    /// 0..100, below 0 without a value.
    pub fn progress_percent(&self) -> f64 {
        if self.job.get() != Job::None {
            let permille = self.progress.borrow().permille;
            return if permille >= 0 {
                f64::from(permille) / 10.0
            } else {
                -1.0
            };
        }
        if self.failed.get() == Some(false) { 100.0 } else { -1.0 }
    }

    /// A job's phase as it begins, then every tenth of the way; the bar's value for those who follow it.
    pub fn announce_progress(&self, p: &Progress) {
        let percent = if p.permille >= 0 { p.permille / 10 } else { -1 };
        let tenth = if percent >= 0 { percent / 10 } else { -1 };
        let phase = text::render(&p.phase);
        let before = self.spoken.borrow().clone();
        let mut now = before.clone();
        now.percent = percent;
        let mut say = None;
        if phase != before.phase && !phase.is_empty() {
            say = Some(if percent >= 0 {
                format!("{phase}, {percent}%")
            } else {
                format!("{phase}\u{2026}")
            });
            (now.phase, now.tenth) = (phase, tenth);
        } else if tenth > before.tenth {
            now.tenth = tenth;
            say = Some(format!("{}%", tenth * 10));
        }
        self.spoken.replace(now);
        if percent >= 0 && percent != before.percent {
            let before = f64::from(before.percent.max(0));
            self.access.percent_changed(PROGRESS, before, f64::from(percent));
        }
        if let Some(say) = say {
            self.access.announce(&say, Speech::Progress);
        }
    }
}
