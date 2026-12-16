// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The keymapper's engine: keys and mouse in, fingers out. Port of
//! `legacy/src/keymap/Mapper.{h,cpp}`. It does no input or output of its own: the session
//! (`session.rs`) feeds it from the input hooks and sends its frames to Android; the time comes in
//! as an argument.
//!
//! Fingers have fixed slots: 0 the joystick, 1 the mouse look, 2..9 the taps (eight at once). A
//! finger that comes down first touches at its anchor (the joystick's centre, the look's start) and
//! only in the next frame goes where it should be: a game sees a touch begin at the centre and then
//! move, like a thumb does, which floating joysticks need. The look's finger is lifted and put back
//! at its start when it reaches the edge of its area, as a thumb does on a phone; the mouse motion
//! it has not made yet waits meanwhile, so a fast turn is never lost (#137).
//!
//! MOBA games (#148): the joystick's walk button pushes it from the hero toward the cursor. Held,
//! the hero follows the cursor; let go, the hero walks on toward the point where it was let go for
//! as long as the profile's walking speed says the way takes, as a click to move does on a PC. The
//! joystick's keys take over at once. A skill's key puts a finger on the skill's button and drags it
//! from there the way the cursor lies from the hero, further the further the cursor is (all the way
//! at the skill's range); the release casts. A press shorter than a frame still aims before it
//! lifts, so a short press casts at the cursor at once.
//!
//! Combinations (#155): a tap, a swipe or a skill can be Ctrl+Q while another is Q. A press goes to
//! the bindings with the most of the held modifiers: with Ctrl down, Q is Ctrl+Q's alone (the
//! joystick does not move either when Q is one of its keys). A key with no binding for what is held
//! is the plain one's, so Shift held for running stops nothing. The release goes to whatever the
//! press went to, whichever modifier was let go first.
//!
//! Fixed against the C++ (and there too):
//!
//! - K3: a mouse button let go after the camera was turned off (or the cursor freed) never reached
//!   the control that held it: its finger stayed down until the next press of that button.
//! - K4: a look control within 1% of an edge of the game had no room toward that edge: the motion
//!   that way was never made and never forgotten, so its finger was lifted and put down for ever and
//!   the camera stood still the other ways too.
//! - K5: a key held for a combination repeats; with the modifier let go first, its repeats pressed
//!   the plain key's control (or the joystick) as well.
//! - K6: a held button let go and pressed again within one display frame stayed one touch.
//! - K7: the camera's key let go while the key map was off or edited counted as held afterwards, and
//!   its next press did nothing.

use crate::geometry::Rect;
use crate::keys::{key_matches, mouse_key};
use crate::profile::{
    Control, ControlKind, DEFAULT_SWIPE_MS, MAX_PERSPECTIVE, MIN_PERSPECTIVE, MIN_WALK_SPEED, Point, Profile,
};
use wsa_proto::touch::{Contact, DOWN, MAX_COORDINATE, SLOTS};

/// The look finger is put back at its start when it gets this far from it (a fraction of the game's
/// height, along either axis)...
const LOOK_REACH: f64 = 0.35;
/// ...or this close to the edge of the game (a fraction of its width or height), where its position
/// would be cut and the motion lost.
const LOOK_EDGE_MARGIN: f64 = 0.01;
/// The cursor this close to the hero (a fraction of the game's height) gives no direction: the hero
/// stands while the walk button is held there, and a click there walks nowhere.
const WALK_DEAD_ZONE: f64 = 0.02;

const JOYSTICK: usize = 0;
const LOOK: usize = 1;
const FIRST_TAP: usize = 2;

/// What holds a tap's finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// A control, by its index.
    Control(usize),
    /// The cursor's finger ([`Mapper::pointer`]).
    Pointer,
}

