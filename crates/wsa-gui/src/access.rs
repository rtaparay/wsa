// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What screen readers (Narrator, NVDA, JAWS) find in a window: the element model of
//! `legacy/src/gui/Accessibility.h` (`Role`, `Action`, `Speech`, `Element`, `Content`). What the
//! windows draw themselves with Direct2D - the cards, the progress, the status line, the log, the
//! apps panel, the dialogs' texts, the menu bar - is invisible to them otherwise. A window
//! describes what it shows as a list of elements ([`Content`]); [`crate::uia::Window`] turns that
//! into UI Automation providers, answers `WM_GETOBJECT` and raises the events.
//!
//! The window's child windows (buttons, edit fields) keep their own providers. An element of role
//! [`Role::Window`] puts one of them at its place in the reading order.
use crate::geom::RectI;
use std::rc::Rc;
use windows::Win32::Foundation::HWND;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    Group,
    #[default]
    Text,
    Heading,
    ProgressBar,
    List,
    ListItem,
    MenuBar,
    MenuItem,
    Button,
    Edit,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Invoke,
    Expand,
    Collapse,
    Toggle,
    Select,
    Focus,
    ScrollIntoView,
    SetValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speech {
    /// A new status: the newest replaces one not read yet.
    Polite,
    /// A warning or an error: always read.
    Important,
    /// How far a job is: the newest replaces one not read yet.
    Progress,
}

/// One thing a window shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// > 0, unique in the window and kept while the element shows the same thing.
    pub id: i32,
    /// 0: the window itself.
    pub parent: i32,
    pub role: Role,
    /// Read first (Role::Window: empty keeps the control's own).
    pub name: String,
    /// Read after it: a package name, a note.
    pub help: String,
    /// What happens to it now ("Uninstalling…").
    pub status: String,
    /// Role::Edit: its text.
    pub value: String,
    /// "Alt+F".
    pub access_key: String,
    /// Client pixels of the window (Role::Window: its own rectangle).
    pub bounds: RectI,
    /// Role::Window: the child window placed here.
    pub hwnd: HWND,
    /// Role::Heading: 1, 2...
    pub level: i32,
    /// Role::ListItem: its place in its list or group (from 1), and how many.
    pub position: i32,
    pub count: i32,
    /// Role::ProgressBar: 0..100, below 0 while it has no value.
    pub percent: f64,
    pub focusable: bool,
    /// Role::ListItem: can be selected; Role::List: holds the selection.
    pub selectable: bool,
    pub selected: bool,
    pub enabled: bool,
    pub offscreen: bool,
    /// Content::access_action(Invoke) does what a click does.
    pub invoke: bool,
    /// Role::Edit: Content::access_action(SetValue).
    pub editable: bool,
    /// The window itself: a dialog, read whole as it opens.
    pub dialog: bool,
    /// Collapsed or expanded (the log's expander, a menu).
    pub expanded: Option<bool>,
    /// Off or on (a button that stays pressed while something is on).
    pub toggled: Option<bool>,
}

impl Default for Element {
    fn default() -> Self {
        Self {
            id: 0,
            parent: 0,
            role: Role::Text,
            name: String::new(),
            help: String::new(),
            status: String::new(),
            value: String::new(),
            access_key: String::new(),
            bounds: RectI::default(),
            hwnd: HWND::default(),
            level: 0,
            position: 0,
            count: 0,
            percent: -1.0,
            focusable: false,
            selectable: false,
            selected: false,
            enabled: true,
            offscreen: false,
            invoke: false,
            editable: false,
            dialog: false,
            expanded: None,
            toggled: None,
        }
    }
}

impl Element {
    /// An element with the common fields.
    #[must_use]
    pub fn new(id: i32, parent: i32, role: Role, name: impl Into<String>, bounds: RectI) -> Self {
        Self {
            id,
            parent,
            role,
            name: name.into(),
            bounds,
            ..Default::default()
        }
    }

    /// A child window at its place in the reading order.
    #[must_use]
    pub fn window(id: i32, parent: i32, hwnd: HWND, bounds: RectI) -> Self {
        Self {
            id,
            parent,
            role: Role::Window,
            hwnd,
            bounds,
            ..Default::default()
        }
    }
}

/// A window that describes what it shows. UI Automation calls arrive on the window's thread, so
/// the host reads its own state directly; what a screen reader asks to be done is posted back to
/// the window (a menu or a dialog must not run inside a call).
pub trait Content {
    /// The window itself; Role::Window (the default) keeps its own kind and name.
    fn access_root(&self, root: &mut Element) {
        let _ = root;
    }
    /// What the window shows, in reading order, a parent before its children.
    fn access_elements(&self, out: &mut Vec<Element>) {
        let _ = out;
    }
    /// The element that has the keyboard focus while the window has it; 0: the window itself.
    fn access_focus(&self) -> i32 {
        0
    }
    /// What a screen reader asked for, posted to the window's thread (id 0: the window itself).
    /// `value`: the new text of [`Action::SetValue`], else empty.
    fn access_action(self: Rc<Self>, id: i32, action: Action, value: &str) {
        let _ = (id, action, value);
    }
}

/// The element `id` of a list.
#[must_use]
pub fn find(all: &[Element], id: i32) -> Option<&Element> {
    all.iter().find(|e| e.id == id)
}

