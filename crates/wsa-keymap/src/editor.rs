// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The key map's editor: controls are added from a toolbar, dragged onto the game's buttons with the
//! mouse and given keys by pressing them. Port of the editor half of `legacy/src/keymap/Overlay.cpp`
//! (`LayoutToolbar`, `HelpText`, `MoreHelp`, `HitControl`, `FreeSpot`, `Do`, `Bind`, `Finish`, the mouse
//! messages, `EditorKey`, `EditorWheel`, `StepDurationMs`) as plain logic; [`crate::overlay`] feeds it
//! and draws it.
//!
//! Fixed against the C++ (and there too), K13: Delete pressed while a control was dragged (or clicked)
//! removed it with the drag still on, and the next mouse move or release used it past the end of the
//! list.

use crate::keys::{self, CTRL, SHIFT, key_matches, modifier_key, mouse_key, vk};
use crate::profile::{
    CAMERA_KEY, Control, ControlKind, DEFAULT_SKILL_RADIUS, DEFAULT_SKILL_RANGE, DEFAULT_SWIPE_MS, MAX_DURATION_MS,
    MAX_PERSPECTIVE, MAX_SKILL_RANGE, MAX_WALK_SPEED, MIN_PERSPECTIVE, MIN_SKILL_RANGE, MIN_SWIPE_DURATION_MS,
    MIN_WALK_SPEED, Point, Profile,
};
use crate::view::{Box2, Font, Spot, View};
use wsa_lang::ids::{
    IDS_CANCEL, IDS_KM_CHORD_HELP, IDS_KM_DELETE, IDS_KM_HELP, IDS_KM_HERO_HELP, IDS_KM_HINTS, IDS_KM_HOLD,
    IDS_KM_JOYSTICK, IDS_KM_JOYSTICK_HELP, IDS_KM_KEYS, IDS_KM_LOOK, IDS_KM_LOOK_HELP, IDS_KM_MOBA, IDS_KM_PRESS_DOWN,
    IDS_KM_PRESS_LEFT, IDS_KM_PRESS_RIGHT, IDS_KM_PRESS_UP, IDS_KM_SAVE, IDS_KM_SKILL, IDS_KM_SKILL_HELP,
    IDS_KM_SLANT_HELP, IDS_KM_SWIPE, IDS_KM_SWIPE_HELP, IDS_KM_TAP, IDS_KM_TAP_HELP, IDS_KM_WALK_HELP,
    IDS_KM_WALK_KEYS_HELP,
};

/// What opens and closes the editor (`session.rs`).
const EDITOR_KEYS: &str = "Ctrl+Shift+K";

/// A joystick's place when it is added.
const JOYSTICK_AT: Point = Point::new(0.16, 0.7);

/// The toolbar's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    AddTap,
    AddSwipe,
    AddJoystick,
    AddLook,
    AddMoba,
    AddSkill,
    Hints,
    Delete,
    Cancel,
    Save,
}

/// A button of the toolbar (`ToolButton`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolButton {
    pub rect: Box2,
    pub action: Action,
    pub text: String,
    pub enabled: bool,
    /// It has a box, checked or not.
    pub check: Option<bool>,
}

/// What a mouse press is on (`Hit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Nothing,
    Control(usize),
    /// The tip of a swipe's arrow.
    End(usize),
    /// The hero's figure.
    Hero,
    /// The chosen skill's range handle.
    Range(usize),
    /// The chosen skill's slant handle.
    Slant(usize),
}

impl Hit {
    fn index(self) -> Option<usize> {
        match self {
            Self::Control(i) | Self::End(i) | Self::Range(i) | Self::Slant(i) => Some(i),
            Self::Nothing | Self::Hero => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    what: Hit,
    from: (i32, i32),
    /// Where what is dragged was (a swipe's start too).
    origin: Point,
    /// Where a swipe's end was.
    end: Point,
    moved: bool,
    /// It was chosen already: a click gives it the left mouse button.
    was_chosen: bool,
}

/// What the overlay does after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    Redraw,
    /// The editor closes, saving or not.
    Close(bool),
}

/// The editor's state.
#[derive(Debug)]
pub(crate) struct Editor {
    profile: Profile,
    chosen: Option<usize>,
    /// The joystick key asked for: 0 up, 1 left, 2 down, 3 right.
    assign: Option<usize>,
    /// The hero's figure is chosen (no control is then).
    hero_chosen: bool,
    drag: Option<Drag>,
}

/// The next duration for a notch of the wheel: finer steps for short ones.
fn step_duration(current: i32, up: bool, allow_zero: bool) -> i32 {
    let least = if allow_zero { 0 } else { MIN_SWIPE_DURATION_MS };
    if up {
        if current <= 0 {
            return MIN_SWIPE_DURATION_MS;
        }
        let step = if current < 200 {
            10
        } else if current < 500 {
            20
        } else {
            50
        };
        return MAX_DURATION_MS.min((current / step + 1) * step);
    }
    if current <= MIN_SWIPE_DURATION_MS {
        return least;
    }
    let step = if current > 500 {
        50
    } else if current > 200 {
        20
    } else {
        10
    };
    let next = (current - 1) / step * step;
    if next < MIN_SWIPE_DURATION_MS { least } else { next }
}

impl Editor {
    pub(crate) fn new(profile: Profile) -> Self {
        Self {
            profile,
            chosen: None,
            assign: None,
            hero_chosen: false,
            drag: None,
        }
    }