#[derive(Clone, Copy, Debug, Default)]
struct Finger {
    /// Should be down.
    want: bool,
    /// Was asked for since the last frame (a tap shorter than a frame still touches).
    latched: bool,
    /// As last sent.
    down: bool,
    /// Lift for one frame, then down again at the anchor.
    relift: bool,
    /// Lifts by itself after `duration_ms` (short tap or swipe).
    timed: bool,
    /// Goes from the anchor to `swipe_end` over `duration_ms`.
    swipe: bool,
    /// The swipe reached `swipe_end`; lift on the next frame.
    arrived: bool,
    /// A skill: the target follows the cursor.
    aim: bool,
    /// The skill's aim went out since it came down: it may lift.
    aimed: bool,
    anchor: Point,
    target: Point,
    sent: Point,
    swipe_end: Point,
    started_at: u64,
    duration_ms: u64,
    owner: Option<Owner>,
}

/// A point's offset from the hero on the ground, in pixels, the depth stretched back by the
/// profile's perspective; `length` is its distance.
struct Ground {
    x: f64,
    y: f64,
    length: f64,
}

/// The camera squashes the ground's depth on screen; stretched back, the offset is the direction and
/// the distance on the ground, which is what the game's sticks steer (#166).
fn to_ground(profile: &Profile, at: Point, width: f64, height: f64) -> Ground {
    let perspective = profile.perspective.clamp(MIN_PERSPECTIVE, MAX_PERSPECTIVE);
    let x = (at.x - profile.hero.x) * width;
    let y = (at.y - profile.hero.y) * height / perspective;
    Ground {
        x,
        y,
        length: x.hypot(y),
    }
}

/// Where a skill's finger goes for the cursor at `cursor`, in a game `width` x `height` pixels.
fn aim(profile: &Profile, skill: &Control, cursor: Point, width: f64, height: f64) -> Point {
    let g = to_ground(profile, cursor, width, height);
    if g.length < 1.0 {
        return skill.at; // on the hero: the game's own aim
    }
    let reach = (g.length / (skill.range * height)).min(1.0) * skill.radius * height;
    Point {
        x: skill.at.x + g.x / g.length * reach / width,
        y: skill.at.y + g.y / g.length * reach / height,
    }
}

/// A position on Android's display (0..65535 across it) from physical pixels.
fn scale(pixel: f64, size: i32) -> u16 {
    if size <= 0 {
        return 0;
    }
    (pixel * 65536.0 / f64::from(size)).clamp(0.0, f64::from(MAX_COORDINATE)) as u16
}

/// How much of `step` the look finger can make from `at` before `low` or `high`. A limit of 0 is a
/// side without room (the start is at that edge of the game): there the step is dropped, as no new
/// drag could make it either.
fn room_for(at: f64, step: &mut f64, low: f64, high: f64) -> f64 {
    let limit = if *step > 0.0 { high } else { low };
    if limit == 0.0 && at == 0.0 {
        *step = 0.0;
    }
    if *step == 0.0 { 1.0 } else { (limit - at) / *step }
}

/// A key map in play (`Mapper`).
#[derive(Debug)]
pub struct Mapper {
    profile: Profile,
    fingers: [Finger; SLOTS as usize],
    /// Per control: its key went down for it and is not up yet (auto-repeat is no new press).
    held: Vec<bool>,
    enabled: bool,
    toggle_held: bool,
    /// The cursor is freed (the free-cursor key is held).
    free: bool,
    /// The look control's key turned the camera on.
    camera: bool,
    /// That key is down (its auto-repeat does not toggle again).
    camera_held: bool,
    up: bool,
    left: bool,
    down: bool,
    right: bool,
    /// Mouse motion the look finger has not made yet, physical pixels.
    look: (f64, f64),
    /// The look finger's offset from its start, physical pixels.
    look_at: (f64, f64),
    /// It reached the edge of its reach: lift it in the next frame.
    look_edge: bool,
    /// Over the game, 0 to 1.
    cursor: Point,
    /// The walk button is down: the hero follows the cursor.
    walk_held: bool,
    /// It was let go at this point: the next frame starts the walk there.
    walk_to: Option<Point>,
    /// The walk after a release: its direction (a unit vector on the ground) and the time it ends.
    walk: Option<(f64, f64, u64)>,
    /// The last frame put a finger down.
    began: bool,
}