/// How many parents an element has (at most 64: a loop in the parents ends there).
#[must_use]
pub fn depth(all: &[Element], e: &Element) -> i32 {
    let mut depth = 0;
    let mut parent = e.parent;
    while parent != 0 && depth < 64 {
        parent = find(all, parent).map_or(0, |p| p.parent);
        depth += 1;
    }
    depth
}

/// `e` is `ancestor` itself's descendant (any element for ancestor 0).
#[must_use]
pub fn inside(all: &[Element], e: &Element, ancestor: i32) -> bool {
    if ancestor == 0 {
        return true;
    }
    let mut parent = e.parent;
    let mut guard = 0;
    while parent != 0 && guard < 64 {
        if parent == ancestor {
            return true;
        }
        parent = find(all, parent).map_or(0, |p| p.parent);
        guard += 1;
    }
    false
}

/// The selected items of list `list` (0: of the whole window).
#[must_use]
pub fn selection(all: &[Element], list: i32) -> Vec<&Element> {
    all.iter()
        .filter(|e| e.role == Role::ListItem && e.selected && inside(all, e, list))
        .collect()
}

/// The list an item is in (through its group, if it has one).
#[must_use]
pub fn list_of(all: &[Element], id: i32) -> Option<&Element> {
    let mut e = find(all, id)?;
    for _ in 0..64 {
        e = find(all, e.parent)?;
        if e.role == Role::List {
            return Some(e);
        }
    }
    None
}

/// The deepest element under a client point (not a child window, not off screen): what
/// `ElementProviderFromPoint` answers.
#[must_use]
pub fn at_point(all: &[Element], x: i32, y: i32) -> Option<&Element> {
    let mut best = None;
    let mut best_depth = -1;
    for e in all {
        if e.role == Role::Window || e.offscreen || !e.bounds.contains(x, y) {
            continue;
        }
        let d = depth(all, e);
        if d >= best_depth {
            best = Some(e);
            best_depth = d;
        }
    }
    best
}

/// Where `Navigate` goes from element `id` (0: the window itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Parent,
    NextSibling,
    PreviousSibling,
    FirstChild,
    LastChild,
}

/// The answer of `Navigate`: Some(0) is the window itself, None nothing (or unknown id).
#[must_use]
pub fn navigate(all: &[Element], id: i32, direction: Direction) -> Option<i32> {
    let (at, parent) = if id == 0 {
        (0, 0)
    } else {
        let at = all.iter().position(|e| e.id == id)?;
        (at, all[at].parent)
    };
    match direction {
        Direction::Parent => (id != 0).then_some(parent),
        Direction::NextSibling => {
            if id == 0 {
                return None;
            }
            all[at + 1..].iter().find(|e| e.parent == parent).map(|e| e.id)
        }
        Direction::PreviousSibling => {
            if id == 0 {
                return None;
            }
            all[..at].iter().rev().find(|e| e.parent == parent).map(|e| e.id)
        }
        Direction::FirstChild => all.iter().find(|e| e.parent == id).map(|e| e.id),
        Direction::LastChild => all.iter().rev().find(|e| e.parent == id).map(|e| e.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Vec<Element> {
        let r = RectI::new(0, 0, 100, 100);
        vec![
            Element::new(1, 0, Role::Group, "card", r),
            Element::new(2, 1, Role::Heading, "title", RectI::new(0, 0, 100, 20)),
            Element::new(3, 1, Role::List, "list", RectI::new(0, 20, 100, 100)),
            Element::new(4, 3, Role::ListItem, "a", RectI::new(0, 20, 100, 40)),
            Element::new(5, 3, Role::ListItem, "b", RectI::new(0, 40, 100, 60)),
            Element::new(6, 0, Role::Text, "status", RectI::new(0, 100, 100, 120)),
        ]
    }

    #[test]
    fn navigation() {
        let t = tree();
        assert_eq!(navigate(&t, 0, Direction::FirstChild), Some(1));
        assert_eq!(navigate(&t, 0, Direction::LastChild), Some(6));
        assert_eq!(navigate(&t, 0, Direction::Parent), None);
        assert_eq!(navigate(&t, 1, Direction::NextSibling), Some(6));
        assert_eq!(navigate(&t, 6, Direction::PreviousSibling), Some(1));
        assert_eq!(navigate(&t, 4, Direction::Parent), Some(3));
        assert_eq!(navigate(&t, 1, Direction::Parent), Some(0));
        assert_eq!(navigate(&t, 5, Direction::NextSibling), None);
        assert_eq!(navigate(&t, 99, Direction::Parent), None);
    }

    #[test]
    fn depth_and_point() {
        let mut t = tree();
        assert_eq!(depth(&t, &t[4]), 2);
        assert!(inside(&t, &t[4], 1));
        assert!(!inside(&t, &t[5], 1));
        assert_eq!(at_point(&t, 10, 45).map(|e| e.id), Some(5));
        assert_eq!(at_point(&t, 10, 5).map(|e| e.id), Some(2));
        assert_eq!(at_point(&t, 500, 500), None);
        t[4].selected = true;
        assert_eq!(selection(&t, 3).iter().map(|e| e.id).collect::<Vec<_>>(), [5]);
        assert!(selection(&t, 6).is_empty());
        assert_eq!(list_of(&t, 5).map(|e| e.id), Some(3));
        assert_eq!(list_of(&t, 6), None);
        // A loop in the parents does not hang.
        let mut looped = tree();
        looped[0].parent = 4;
        assert!(depth(&looped, &looped[4]) <= 64);
        looped[2].role = Role::Group;
        assert_eq!(list_of(&looped, 5), None);
    }
}