    pub(crate) fn profile(&self) -> &Profile {
        &self.profile
    }

    pub(crate) fn chosen(&self) -> Option<usize> {
        self.chosen
    }

    pub(crate) fn chosen_control(&self) -> Option<&Control> {
        self.profile.controls.get(self.chosen?)
    }

    pub(crate) fn hero_chosen(&self) -> bool {
        self.hero_chosen
    }

    /// The chosen joystick's key asked for now.
    pub(crate) fn asked_key(&self) -> Option<usize> {
        self.assign
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The mouse is not the editor's any more: what was dragged stays where it is.
    pub(crate) fn cancel_drag(&mut self) {
        self.drag = None;
    }

    fn has(&self, kind: ControlKind) -> bool {
        self.profile.controls.iter().any(|c| c.kind == kind)
    }

    /// The toolbar, laid out over the game (`LayoutToolbar`).
    pub(crate) fn toolbar(&self, view: &View<'_>) -> Vec<ToolButton> {
        let walks = self
            .profile
            .controls
            .iter()
            .any(|c| c.kind == ControlKind::Joystick && c.walk != 0);
        let buttons = [
            (Action::AddTap, IDS_KM_TAP, true),
            (Action::AddSwipe, IDS_KM_SWIPE, true),
            (Action::AddJoystick, IDS_KM_JOYSTICK, !self.has(ControlKind::Joystick)),
            (Action::AddLook, IDS_KM_LOOK, !self.has(ControlKind::Look)),
            (Action::AddMoba, IDS_KM_MOBA, !walks),
            (Action::AddSkill, IDS_KM_SKILL, true),
            (Action::Hints, IDS_KM_HINTS, true),
            (Action::Delete, IDS_KM_DELETE, self.chosen.is_some()),
            (Action::Cancel, IDS_CANCEL, true),
            (Action::Save, IDS_KM_SAVE, true),
        ];
        const ADDS: usize = 6;
        let (pad, gap, height, margin) = (view.f(14.0), view.f(6.0), view.f(34.0), view.f(8.0));
        let mut toolbar: Vec<ToolButton> = buttons
            .into_iter()
            .enumerate()
            .map(|(i, (action, id, enabled))| {
                let name = view.text(id);
                let text = if i < ADDS { format!("+  {name}") } else { name };
                let check = (action == Action::Hints).then_some(self.profile.hints);
                let width = view.style.width(&text, Font::Body)
                    + 2.0 * pad
                    + if check.is_some() {
                        view.f(14.0) + view.f(8.0)
                    } else {
                        0.0
                    };
                ToolButton {
                    rect: Box2::new(0.0, 0.0, width, height),
                    action,
                    text,
                    enabled,
                    check,
                }
            })
            .collect();
        let row_width = |row: &[ToolButton]| {
            row.iter().map(|b| b.rect.right).sum::<f32>() + gap * row.len().saturating_sub(1) as f32
        };
        // One row when it fits the game, otherwise two: what adds controls, then the rest.
        let one_row = row_width(&toolbar) <= view.w - 2.0 * margin;
        let row_break = if one_row { toolbar.len() } else { ADDS };
        let (first, second) = toolbar.split_at_mut(row_break);
        let mut top = view.f(14.0);
        for row in [first, second] {
            let mut x = margin.max((view.w - row_width(row)) / 2.0);
            for b in row {
                let width = b.rect.right;
                b.rect = Box2::new(x, top, x + width, top + height);
                x += width + gap;
            }
            top += height + gap;
        }
        toolbar
    }

    /// What the chosen control does, maybe more lines about it, then the editor's keys.
    pub(crate) fn help(&self, view: &View<'_>) -> Vec<String> {
        let texts = view.texts;
        let mut lines = Vec::new();
        if self.hero_chosen {
            lines.push(texts.format(IDS_KM_HERO_HELP, &[&format!("{:.2}", self.profile.walk_speed)]));
        } else if let Some(c) = self.chosen_control() {
            lines.push(match c.kind {
                ControlKind::Tap => {
                    let length = if c.duration_ms > 0 {
                        format!("{} ms", c.duration_ms)
                    } else {
                        view.text(IDS_KM_HOLD)
                    };
                    texts.format(IDS_KM_TAP_HELP, &[&length])
                }
                ControlKind::Swipe => texts.format(IDS_KM_SWIPE_HELP, &[&swipe_duration(c)]),
                ControlKind::Joystick => view.text(match self.assign {
                    Some(0) => IDS_KM_PRESS_UP,
                    Some(1) => IDS_KM_PRESS_LEFT,
                    Some(2) => IDS_KM_PRESS_DOWN,
                    Some(_) => IDS_KM_PRESS_RIGHT,
                    None if c.walk != 0 => IDS_KM_WALK_HELP,
                    None => IDS_KM_JOYSTICK_HELP,
                }),
                ControlKind::Look => texts.format(
                    IDS_KM_LOOK_HELP,
                    &[&view.style.key_label(c.key), &format!("{:.1}", c.sensitivity)],
                ),
                ControlKind::Skill => texts.format(IDS_KM_SKILL_HELP, &[&format!("{:.2}", c.radius)]),
            });
            if c.kind == ControlKind::Skill {
                lines.push(texts.format(IDS_KM_SLANT_HELP, &[&format!("{:.2}", self.profile.perspective)]));
            }
            if c.keyed() {
                lines.push(view.text(IDS_KM_CHORD_HELP));
            } else if c.kind == ControlKind::Joystick && c.walk != 0 && self.assign.is_none() {
                lines.push(view.text(if c.has_keys() {
                    IDS_KM_JOYSTICK_HELP
                } else {
                    IDS_KM_WALK_KEYS_HELP
                }));
            }
        } else {
            lines.push(view.text(IDS_KM_HELP));
        }
        let toggle = view.style.key_label(self.profile.toggle);
        lines.push(texts.format(IDS_KM_KEYS, &[&toggle, &EDITOR_KEYS]));
        lines
    }

    /// What is at `p` (`HitControl`).
    pub(crate) fn hit(&self, view: &View<'_>, p: Spot) -> Hit {
        let controls = &self.profile.controls;
        if let (Some(i), Some(skill)) = (self.chosen, self.chosen_control())
            && skill.kind == ControlKind::Skill
        {
            if p.within(view.range_handle(&self.profile, skill), view.f(11.0)) {
                return Hit::Range(i);
            }
            if p.within(view.slant_handle(&self.profile, skill), view.f(11.0)) {
                return Hit::Slant(i);
            }
        }
        if self.profile.moba() && p.within(view.spot(self.profile.hero), view.hero_radius()) {
            return Hit::Hero;
        }
        // The tips of the swipes' arrows first, so grabbing one always works even on short swipes.
        let tip = |c: &Control| c.kind == ControlKind::Swipe && p.within(view.spot(c.to), view.f(13.0));
        if let Some(i) = controls.iter().rposition(tip) {
            return Hit::End(i);
        }
        let on = |c: &Control| match c.kind {
            ControlKind::Tap | ControlKind::Swipe | ControlKind::Skill => view.tap_box(c).contains(p),
            ControlKind::Joystick => p.within(view.spot(c.at), view.radius(c) + view.f(13.0)),
            ControlKind::Look => p.within(view.spot(c.at), view.tap_radius()),
        };
        controls.iter().rposition(on).map_or(Hit::Nothing, Hit::Control)
    }

    /// Where a new control goes: not on another one, nor under the hero's figure, which is drawn over
    /// it and takes its clicks.
    fn free_spot(&self, x: f64, y: f64) -> Point {
        let mut at = Point::new(x, y);
        let overlaps = |a: Point, b: Point| (a.x - b.x).abs() < 0.04 && (a.y - b.y).abs() < 0.06;
        for _ in 0..12 {
            let taken = (self.profile.moba() && overlaps(self.profile.hero, at))
                || self.profile.controls.iter().any(|c| overlaps(c.at, at));
            if !taken {
                break;
            }
            at.x = (at.x + 0.06) % 0.94 + 0.03;
        }
        at
    }

    fn delete(&mut self) -> Step {
        if let Some(i) = self.chosen.filter(|&i| i < self.profile.controls.len()) {
            self.profile.controls.remove(i);
        }
        self.chosen = None;
        self.assign = None;
        self.drag = None; // it may have been this control's (K13)
        Step::Redraw
    }

    /// A button of the toolbar (`Do`).
    pub(crate) fn act(&mut self, action: Action) -> Step {
        let mut c = Control::default();
        match action {
            Action::AddTap => c.at = self.free_spot(0.5, 0.5),
            Action::AddSwipe => {
                c.kind = ControlKind::Swipe;
                c.at = self.free_spot(0.42, 0.5);
                c.to = Point::new((c.at.x + 0.16).min(0.95), c.at.y);
                c.duration_ms = DEFAULT_SWIPE_MS;
            }
            Action::AddJoystick => {
                c.kind = ControlKind::Joystick;
                c.at = JOYSTICK_AT;
            }
            Action::AddLook => {
                c.kind = ControlKind::Look;
                c.key = CAMERA_KEY;
                c.at = self.free_spot(0.65, 0.45);
            }
            Action::AddMoba => {
                // The right mouse button walks the hero to the cursor. A new joystick for it has no keys
                // (#155): MOBA games use letters for items and spells, and the player adds keys only when
                // the game walks with them too. A joystick there already keeps its keys and gets the
                // button. The hero's figure shows up to be put on the hero.
                let joystick = |c: &Control| c.kind == ControlKind::Joystick;
                if let Some(i) = self.profile.controls.iter().position(joystick) {
                    self.profile.controls[i].walk = vk::RBUTTON;
                    self.chosen = Some(i);
                    self.assign = None;
                    self.hero_chosen = false;
                    return Step::Redraw;
                }
                c.kind = ControlKind::Joystick;
                c.at = JOYSTICK_AT;
                (c.up, c.left, c.down, c.right) = (0, 0, 0, 0);
                c.walk = vk::RBUTTON;
            }
            Action::AddSkill => {
                c.kind = ControlKind::Skill;
                c.at = self.free_spot(0.8, 0.72);
                c.radius = DEFAULT_SKILL_RADIUS;
                c.range = DEFAULT_SKILL_RANGE;
            }
            Action::Hints => {
                self.profile.hints = !self.profile.hints;
                return Step::Redraw;
            }
            Action::Delete => return self.delete(),
            Action::Cancel => return Step::Close(false),
            Action::Save => return Step::Close(true),
        }
        self.profile.controls.push(c);
        self.chosen = Some(self.profile.controls.len() - 1);
        self.assign = None;
        self.hero_chosen = false;
        Step::Redraw
    }

    /// A key or a mouse button for the chosen control; `mods` the Ctrl and Shift held with a key, which
    /// a tap, a swipe or a skill takes as a combination (Ctrl+Q) (`Bind`).
    fn bind(&mut self, key: u32, mods: u32) -> Step {
        // Not the toggle, and only keys a key map file can name (it would not load again).
        if key_matches(self.profile.toggle, key) || keys::key_name(key).is_empty() {
            return Step::Nothing;
        }
        let free_cursor = self.profile.free_cursor;
        let Some(c) = self.chosen.and_then(|i| self.profile.controls.get_mut(i)) else {
            return Step::Nothing;
        };
        match c.kind {
            ControlKind::Tap | ControlKind::Swipe | ControlKind::Skill => {
                c.key = key;
                c.mods = if mouse_key(key) || modifier_key(key) {
                    0
                } else {
                    mods & (CTRL | SHIFT)
                };
            }
            // A mouse button walks the hero to the cursor (MOBA); the same button again stops that. Not
            // the left one: it is the cursor's.
            ControlKind::Joystick if mouse_key(key) => {
                if key != vk::LBUTTON {
                    c.walk = if c.walk == key { 0 } else { key };
                }
            }
            ControlKind::Joystick => {
                let slot = self.assign.unwrap_or(0);
                *match slot {
                    0 => &mut c.up,
                    1 => &mut c.left,
                    2 => &mut c.down,
                    _ => &mut c.right,
                } = key;
                self.assign = (slot < 3).then_some(slot + 1);
            }
            ControlKind::Look => {
                // Left and right are the game's (fire, aim); the free-cursor key frees the cursor.
                if matches!(key, vk::LBUTTON | vk::RBUTTON) || key_matches(free_cursor, key) {
                    return Step::Nothing;
                }
                c.key = key;
            }
        }
        Step::Redraw
    }

    /// A key went down (`EditorKey`).
    pub(crate) fn key(&mut self, key: u32, mods: u32) -> Step {
        match key {
            vk::ESCAPE => Step::Close(false),
            vk::RETURN => Step::Close(true),
            vk::DELETE if self.chosen.is_some() => self.delete(),
            vk::DELETE => Step::Nothing,
            _ => self.bind(key, mods),
        }
    }

    /// The wheel over the game: the chosen control's duration, size or speed (`EditorWheel`).
    pub(crate) fn wheel(&mut self, up: bool) -> Step {
        let step = if up { 1.08 } else { 1.0 / 1.08 };
        if self.hero_chosen {
            // the hero's walking speed: how long a click walks
            self.profile.walk_speed = (self.profile.walk_speed * step).clamp(MIN_WALK_SPEED, MAX_WALK_SPEED);
            return Step::Redraw;
        }
        let Some(c) = self.chosen.and_then(|i| self.profile.controls.get_mut(i)) else {
            return Step::Nothing;
        };
        match c.kind {
            ControlKind::Tap => c.duration_ms = step_duration(c.duration_ms, up, true),
            ControlKind::Swipe => c.duration_ms = step_duration(swipe_duration(c), up, false),
            ControlKind::Joystick | ControlKind::Skill => c.radius = (c.radius * step).clamp(0.03, 0.5),
            ControlKind::Look => c.sensitivity = (c.sensitivity * step).clamp(0.1, 20.0),
        }
        Step::Redraw
    }

    /// The left button went down at `at` (`WM_LBUTTONDOWN`).
    pub(crate) fn press(&mut self, view: &View<'_>, at: (i32, i32)) -> Step {
        let p = Spot::new(at.0 as f32, at.1 as f32);
        if let Some(b) = self.toolbar(view).iter().find(|b| b.enabled && b.rect.contains(p)) {
            return self.act(b.action);
        }
        let what = self.hit(view, p);
        let mut drag = Drag {
            what,
            from: at,
            origin: Point::default(),
            end: Point::default(),
            moved: false,
            was_chosen: false,
        };
        match what {
            Hit::Hero => {
                self.chosen = None;
                self.assign = None;
                self.hero_chosen = true;
                drag.origin = self.profile.hero;
            }
            Hit::Range(_) | Hit::Slant(_) => {}
            Hit::Nothing | Hit::Control(_) | Hit::End(_) => {
                self.hero_chosen = false;
                let index = what.index();
                if index != self.chosen {
                    self.assign = None;
                } else {
                    drag.was_chosen = matches!(what, Hit::Control(_));
                }
                self.chosen = index;
                let Some(c) = self.chosen_control() else {
                    return Step::Redraw;
                };
                (drag.origin, drag.end) = (c.at, c.to);
            }
        }
        self.drag = Some(drag);
        Step::Redraw
    }

    /// The mouse moved to `at` (`WM_MOUSEMOVE`).
    pub(crate) fn motion(&mut self, view: &View<'_>, at: (i32, i32)) -> Step {
        let Some(drag) = &mut self.drag else {
            return Step::Nothing;
        };
        let (px, py) = (at.0 - drag.from.0, at.1 - drag.from.1);
        if !drag.moved && ((px.abs() + py.abs()) as f32) < view.f(4.0).round() {
            return Step::Nothing;
        }
        drag.moved = true;
        let drag = *drag;
        let (w, h) = (f64::from(view.w), f64::from(view.h));
        let (dx, dy) = (f64::from(px) / w, f64::from(py) / h);
        let moved = |p: Point| Point::new((p.x + dx).clamp(0.0, 1.0), (p.y + dy).clamp(0.0, 1.0));
        let hero = view.spot(self.profile.hero);
        let (from_hero_x, from_hero_y) = (f64::from(at.0 as f32 - hero.x), f64::from(at.1 as f32 - hero.y));
        match drag.what {
            Hit::Nothing => {}
            Hit::Hero => self.profile.hero = moved(drag.origin),
            Hit::Range(i) => {
                // the range is the handle's distance from the hero on the ground
                let ground = from_hero_x.hypot(from_hero_y / self.profile.perspective);
                if let Some(skill) = self.profile.controls.get_mut(i) {
                    skill.range = (ground / h).clamp(MIN_SKILL_RANGE, MAX_SKILL_RANGE);
                }
            }
            Hit::Slant(i) => {
                // the slant is how far up the handle is, against the range across
                if let Some(skill) = self.profile.controls.get(i) {
                    self.profile.perspective =
                        (from_hero_y.abs() / (skill.range * h)).clamp(MIN_PERSPECTIVE, MAX_PERSPECTIVE);
                }
            }
            Hit::End(i) => {
                if let Some(c) = self.profile.controls.get_mut(i) {
                    c.to = moved(drag.end);
                }
            }
            Hit::Control(i) => {
                let Some(c) = self.profile.controls.get_mut(i) else {
                    return Step::Nothing;
                };
                if c.kind == ControlKind::Swipe {
                    // Both ends move together, and neither leaves the game.
                    let room = |d: f64, a: f64, b: f64| d.clamp((-a).max(-b), (1.0 - a).min(1.0 - b));
                    let (dx, dy) = (room(dx, drag.origin.x, drag.end.x), room(dy, drag.origin.y, drag.end.y));
                    c.at = Point::new(drag.origin.x + dx, drag.origin.y + dy);
                    c.to = Point::new(drag.end.x + dx, drag.end.y + dy);
                } else {
                    c.at = moved(drag.origin);
                }
            }
        }
        Step::Redraw
    }

    /// The left button went up (`WM_LBUTTONUP`).
    pub(crate) fn release(&mut self) -> Step {
        let Some(drag) = self.drag.take() else {
            return Step::Nothing;
        };
        // A click on a chosen button or swipe start gives it the left mouse button.
        let takes_clicks = self
            .chosen_control()
            .is_some_and(|c| matches!(c.kind, ControlKind::Tap | ControlKind::Swipe));
        if !drag.moved && drag.was_chosen && takes_clicks {
            return self.bind(vk::LBUTTON, 0);
        }
        Step::Redraw
    }

    /// Another mouse button went up at `at`: the chosen control's, when it is there.
    pub(crate) fn click(&mut self, view: &View<'_>, button: u32, at: (i32, i32)) -> Step {
        if self.chosen.is_some() && self.hit(view, Spot::new(at.0 as f32, at.1 as f32)).index() == self.chosen {
            self.bind(button, 0)
        } else {
            Step::Nothing
        }
    }

    /// The key map to save, without the controls never given a key (a joystick with no keys whose walk
    /// button was turned off too); `None` when the editor was canceled (`Finish`).
    pub(crate) fn finish(mut self, save: bool) -> Option<Profile> {
        save.then(|| {
            self.profile.controls.retain(|c| match c.kind {
                ControlKind::Joystick => c.has_keys() || c.walk != 0,
                ControlKind::Look => true,
                ControlKind::Tap | ControlKind::Swipe | ControlKind::Skill => c.key != 0,
            });
            self.profile
        })
    }
}

/// A swipe's duration, the default when it has none.
pub(crate) fn swipe_duration(c: &Control) -> i32 {
    if c.duration_ms > 0 {
        c.duration_ms
    } else {
        DEFAULT_SWIPE_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::view::fake::Plain;

    const GAME: Rect = Rect::new(0, 0, 1600, 800);
    const Q: u32 = b'Q' as u32;

    /// Runs `test` with an empty editor over a game of 1600 x 800 at 96 DPI.
    fn with_editor(test: impl FnOnce(&mut Editor, &View<'_>)) {
        let texts = crate::texts::catalog();
        let view = View::new(&GAME, &Plain, &texts);
        test(&mut Editor::new(Profile::default()), &view);
    }

    fn pixel(view: &View<'_>, p: Point) -> (i32, i32) {
        let s = view.spot(p);
        (s.x.round() as i32, s.y.round() as i32)
    }

    #[test]
    fn wheel_steps_of_durations() {
        assert_eq!(step_duration(0, true, true), 20);
        assert_eq!(step_duration(20, true, true), 30);
        assert_eq!(step_duration(45, true, true), 50);
        assert_eq!(step_duration(200, true, true), 220);
        assert_eq!(step_duration(500, true, true), 550);
        assert_eq!(step_duration(1990, true, true), 2000);
        assert_eq!(step_duration(2000, true, true), 2000);
        assert_eq!(step_duration(20, false, true), 0);
        assert_eq!(step_duration(20, false, false), 20);
        assert_eq!(step_duration(30, false, true), 20);
        assert_eq!(step_duration(220, false, true), 200);
        assert_eq!(step_duration(550, false, true), 500);
        assert_eq!(step_duration(10, false, true), 0);
    }

    #[test]
    fn the_toolbar_in_one_row_or_two() {
        with_editor(|e, view| {
            let bar = e.toolbar(view);
            assert_eq!(bar.len(), 10);
            assert!(bar.iter().all(|b| b.rect.top == 14.0 && b.rect.bottom == 48.0));
            assert_eq!(bar[0].text, "+  Button");
            assert_eq!((bar[9].action, bar[9].text.as_str()), (Action::Save, "Save"));
            assert!(!bar[7].enabled); // nothing to delete
            assert_eq!(bar[6].check, Some(true));
            let (left, right) = (bar[0].rect.left, bar[9].rect.right);
            assert!((left - (1600.0 - right)).abs() < 0.01, "{left} {right}");
            let narrow = View { w: 800.0, ..*view };
            let bar = e.toolbar(&narrow);
            assert!(bar[..6].iter().all(|b| b.rect.top == 14.0) && bar[6..].iter().all(|b| b.rect.top == 54.0));
        });
    }

    #[test]
    fn clicks_on_the_toolbar_add_controls() {
        with_editor(|e, view| {
            let click = |e: &mut Editor, action: Action| {
                let rect = e.toolbar(view).iter().find(|b| b.action == action).unwrap().rect;
                e.press(view, (rect.left as i32 + 5, rect.top as i32 + 5))
            };
            assert_eq!(click(e, Action::AddTap), Step::Redraw);
            assert_eq!(click(e, Action::AddTap), Step::Redraw);
            assert_eq!(e.profile.controls[0].at, Point::new(0.5, 0.5));
            assert_ne!(e.profile.controls[1].at, Point::new(0.5, 0.5)); // beside the first
            assert_eq!(e.chosen, Some(1));
            click(e, Action::AddJoystick);
            assert_eq!(click(e, Action::AddJoystick), Step::Redraw); // disabled: a click on the game
            assert_eq!(e.profile.controls.len(), 3);
            click(e, Action::AddMoba); // the joystick there gets the button and keeps its keys
            assert_eq!(e.profile.controls.len(), 3);
            assert!(e.profile.controls[2].has_keys() && e.profile.controls[2].walk == vk::RBUTTON);
            click(e, Action::AddSkill);
            click(e, Action::AddSwipe);
            click(e, Action::AddLook);
            assert_eq!(e.profile.controls[5].key, CAMERA_KEY);
            click(e, Action::Hints);
            assert!(!e.profile.hints);
            assert_eq!(click(e, Action::Delete), Step::Redraw);
            assert!(!e.has(ControlKind::Look) && e.chosen.is_none());
            assert_eq!(click(e, Action::Save), Step::Close(true));
            assert_eq!(click(e, Action::Cancel), Step::Close(false));
        });
    }

    #[test]
    fn a_new_moba_joystick_has_no_keys() {
        with_editor(|e, _| {
            e.act(Action::AddMoba);
            assert!(!e.profile.controls[0].has_keys() && e.profile.moba());
            for key in *b"WASD" {
                e.key(u32::from(key), 0);
            }
            let c = &e.profile.controls[0];
            assert_eq!([c.up, c.left, c.down, c.right], [87, 65, 83, 68]);
            assert_eq!(e.assign, None);
        });
    }

    #[test]
    fn keys_bind_to_the_chosen_control() {
        with_editor(|e, view| {
            assert_eq!(e.key(Q, 0), Step::Nothing); // nothing is chosen
            e.act(Action::AddTap);
            assert_eq!(e.key(Q, CTRL), Step::Redraw);
            assert_eq!((e.profile.controls[0].key, e.profile.controls[0].mods), (Q, CTRL));
            assert_eq!(e.key(vk::LSHIFT, SHIFT), Step::Redraw); // a modifier alone has none
            assert_eq!((e.profile.controls[0].key, e.profile.controls[0].mods), (vk::LSHIFT, 0));
            assert_eq!(e.key(vk::F12, 0), Step::Nothing); // the toggle
            assert_eq!(e.key(0xFF, 0), Step::Nothing); // no name
            e.act(Action::AddJoystick);
            assert_eq!(e.click(view, vk::XBUTTON1, pixel(view, JOYSTICK_AT)), Step::Redraw);
            assert_eq!(e.profile.controls[1].walk, vk::XBUTTON1);
            e.click(view, vk::XBUTTON1, pixel(view, JOYSTICK_AT));
            assert_eq!(e.profile.controls[1].walk, 0);
            assert_eq!(e.click(view, vk::RBUTTON, (800, 400)), Step::Nothing); // not on the chosen one
            e.act(Action::AddLook);
            assert_eq!(e.key(vk::LMENU, 0), Step::Nothing); // the free-cursor key
            e.key(vk::MBUTTON, 0);
            assert_eq!(e.profile.controls[2].key, vk::MBUTTON);
            assert_eq!(
                (e.key(vk::RETURN, 0), e.key(vk::ESCAPE, 0)),
                (Step::Close(true), Step::Close(false))
            );
        });
    }

    #[test]
    fn drags_move_controls_within_the_game() {
        with_editor(|e, view| {
            e.act(Action::AddTap);
            assert_eq!(e.press(view, (800, 400)), Step::Redraw);
            assert!(e.dragging());
            assert_eq!(e.motion(view, (802, 401)), Step::Nothing); // a click's tremble
            assert_eq!(e.motion(view, (960, 480)), Step::Redraw);
            assert_eq!(e.profile.controls[0].at, Point::new(0.6, 0.6));
            assert_eq!(e.motion(view, (801, 400)), Step::Redraw); // it moved already: no threshold
            e.motion(view, (5000, 400));
            assert_eq!(e.profile.controls[0].at, Point::new(1.0, 0.5));
            assert_eq!(e.release(), Step::Redraw);
            assert!(!e.dragging() && e.profile.controls[0].key == 0);
            assert_eq!(e.motion(view, (10, 10)), Step::Nothing);
        });
    }

    #[test]
    fn a_click_on_the_chosen_button_gives_it_the_left_button() {
        with_editor(|e, view| {
            e.act(Action::AddTap);
            e.press(view, (800, 400));
            assert_eq!(e.release(), Step::Redraw);
            assert_eq!(e.profile.controls[0].key, vk::LBUTTON);
            e.act(Action::AddTap); // the other one is chosen now
            e.profile.controls[0].key = 0;
            e.press(view, (800, 400));
            e.release();
            assert_eq!((e.chosen, e.profile.controls[0].key), (Some(0), 0)); // only chosen
            e.press(view, (100, 700));
            assert_eq!(e.chosen, None);
            assert_eq!(e.release(), Step::Nothing);
        });
    }

    #[test]
    fn swipes_move_whole_and_by_their_tip() {
        with_editor(|e, view| {
            e.act(Action::AddSwipe);
            let (at, to) = (e.profile.controls[0].at, e.profile.controls[0].to);
            assert_eq!(e.hit(view, view.spot(to)), Hit::End(0));
            let from = pixel(view, at);
            e.press(view, from);
            e.motion(view, (from.0 + 3000, from.1));
            let c = &e.profile.controls[0];
            assert!((c.to.x - 1.0).abs() < 1e-9 && (c.to.x - c.at.x - 0.16).abs() < 1e-9); // as far as its tip can go
            e.release();
            let tip = pixel(view, e.profile.controls[0].to);
            e.press(view, tip);
            e.motion(view, (tip.0 - 160, tip.1 - 80));
            assert!((e.profile.controls[0].to.y - 0.4).abs() < 1e-3);
            assert_eq!(e.release(), Step::Redraw);
        });
    }

    #[test]
    fn the_hero_the_range_and_the_slant() {
        with_editor(|e, view| {
            e.act(Action::AddSkill);
            let skill = e.profile.controls[0].clone();
            let range = pixel(view, Point::new(0.5, 0.5));
            let handle = view.range_handle(&e.profile, &skill);
            assert_eq!(e.hit(view, handle), Hit::Range(0));
            e.press(view, (handle.x as i32, handle.y as i32));
            e.motion(view, (range.0 + 400, range.1));
            assert!((e.profile.controls[0].range - 0.5).abs() < 1e-6);
            e.release();
            assert_eq!(e.chosen, Some(0));
            let slant = view.slant_handle(&e.profile, &e.profile.controls[0]);
            assert_eq!(e.hit(view, slant), Hit::Slant(0));
            e.press(view, (slant.x.round() as i32, slant.y.round() as i32));
            e.motion(view, (range.0, range.1 - 320));
            assert!((e.profile.perspective - 0.8).abs() < 1e-6);
            e.release();
            e.press(view, range);
            assert!(e.hero_chosen && e.chosen.is_none());
            e.motion(view, (range.0 + 160, range.1));
            assert_eq!(e.profile.hero, Point::new(0.6, 0.5));
            e.release();
            e.wheel(true);
            assert!((e.profile.walk_speed - 0.54).abs() < 1e-9);
        });
    }

    #[test]
    fn delete_ends_a_drag() {
        // K13: the C++ went on with an index past the end.
        with_editor(|e, view| {
            e.act(Action::AddTap);
            e.press(view, (800, 400));
            assert_eq!(e.key(vk::DELETE, 0), Step::Redraw);
            assert!(!e.dragging());
            assert_eq!(e.motion(view, (900, 500)), Step::Nothing);
            assert_eq!(e.release(), Step::Nothing);
            assert_eq!(e.key(vk::DELETE, 0), Step::Nothing);
        });
    }

    #[test]
    fn the_wheel_by_kind() {
        with_editor(|e, _| {
            assert_eq!(e.wheel(true), Step::Nothing);
            e.act(Action::AddTap);
            e.wheel(true);
            assert_eq!(e.profile.controls[0].duration_ms, 20);
            e.act(Action::AddSwipe);
            e.wheel(false);
            assert_eq!(e.profile.controls[1].duration_ms, 110);
            e.act(Action::AddJoystick);
            for _ in 0..100 {
                e.wheel(true);
            }
            assert_eq!(e.profile.controls[2].radius, 0.5);
            e.act(Action::AddLook);
            for _ in 0..100 {
                e.wheel(false);
            }
            assert_eq!(e.profile.controls[3].sensitivity, 0.1);
        });
    }

    #[test]
    fn help_lines() {
        with_editor(|e, view| {
            let help = e.help(view);
            assert_eq!(help.len(), 2);
            assert_eq!(
                help[1],
                "In the game: F12 turns the key map on and off, Ctrl+Shift+K opens this editor"
            );
            e.act(Action::AddTap);
            let help = e.help(view);
            assert_eq!(
                help[0],
                "Press its key, or click with a mouse button. Scroll for tap length (hold)."
            );
            assert_eq!(help.len(), 3);
            e.act(Action::AddMoba);
            assert_eq!(e.help(view).len(), 3);
            e.key(u32::from(b'W'), 0);
            assert_eq!(e.help(view)[0], "Press the key for left");
            e.act(Action::AddSkill);
            assert!(e.help(view)[1].contains("(0.60)"));
            assert_eq!(e.help(view).len(), 4);
        });
    }

    #[test]
    fn unbound_controls_are_not_saved() {
        with_editor(|e, _| {
            e.act(Action::AddTap);
            e.act(Action::AddMoba);
            e.act(Action::AddLook);
            e.act(Action::AddSkill);
            e.key(Q, 0);
            e.profile.controls[1].walk = 0;
            let kept = std::mem::replace(e, Editor::new(Profile::default()))
                .finish(true)
                .unwrap();
            let kinds: Vec<ControlKind> = kept.controls.iter().map(|c| c.kind).collect();
            assert_eq!(kinds, [ControlKind::Look, ControlKind::Skill]);
            assert!(Editor::new(Profile::default()).finish(false).is_none());
        });
    }
}