impl Mapper {
    /// The engine for `profile`, its key map on.
    #[must_use]
    pub fn new(profile: Profile) -> Self {
        let mut fingers = [Finger::default(); SLOTS as usize];
        for c in &profile.controls {
            let slot = match c.kind {
                ControlKind::Joystick => JOYSTICK,
                ControlKind::Look => LOOK,
                _ => continue,
            };
            fingers[slot].anchor = c.at;
            fingers[slot].target = c.at;
        }
        Self {
            held: vec![false; profile.controls.len()],
            profile,
            fingers,
            enabled: true,
            toggle_held: false,
            free: false,
            camera: false,
            camera_held: false,
            up: false,
            left: false,
            down: false,
            right: false,
            look: (0.0, 0.0),
            look_at: (0.0, 0.0),
            look_edge: false,
            cursor: Point::default(),
            walk_held: false,
            walk_to: None,
            walk: None,
            began: false,
        }
    }

    /// The key map it plays.
    #[must_use]
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The key map is on (the toggle key turns it on and off).
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The mouse drives the look finger now: on, the profile has a look control, its key turned the
    /// camera on, and the cursor is not freed (the free-cursor key held).
    #[must_use]
    pub fn looking(&self) -> bool {
        self.enabled && self.camera && !self.free && self.profile.looks()
    }

    /// The last frame put a finger down: its move must wait a whole display frame, so the game sees
    /// the touch begin where it should (a skill's button) before it moves.
    #[must_use]
    pub fn began(&self) -> bool {
        self.began
    }

    /// A finger is down, or a change waits for a frame: frames must keep coming.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.fingers.iter().any(|f| f.down || f.want || f.latched)
    }

    /// Where the cursor is over the game (0 to 1 across it): walking and skills aim at it.
    pub fn set_cursor(&mut self, at: Point) {
        self.cursor = at;
    }

    /// The hero walks toward the cursor or a skill aims: frames must follow the cursor's moves.
    #[must_use]
    pub fn follows_cursor(&self) -> bool {
        self.enabled
            && (self.walk_held
                || self.fingers[FIRST_TAP..]
                    .iter()
                    .any(|f| f.aim && (f.down || f.want || f.latched)))
    }

    /// The skill whose key is held (its control's index): the overlay shows its range.
    #[must_use]
    pub fn aiming_skill(&self) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        self.profile
            .controls
            .iter()
            .zip(&self.held)
            .position(|(c, &held)| c.kind == ControlKind::Skill && held)
    }

    fn joystick_keys(&self) -> bool {
        self.up != self.down || self.left != self.right
    }

    fn tap_finger(&self, owner: Owner) -> Option<usize> {
        (FIRST_TAP..self.fingers.len()).find(|&s| self.fingers[s].owner == Some(owner))
    }

    /// A tap's slot nobody holds, given to `owner`; `None` with eight fingers down already.
    fn free_tap_finger(&mut self, owner: Owner) -> Option<usize> {
        let slot =
            (FIRST_TAP..self.fingers.len()).find(|&s| self.fingers[s].owner.is_none() && !self.fingers[s].down)?;
        self.fingers[slot].owner = Some(owner);
        Some(slot)
    }

    fn update_joystick(&mut self) {
        let want = self.joystick_keys() || self.walk_held || self.walk_to.is_some() || self.walk.is_some();
        let f = &mut self.fingers[JOYSTICK];
        f.want = want;
        f.latched |= want;
    }

    /// A control (or the joystick) holds something for this key: its release is the key map's.
    fn holds(&self, key: u32) -> bool {
        self.profile.controls.iter().zip(&self.held).any(|(c, &held)| {
            if c.kind == ControlKind::Joystick {
                (self.walk_held && key_matches(c.walk, key))
                    || (self.up && key_matches(c.up, key))
                    || (self.left && key_matches(c.left, key))
                    || (self.down && key_matches(c.down, key))
                    || (self.right && key_matches(c.right, key))
            } else {
                held && c.keyed() && key_matches(c.key, key)
            }
        })
    }

    /// A key or a mouse button (`VK_LBUTTON`...) from the hooks, with the modifiers held
    /// ([`crate::keys::CTRL`], [`crate::keys::SHIFT`], counting this key); true when the game must
    /// not see it. The toggle key turns the key map on and off; while off, only the toggle key is
    /// taken.
    pub fn button(&mut self, key: u32, down: bool, mods: u32) -> bool {
        if key_matches(self.profile.toggle, key) {
            if down && !self.toggle_held {
                // not the key's auto-repeat
                self.enabled = !self.enabled;
                if !self.enabled {
                    self.reset();
                }
            }
            self.toggle_held = down;
            return true;
        }
        if !self.enabled {
            return false;
        }
        let camera = self
            .profile
            .controls
            .iter()
            .find(|c| c.kind == ControlKind::Look)
            .map(|c| c.key);
        if let Some(camera) = camera {
            if key_matches(self.profile.free_cursor, key) {
                self.free = down;
                return false; // Windows still sees it: Alt+Tab works while the mouse looks around
            }
            // The camera has its own key: the cursor is free when the game comes to the front, so its
            // menus can be clicked, and the player turns the camera on when the match starts.
            if key_matches(camera, key) {
                if down && !self.camera_held {
                    self.camera = !self.camera;
                }
                self.camera_held = down;
                return true;
            }
            // While the cursor is free in a game with a camera, the mouse buttons are the cursor's:
            // menus need clicks. Without a camera, a button given to a control is that control's, and
            // so is the release of one pressed while the camera looked (K3).
            if mouse_key(key) && !self.looking() && (down || !self.holds(key)) {
                return false;
            }
        }

        // The bindings a press goes to: those of the key with the most of the held modifiers (Ctrl+Q
        // over Q while Ctrl is down; Q alone when there is no Ctrl+Q). A key that holds a binding
        // already repeats: it stays that binding's, whichever modifier was let go meanwhile (K5).
        let bound = |c: &Control| c.keyed() && key_matches(c.key, key);
        let repeats = down
            && self
                .profile
                .controls
                .iter()
                .zip(&self.held)
                .any(|(c, &held)| held && bound(c));
        let fits = |c: &Control, held: bool| if repeats { held } else { c.mods & !mods == 0 };
        let chord = self
            .profile
            .controls
            .iter()
            .zip(&self.held)
            .filter(|(c, held)| down && bound(c) && fits(c, **held))
            .map(|(c, _)| c.mods.count_ones())
            .max();

        let mut taken = false;
        for i in 0..self.profile.controls.len() {
            let c = &self.profile.controls[i];
            if c.kind == ControlKind::Joystick {
                if chord.is_some_and(|modifiers| modifiers > 0) {
                    continue; // a combination took the key (or the button)
                }
                if key_matches(c.walk, key) {
                    if down {
                        self.walk_held = true;
                        self.walk_to = None;
                        self.walk = None; // a new walk replaces the last click's
                    } else if self.walk_held {
                        self.walk_held = false;
                        self.walk_to = Some(self.cursor);
                    }
                } else {
                    let state = if key_matches(c.up, key) {
                        &mut self.up
                    } else if key_matches(c.left, key) {
                        &mut self.left
                    } else if key_matches(c.down, key) {
                        &mut self.down
                    } else if key_matches(c.right, key) {
                        &mut self.right
                    } else {
                        continue;
                    };
                    *state = down;
                    if down {
                        // the keys take over from a click's walk
                        self.walk_to = None;
                        self.walk = None;
                    }
                }
                self.update_joystick();
                taken = true;
                continue;
            }
            if !bound(c) {
                continue;
            }
            // This key event is for the control: the press of its combination, the release of its press.
            let mine = if down {
                fits(c, self.held[i]) && Some(c.mods.count_ones()) == chord
            } else {
                taken = true; // its press was the key map's (or reached nobody)
                self.held[i]
            };
            if !mine {
                continue;
            }
            taken = true;
            let (kind, at, to, duration) = (c.kind, c.at, c.to, c.duration_ms);
            let fresh = down && !self.held[i]; // not the key's auto-repeat
            self.held[i] = down;
            let owner = Owner::Control(i);
            let slot = self.tap_finger(owner);
            if kind == ControlKind::Tap && duration <= 0 {
                if !down {
                    if let Some(s) = slot {
                        self.fingers[s].want = false;
                    }
                    continue;
                }
                // A repeat asks again when all eight fingers were down at the press.
                let s = match slot {
                    Some(s) => s,
                    None => {
                        let Some(s) = self.free_tap_finger(owner) else { continue };
                        self.fingers[s].anchor = at;
                        self.fingers[s].target = at;
                        s
                    }
                };
                let f = &mut self.fingers[s];
                if f.down && !f.want {
                    f.relift = true; // let go and pressed again before a frame: lift it first (K6)
                }
                f.timed = false;
                f.swipe = false;
                f.arrived = false;
                f.want = true;
                f.latched = true;
                continue;
            }
            if !down {
                if kind == ControlKind::Skill
                    && let Some(s) = slot
                {
                    self.fingers[s].want = false; // casts once its aim went out
                }
                continue;
            }
            if !fresh {
                continue;
            }
            let Some(s) = slot.or_else(|| self.free_tap_finger(owner)) else {
                continue;
            };
            let f = &mut self.fingers[s];
            f.relift = f.down; // the last one's finger has not lifted yet: lift it first
            f.anchor = at;
            f.target = at;
            f.arrived = false;
            f.started_at = 0;
            f.swipe = kind == ControlKind::Swipe;
            f.timed = kind != ControlKind::Skill;
            match kind {
                ControlKind::Skill => {
                    f.aim = true;
                    f.aimed = false;
                }
                ControlKind::Swipe => {
                    f.swipe_end = to;
                    f.duration_ms = u64::from(if duration > 0 { duration } else { DEFAULT_SWIPE_MS }.unsigned_abs());
                }
                _ => f.duration_ms = u64::from(duration.unsigned_abs()),
            }
            f.want = true;
            f.latched = true;
        }
        taken
    }

    /// Mouse movement in physical pixels; used while [`Mapper::looking`] (`Move`).
    pub fn motion(&mut self, dx: i32, dy: i32) {
        if !self.looking() {
            return;
        }
        if let Some(look) = self.profile.controls.iter().find(|c| c.kind == ControlKind::Look) {
            self.look.0 += f64::from(dx) * look.sensitivity;
            self.look.1 += f64::from(dy) * look.sensitivity;
        }
    }

    /// The free cursor's left button over the game: a finger where it points (`at` from 0 to 1 across
    /// the game). It comes from the same touchscreen as the keys' fingers: Android cancels a touch
    /// when another device starts one in the same window, so a click through WsaClient would lift the
    /// joystick's finger.
    pub fn pointer(&mut self, down: bool, at: Point) {
        let slot = self.tap_finger(Owner::Pointer);
        if !down {
            if let Some(s) = slot {
                self.fingers[s].want = false;
            }
            return;
        }
        if !self.enabled {
            return;
        }
        let Some(s) = slot.or_else(|| self.free_tap_finger(Owner::Pointer)) else {
            return;
        };
        let f = &mut self.fingers[s];
        f.relift = f.down; // the last click's finger is still down: lift it before this one
        f.anchor = at;
        f.target = at;
        f.want = true;
        f.latched = true;
    }

    /// The cursor moved with its finger down: a drag.
    pub fn pointer_move(&mut self, at: Point) {
        if let Some(s) = self.tap_finger(Owner::Pointer)
            && self.fingers[s].want
        {
            self.fingers[s].target = at;
        }
    }

    /// Where the joystick's finger goes, as the keys and the walk say.
    fn steer(&mut self, i: usize, width: f64, height: f64, now: u64) {
        let keys = self.joystick_keys();
        let c = &self.profile.controls[i];
        let axis = |plus: bool, minus: bool| f64::from(u8::from(plus)) - f64::from(u8::from(minus));
        let (mut x, mut y) = (axis(self.right, self.left), axis(self.down, self.up));
        if x != 0.0 && y != 0.0 {
            x *= 0.5f64.sqrt();
            y *= 0.5f64.sqrt();
        }
        if keys {
            self.walk_to = None; // the keys walk; a walk button let go meanwhile is forgotten
            self.walk = None;
        } else if c.walk != 0 {
            if let Some(to) = self.walk_to.take() {
                // A click, or the end of a held walk: on toward that point, as long as the way takes.
                let g = to_ground(&self.profile, to, width, height);
                if g.length >= WALK_DEAD_ZONE * height {
                    let seconds = g.length / height / self.profile.walk_speed.max(MIN_WALK_SPEED);
                    self.walk = Some((g.x / g.length, g.y / g.length, now + (seconds * 1000.0) as u64));
                }
            }
            if self.walk_held {
                let g = to_ground(&self.profile, self.cursor, width, height);
                if g.length >= WALK_DEAD_ZONE * height {
                    (x, y) = (g.x / g.length, g.y / g.length); // otherwise the hero stands
                }
            } else if let Some((wx, wy, until)) = self.walk {
                if now >= until {
                    self.walk = None; // there
                } else {
                    (x, y) = (wx, wy);
                }
            }
        }
        let f = &mut self.fingers[JOYSTICK];
        f.want = keys || self.walk_held || self.walk.is_some();
        f.target = Point {
            x: c.at.x + x * c.radius * height / width,
            y: c.at.y + y * c.radius,
        };
    }

    /// Where the look's finger goes: the mouse's motion, as far as it has room.
    fn look_around(&mut self, at: Point, width: f64, height: f64) {
        let looking = self.looking();
        let f = &mut self.fingers[LOOK];
        f.want = looking;
        if !looking {
            self.look = (0.0, 0.0); // nothing waits once the mouse stops looking around
            self.look_at = (0.0, 0.0);
            self.look_edge = false;
        } else if !f.down || f.relift {
            self.look_at = (0.0, 0.0); // it comes down at its start; the motion meanwhile waits
        } else if self.look_edge {
            // At the edge since the last frame: lifted there and down at the start again, both in this
            // frame, so the camera misses no frame; it moves on in the next.
            f.relift = true;
            self.look_at = (0.0, 0.0);
            self.look_edge = false;
        } else if self.look != (0.0, 0.0) {
            // The waiting motion, as far as the finger can go: it stops on the edge of its reach (a
            // square around its start, cut by the edges of the game) and the rest waits for the next
            // drag. A fast turn used to throw the motion away there, so the camera stood still (#137).
            let reach = LOOK_REACH * height;
            // Less than a pixel up to the edge of the game is no room at all (K4).
            let limit = |pixels: f64| if pixels < 1.0 { 0.0 } else { pixels.min(reach) };
            let right = limit((1.0 - LOOK_EDGE_MARGIN - at.x) * width);
            let left = -limit((at.x - LOOK_EDGE_MARGIN) * width);
            let bottom = limit((1.0 - LOOK_EDGE_MARGIN - at.y) * height);
            let top = -limit((at.y - LOOK_EDGE_MARGIN) * height);
            let part = room_for(self.look_at.0, &mut self.look.0, left, right)
                .min(room_for(self.look_at.1, &mut self.look.1, top, bottom))
                .clamp(0.0, 1.0);
            self.look_at.0 += self.look.0 * part;
            self.look_at.1 += self.look.1 * part;
            self.look.0 -= self.look.0 * part;
            self.look.1 -= self.look.1 * part;
            self.look_edge = part < 1.0;
            // At most one drag's worth waits. More piled up during a long fast turn, and the camera
            // kept turning after the mouse had stopped (#143).
            let most = self.look.0.abs().max(self.look.1.abs());
            if most > reach {
                self.look.0 *= reach / most;
                self.look.1 *= reach / most;
            }
        }
        f.target = Point {
            x: at.x + self.look_at.0 / width,
            y: at.y + self.look_at.1 / height,
        };
    }

    /// The next input frame for Android, only what changed (empty: nothing to send). `content` is the
    /// game's part of its window on Android's display and `display` that display's size, both in
    /// physical pixels; `now` in milliseconds (`GetTickCount64`).
    pub fn frame(&mut self, content: &Rect, display: (i32, i32), now: u64) -> Vec<Contact> {
        let (width, height) = (f64::from(content.width()), f64::from(content.height()));
        let mut frame = Vec::new();
        self.began = false;
        if width <= 0.0 || height <= 0.0 {
            return frame;
        }

        // Where the joystick, the look finger and the skills' fingers should be now.
        for i in 0..self.profile.controls.len() {
            match self.profile.controls[i].kind {
                ControlKind::Joystick => self.steer(i, width, height, now),
                ControlKind::Look => self.look_around(self.profile.controls[i].at, width, height),
                _ => {}
            }
        }
        for f in &mut self.fingers[FIRST_TAP..] {
            if f.aim
                && let Some(Owner::Control(i)) = f.owner
                && let Some(skill) = self.profile.controls.get(i)
            {
                f.target = aim(&self.profile, skill, self.cursor, width, height);
            }
        }

        for (s, f) in self.fingers.iter_mut().enumerate() {
            if s >= FIRST_TAP && f.down && !f.relift && f.timed {
                let elapsed = now.saturating_sub(f.started_at);
                if f.swipe {
                    if f.arrived {
                        f.want = false;
                    } else if elapsed >= f.duration_ms {
                        f.target = f.swipe_end;
                        f.arrived = true;
                    } else {
                        let t = elapsed as f64 / f.duration_ms as f64;
                        f.target = Point {
                            x: f.anchor.x + (f.swipe_end.x - f.anchor.x) * t,
                            y: f.anchor.y + (f.swipe_end.y - f.anchor.y) * t,
                        };
                    }
                } else if elapsed >= f.duration_ms {
                    f.want = false;
                }
            }
            let place = |p: Point, flags: u8| Contact {
                slot: s as u8,
                flags,
                x: scale(f64::from(content.left) + p.x.clamp(0.0, 1.0) * width, display.0),
                y: scale(f64::from(content.top) + p.y.clamp(0.0, 1.0) * height, display.1),
                reserved: 0,
            };
            if s == LOOK && f.down && f.relift && f.want {
                // Lifted where it is and down at its start in one frame: Android sees the touch end and
                // a new one begin at once (touch.cpp writes them in order). The move follows in the
                // next frame, as after every touch that begins.
                frame.push(place(f.sent, 0));
                frame.push(place(f.anchor, DOWN));
                f.sent = f.anchor;
                f.relift = false;
            } else if f.down && ((!f.want && !f.latched && (!f.aim || f.aimed)) || f.relift) {
                // lift, where it is (a skill casts)
                frame.push(place(f.sent, 0));
                f.down = false;
                f.relift = false;
            } else if !f.down && (f.want || f.latched) {
                // down at the anchor; the target in the next frame
                frame.push(place(f.anchor, DOWN));
                f.sent = f.anchor;
                f.down = true;
                f.latched = false;
                self.began = true;
                if f.timed {
                    f.started_at = now;
                    f.arrived = false;
                }
            } else if f.down && f.target != f.sent {
                frame.push(place(f.target, DOWN));
                f.sent = f.target;
                f.latched = false;
                f.aimed = f.aim;
            } else {
                f.latched = false;
                if f.down {
                    f.aimed = f.aim; // a skill aimed where it came down (the cursor on the hero)
                }
            }
            if s >= FIRST_TAP && !f.down && !f.want && !f.latched {
                // the tap's slot is free again
                f.owner = None;
                f.timed = false;
                f.swipe = false;
                f.arrived = false;
                f.aim = false;
                f.aimed = false;
            }
        }
        frame
    }

    /// Lifts every finger in the next frames (the key map is turned off or edited).
    pub fn reset(&mut self) {
        for f in &mut self.fingers {
            f.want = false;
            f.latched = false;
            f.timed = false;
            f.swipe = false;
            f.arrived = false;
            f.aimed = true; // a skill that aims lifts in the next frame too
        }
        self.held.fill(false);
        (self.up, self.left, self.down, self.right) = (false, false, false, false);
        self.walk_held = false;
        self.walk_to = None;
        self.walk = None;
        self.free = false;
        self.camera = false;
        self.camera_held = false; // its release may not come here any more (K7)
        self.toggle_held = false;
        self.look = (0.0, 0.0);
        self.look_at = (0.0, 0.0);
        self.look_edge = false;
    }
}

#[cfg(test)]
mod tests;
