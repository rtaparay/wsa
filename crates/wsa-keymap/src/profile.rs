// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A game's key map: which keys and mouse buttons touch where. Port of
//! `legacy/src/keymap/Profile.{h,cpp}` (the key names are in [`crate::keys`]).
//!
//! One JSON file per Android package in `%LOCALAPPDATA%\WSA-Rust\keymaps` (`<package>.json`),
//! removed with "Remove everything". The C++ kept them in `%LOCALAPPDATA%\WSA-Next\keymaps`: the
//! folder follows the product ([`wsa_core::paths::log_folder`]), the format does not change, so a
//! key map copied from WSA-Next loads unchanged (and the other way round).
//!
//! ```json
//! { "package": "com.example.game", "toggle": "F12", "freeCursor": "LAlt", "hints": true,
//!   "controls": [
//!     { "type": "joystick", "x": 0.15, "y": 0.75, "radius": 0.09, "keys": ["W", "A", "S", "D"] },
//!     { "type": "look", "x": 0.65, "y": 0.45, "sensitivity": 1.0 },
//!     { "type": "tap", "key": "Space", "x": 0.92, "y": 0.80 },
//!     { "type": "tap", "key": "A", "x": 0.20, "y": 0.80, "duration": 50 },
//!     { "type": "swipe", "key": "E", "x": 0.50, "y": 0.70, "toX": 0.50, "toY": 0.35, "duration": 120 } ] }
//! ```
//!
//! A tap's, a swipe's or a skill's key can be a combination with Ctrl, Shift or both (#155):
//! "Ctrl+Q", "Shift+1", "Ctrl+Shift+E". While Ctrl is held, Q is Ctrl+Q's when there is one.
//!
//! MOBA games (#148) add the hero, where the game keeps the player's character on screen, a mouse
//! button that walks the hero to the cursor, and skills aimed with the mouse. Their joystick has no
//! keys unless the player gives it some ("keys": [] or none of them; "" for one that is not there):
//!
//! ```json
//! { "heroX": 0.5, "heroY": 0.5, "walkSpeed": 0.5, "perspective": 0.6,
//!   "controls": [
//!     { "type": "joystick", "x": 0.15, "y": 0.75, "radius": 0.09, "keys": [], "walk": "RButton" },
//!     { "type": "skill", "key": "Q", "x": 0.80, "y": 0.85, "radius": 0.1, "range": 0.4 },
//!     { "type": "tap", "key": "Ctrl+Q", "x": 0.78, "y": 0.70, "duration": 50 } ] }
//! ```
//!
//! Positions are fractions of the game's part of the window (0 to 1 across and down), so they
//! follow it when the window is moved or resized; a joystick's or a skill's radius and a skill's
//! range are fractions of its height, the walking speed is in game heights a second.
//!
//! A MOBA's camera looks at the ground at a slant, so a circle on the ground is an oval on screen:
//! "perspective" is its height over its width (1: seen from straight above). Skills and walking aim
//! on the ground through it, so a skill lands under the cursor and not off to the side (#166).
//!
//! Fixed against the C++ (legacy bug K2): `SaveProfile` checked only that the bytes went into the
//! `std::ofstream` buffer, not that they reached the file when it was closed, so a full disk left a
//! cut `.new` file that then replaced the key map; here and in the C++ now the write is checked to
//! the end before the file replaces the old one.

use crate::json::{self, Value};
use crate::keys::{self, Chord, vk};
use std::path::{Path, PathBuf};

/// A place in the game, 0 to 1 across and down its part of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Across.
    pub x: f64,
    /// Down.
    pub y: f64,
}

impl Default for Point {
    fn default() -> Self {
        Self { x: 0.5, y: 0.5 }
    }
}

impl Point {
    /// A point.
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// What a control does (`ControlKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ControlKind {
    /// A key or mouse button holds a finger down at one point (or taps for `duration_ms`).
    #[default]
    Tap,
    /// A key or mouse button swipes a finger from `at` to `to` over `duration_ms`.
    Swipe,
    /// Four keys move a finger around a centre (diagonals with two keys).
    Joystick,
    /// The mouse drags a finger (camera); the cursor is captured meanwhile.
    Look,
    /// A key holds a skill's button and drags it from the hero toward the cursor; the release casts.
    Skill,
}

/// The look control's key until the player picks another: the key left of 1 on most keyboards.
pub const CAMERA_KEY: u32 = vk::OEM_3;
/// A swipe's duration when the key map gives none.
pub const DEFAULT_SWIPE_MS: i32 = 120;
/// A short tap at least.
pub const MIN_TAP_DURATION_MS: i32 = 10;
/// A swipe at least.
pub const MIN_SWIPE_DURATION_MS: i32 = 20;
/// A short tap or a swipe at most.
pub const MAX_DURATION_MS: i32 = 2000;
/// A joystick's radius when the key map gives none (game heights).
pub const DEFAULT_JOYSTICK_RADIUS: f64 = 0.09;
/// How far a skill's finger drags at most.
pub const DEFAULT_SKILL_RADIUS: f64 = 0.1;
/// How far from the hero the cursor drags a skill all the way.
pub const DEFAULT_SKILL_RANGE: f64 = 0.4;
/// Game heights a second: how long a click walks the hero.
pub const DEFAULT_WALK_SPEED: f64 = 0.5;
/// The walking speed at least.
pub const MIN_WALK_SPEED: f64 = 0.05;
/// The walking speed at most.
pub const MAX_WALK_SPEED: f64 = 5.0;
/// A skill's range at least.
pub const MIN_SKILL_RANGE: f64 = 0.05;
/// A skill's range at most.
pub const MAX_SKILL_RANGE: f64 = 1.5;
/// Honor of Kings measured from #166's screenshots (a cursor at 49 degrees cast at 33); mobile
/// MOBAs tilt their cameras alike. Key maps from before #166 get it too: they aimed as if seen
/// from above.
pub const DEFAULT_PERSPECTIVE: f64 = 0.6;
/// The camera's slant at least.
pub const MIN_PERSPECTIVE: f64 = 0.3;
/// The camera's slant at most (seen from straight above).
pub const MAX_PERSPECTIVE: f64 = 1.0;

/// One control of a key map (`Control`).
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    /// What it does.
    pub kind: ControlKind,
    /// Tap, swipe, skill: the start point; joystick: the centre; look: where a drag starts.
    pub at: Point,
    /// Swipe: the end point.
    pub to: Point,
    /// Tap, swipe, skill: the virtual key (mouse buttons too); look: turns the camera on and off.
    pub key: u32,
    /// Tap, swipe, skill: [`keys::CTRL`], [`keys::SHIFT`] held with the key (Ctrl+Q).
    pub mods: u32,
    /// Joystick: up (0: no key).
    pub up: u32,
    /// Joystick: left (0: no key).
    pub left: u32,
    /// Joystick: down (0: no key).
    pub down: u32,
    /// Joystick: right (0: no key).
    pub right: u32,
    /// Joystick: a mouse button that walks the hero to the cursor (0: none).
    pub walk: u32,
    /// Joystick; skill: how far its finger drags at most (game heights).
    pub radius: f64,
    /// Skill: the cursor this far from the hero drags it all the way.
    pub range: f64,
    /// Look: 1 = the finger moves as far as the mouse would move the cursor.
    pub sensitivity: f64,
    /// Tap: 0 = held while the key is down, more = a short press of this many ms; swipe: its
    /// duration in ms.
    pub duration_ms: i32,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            kind: ControlKind::Tap,
            at: Point::default(),
            to: Point::new(0.66, 0.5),
            key: 0,
            mods: 0,
            up: u32::from(b'W'),
            left: u32::from(b'A'),
            down: u32::from(b'S'),
            right: u32::from(b'D'),
            walk: 0,
            radius: DEFAULT_JOYSTICK_RADIUS,
            range: DEFAULT_SKILL_RANGE,
            sensitivity: 1.0,
            duration_ms: 0,
        }
    }
}

impl Control {
    /// A tap's, a swipe's or a skill's key: these take combinations with Ctrl and Shift (`Keyed`).
    #[must_use]
    pub fn keyed(&self) -> bool {
        matches!(self.kind, ControlKind::Tap | ControlKind::Swipe | ControlKind::Skill)
    }

    /// A joystick that has keys (a MOBA one may walk with the mouse only) (`HasKeys`).
    #[must_use]
    pub fn has_keys(&self) -> bool {
        self.up != 0 || self.left != 0 || self.down != 0 || self.right != 0
    }
}

/// A game's key map (`Profile`).
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// The Android package.
    pub package: String,
    /// Turns the key map on and off for the game (F12).
    pub toggle: u32,
    /// Held, frees the cursor while the mouse looks around (left Alt).
    pub free_cursor: u32,
    /// The controls are drawn over the game.
    pub hints: bool,
    /// Where the game keeps the player's hero: walking and skills aim from it.
    pub hero: Point,
    /// Game heights a second.
    pub walk_speed: f64,
    /// A ground circle's height over its width on screen.
    pub perspective: f64,
    /// The controls.
    pub controls: Vec<Control>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            package: String::new(),
            toggle: vk::F12,
            free_cursor: vk::LMENU,
            hints: true,
            hero: Point::default(),
            walk_speed: DEFAULT_WALK_SPEED,
            perspective: DEFAULT_PERSPECTIVE,
            controls: Vec::new(),
        }
    }
}

impl Profile {
    /// Has a look control (`Looks`).
    #[must_use]
    pub fn looks(&self) -> bool {
        self.controls.iter().any(|c| c.kind == ControlKind::Look)
    }

    /// Walks to the cursor or has a skill: the hero counts (`Moba`).
    #[must_use]
    pub fn moba(&self) -> bool {
        self.controls
            .iter()
            .any(|c| c.kind == ControlKind::Skill || (c.kind == ControlKind::Joystick && c.walk != 0))
    }
}

fn kind_name(kind: ControlKind) -> &'static str {
    match kind {
        ControlKind::Swipe => "swipe",
        ControlKind::Joystick => "joystick",
        ControlKind::Look => "look",
        ControlKind::Skill => "skill",
        ControlKind::Tap => "tap",
    }
}

/// A package name can be a file name only when it is one (it comes from a window class)
/// (`SafeFileName`).
fn safe_file_name(package: &str) -> bool {
    !package.is_empty()
        && package.encode_utf16().count() <= 200
        && !package.starts_with('.')
        && package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// `%LOCALAPPDATA%\WSA-Rust\keymaps`; `None` when Windows does not know the folder (`ProfileFolder`).
#[must_use]
pub fn profile_folder() -> Option<PathBuf> {
    wsa_core::paths::log_folder().map(|folder| folder.join("keymaps"))
}

/// The file of `package`'s key map in `folder`.
#[must_use]
pub fn profile_path(folder: &Path, package: &str) -> PathBuf {
    folder.join(format!("{package}.json"))
}

fn point_of(control: &Value, index: usize) -> Result<Point, String> {
    match (control.get("x").double(), control.get("y").double()) {
        (Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => Ok(Point { x, y }),
        _ => Err(format!("control {}: x and y from 0 to 1", index + 1)),
    }
}

fn key_of(value: &Value, what: &str) -> Result<u32, String> {
    let name = value.string();
    match name.map_or(0, keys::key_from_name) {
        0 => Err(format!("{what}: unknown key \"{}\"", name.unwrap_or(""))),
        key => Ok(key),
    }
}

/// A tap's, a swipe's or a skill's key, maybe with Ctrl and Shift ("Ctrl+Q").
fn chord_of(value: &Value, what: &str) -> Result<Chord, String> {
    let name = value.string();
    let chord = name.map(keys::chord_from_name).unwrap_or_default();
    if chord.key == 0 {
        return Err(format!("{what}: unknown key \"{}\"", name.unwrap_or("")));
    }
    Ok(chord)
}

fn real(v: f64) -> String {
    json::format_real(v)
}

/// Reads a key map (`ParseProfile`). The message of an error says what is wrong, as the C++'s.
pub fn parse_profile(utf8: &[u8]) -> Result<Profile, String> {
    let root = json::parse(utf8)?;
    if !root.is_object() {
        return Err("a key map is a JSON object".to_owned());
    }
    let mut profile = Profile {
        package: root.string_or("package", ""),
        ..Profile::default()
    };
    for (name, target) in [
        ("toggle", &mut profile.toggle),
        ("freeCursor", &mut profile.free_cursor),
    ] {
        if root.get(name).is_null() {
            continue; // the default
        }
        *target = key_of(root.get(name), name)?;
    }
    profile.hints = root.get("hints").boolean().unwrap_or(true);
    if !root.get("heroX").is_null() || !root.get("heroY").is_null() {
        match (root.get("heroX").double(), root.get("heroY").double()) {
            (Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => profile.hero = Point { x, y },
            _ => return Err("heroX and heroY from 0 to 1".to_owned()),
        }
    }
    if !root.get("walkSpeed").is_null() {
        match root.get("walkSpeed").double() {
            Some(speed) if (MIN_WALK_SPEED..=MAX_WALK_SPEED).contains(&speed) => profile.walk_speed = speed,
            _ => {
                return Err(format!(
                    "walkSpeed from {} to {}",
                    real(MIN_WALK_SPEED),
                    real(MAX_WALK_SPEED)
                ));
            }
        }
    }
    if !root.get("perspective").is_null() {
        match root.get("perspective").double() {
            Some(ratio) if (MIN_PERSPECTIVE..=MAX_PERSPECTIVE).contains(&ratio) => profile.perspective = ratio,
            _ => {
                return Err(format!(
                    "perspective from {} to {}",
                    real(MIN_PERSPECTIVE),
                    real(MAX_PERSPECTIVE)
                ));
            }
        }
    }
    for (i, item) in root.get("controls").items().iter().enumerate() {
        let what = format!("control {}", i + 1);
        let mut control = Control::default();
        let kind = item.string_or("type", "tap");
        control.at = point_of(item, i)?;
        match kind.as_str() {
            "tap" => {
                let chord = chord_of(item.get("key"), &what)?;
                control.key = chord.key;
                control.mods = chord.mods;
                if !item.get("duration").is_null() {
                    match item.get("duration").double() {
                        Some(d)
                            if d >= 0.0
                                && (d == 0.0 || d >= f64::from(MIN_TAP_DURATION_MS))
                                && d <= f64::from(MAX_DURATION_MS) =>
                        {
                            control.duration_ms = (d + 0.5) as i32;
                        }
                        _ => {
                            return Err(format!(
                                "{what}: duration is 0 or {MIN_TAP_DURATION_MS} to {MAX_DURATION_MS} ms"
                            ));
                        }
                    }
                }
            }
            "swipe" => {
                control.kind = ControlKind::Swipe;
                let chord = chord_of(item.get("key"), &what)?;
                control.key = chord.key;
                control.mods = chord.mods;
                match (item.get("toX").double(), item.get("toY").double()) {
                    (Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => {
                        control.to = Point { x, y };
                    }
                    _ => return Err(format!("{what}: toX and toY from 0 to 1")),
                }
                control.duration_ms = DEFAULT_SWIPE_MS;
                if !item.get("duration").is_null() {
                    match item.get("duration").double() {
                        Some(d) if d >= f64::from(MIN_SWIPE_DURATION_MS) && d <= f64::from(MAX_DURATION_MS) => {
                            control.duration_ms = (d + 0.5) as i32;
                        }
                        _ => {
                            return Err(format!(
                                "{what}: duration from {MIN_SWIPE_DURATION_MS} to {MAX_DURATION_MS} ms"
                            ));
                        }
                    }
                }
            }
            "joystick" => {
                control.kind = ControlKind::Joystick;
                // No "keys": W, A, S, D. An empty list: none (a MOBA joystick the mouse walks); ""
                // one not there.
                let list = item.get("keys");
                if !list.is_null() {
                    let items = list.items();
                    if !list.is_array() || (!items.is_empty() && items.len() != 4) {
                        return Err(format!(
                            "{what}: a joystick has four keys (up, left, down, right) or none"
                        ));
                    }
                    let mut found = [0u32; 4];
                    for (k, slot) in found.iter_mut().enumerate() {
                        if items.is_empty() || items[k].string().is_some_and(str::is_empty) {
                            continue;
                        }
                        *slot = key_of(&items[k], &what)?;
                    }
                    [control.up, control.left, control.down, control.right] = found;
                }
                if let Some(r) = item.get("radius").double().filter(|r| *r != 0.0) {
                    // 0: written before 0.2.8 (see load_profile)
                    if !(0.0..=0.5).contains(&r) {
                        return Err(format!("{what}: radius above 0, at most 0.5"));
                    }
                    control.radius = r;
                }
                if !item.get("walk").is_null() {
                    control.walk = key_of(item.get("walk"), &what)?;
                }
            }
            "skill" => {
                control.kind = ControlKind::Skill;
                let chord = chord_of(item.get("key"), &what)?;
                control.key = chord.key;
                control.mods = chord.mods;
                control.radius = DEFAULT_SKILL_RADIUS;
                if !item.get("radius").is_null() {
                    match item.get("radius").double() {
                        Some(r) if r > 0.0 && r <= 0.5 => control.radius = r,
                        _ => return Err(format!("{what}: radius above 0, at most 0.5")),
                    }
                }
                if !item.get("range").is_null() {
                    match item.get("range").double() {
                        Some(r) if (MIN_SKILL_RANGE..=MAX_SKILL_RANGE).contains(&r) => control.range = r,
                        _ => {
                            return Err(format!(
                                "{what}: range from {} to {}",
                                real(MIN_SKILL_RANGE),
                                real(MAX_SKILL_RANGE)
                            ));
                        }
                    }
                }
            }
            "look" => {
                control.kind = ControlKind::Look;
                control.key = CAMERA_KEY;
                if !item.get("key").is_null() {
                    control.key = key_of(item.get("key"), &what)?;
                }
                if let Some(s) = item.get("sensitivity").double().filter(|s| *s != 0.0) {
                    if !(0.0..=20.0).contains(&s) {
                        return Err(format!("{what}: sensitivity above 0, at most 20"));
                    }
                    control.sensitivity = s;
                }
            }
            _ => return Err(format!("{what}: type is tap, swipe, joystick, look or skill")),
        }
        profile.controls.push(control);
    }
    if profile.controls.iter().filter(|c| c.kind == ControlKind::Look).count() > 1 {
        return Err("one look control at most".to_owned());
    }
    if profile
        .controls
        .iter()
        .filter(|c| c.kind == ControlKind::Joystick)
        .count()
        > 1
    {
        return Err("one joystick at most".to_owned());
    }
    Ok(profile)
}

/// The key map as its file holds it (`WriteProfile`): the C++'s JSON, member for member.
#[must_use]
pub fn write_profile(profile: &Profile) -> String {
    let controls = profile
        .controls
        .iter()
        .map(|c| {
            let mut item = vec![
                ("type", Value::text(kind_name(c.kind))),
                ("x", Value::real(c.at.x)),
                ("y", Value::real(c.at.y)),
            ];
            match c.kind {
                ControlKind::Tap => {
                    item.push(("key", Value::text(keys::chord_name(c.key, c.mods))));
                    if c.duration_ms > 0 {
                        item.push(("duration", Value::uint(c.duration_ms.unsigned_abs().into())));
                    }
                }
                ControlKind::Swipe => {
                    item.push(("key", Value::text(keys::chord_name(c.key, c.mods))));
                    item.push(("toX", Value::real(c.to.x)));
                    item.push(("toY", Value::real(c.to.y)));
                    let duration = if c.duration_ms > 0 {
                        c.duration_ms
                    } else {
                        DEFAULT_SWIPE_MS
                    };
                    item.push(("duration", Value::uint(duration.unsigned_abs().into())));
                }
                ControlKind::Joystick => {
                    let keys = if c.has_keys() {
                        [c.up, c.left, c.down, c.right]
                            .iter()
                            .map(|&k| Value::text(keys::key_name(k)))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    item.push(("keys", Value::Array(keys)));
                    item.push(("radius", Value::real(c.radius)));
                    if c.walk != 0 {
                        item.push(("walk", Value::text(keys::key_name(c.walk))));
                    }
                }
                ControlKind::Skill => {
                    item.push(("key", Value::text(keys::chord_name(c.key, c.mods))));
                    item.push(("radius", Value::real(c.radius)));
                    item.push(("range", Value::real(c.range)));
                }
                ControlKind::Look => {
                    item.push(("key", Value::text(keys::key_name(c.key))));
                    item.push(("sensitivity", Value::real(c.sensitivity)));
                }
            }
            json::object(item)
        })
        .collect();
    let mut root = vec![
        ("package", Value::text(profile.package.clone())),
        ("toggle", Value::text(keys::key_name(profile.toggle))),
        ("freeCursor", Value::text(keys::key_name(profile.free_cursor))),
        ("hints", Value::Bool(profile.hints)),
    ];
    if profile.moba() {
        root.push(("heroX", Value::real(profile.hero.x)));
        root.push(("heroY", Value::real(profile.hero.y)));
        root.push(("walkSpeed", Value::real(profile.walk_speed)));
        root.push(("perspective", Value::real(profile.perspective)));
    }
    root.push(("controls", Value::Array(controls)));
    json::write(&json::object(root))
}

/// `package`'s key map from `%LOCALAPPDATA%\WSA-Rust\keymaps`; an error when there is none or it
/// cannot be read (the message says which) (`LoadProfile`).
pub fn load_profile(package: &str) -> Result<Profile, String> {
    let folder =
        profile_folder().ok_or_else(|| format!("no key map for {package} (no local application data folder)"))?;
    load_profile_in(&folder, package)
}

/// [`load_profile`] from `folder`.
pub fn load_profile_in(folder: &Path, package: &str) -> Result<Profile, String> {
    if !safe_file_name(package) {
        return Err(format!("\"{package}\" is not a package name"));
    }
    let path = profile_path(folder, package);
    let Ok(text) = std::fs::read(&path) else {
        return Err(format!("no key map for {package} ({})", path.display()));
    };
    let mut profile = parse_profile(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    profile.package = package.to_owned();
    // WSA-Next up to 0.2.7 wrote every fraction as 0 (#89): all its controls sit in the corner.
    // Their keys stay; they are spread across the game, to be moved into place in the editor.
    if spread_unplaced(&mut profile.controls) {
        wsa_core::hooks::log(&format!(
            "keymapper: {} has no positions (saved by WSA-Next 0.2.7 or older): its keys are spread across the game, Ctrl+Shift+K moves them",
            path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
        ));
    }
    Ok(profile)
}

/// Controls that all sit at 0,0 (key maps of WSA-Next 0.2.7 and older) spread across the game;
/// true when they did.
fn spread_unplaced(controls: &mut [Control]) -> bool {
    if controls.is_empty() || !controls.iter().all(|c| c.at.x == 0.0 && c.at.y == 0.0) {
        return false;
    }
    let count = controls.iter().filter(|c| c.kind != ControlKind::Joystick).count() as f64;
    let mut next = 1.0;
    for c in controls.iter_mut() {
        c.at = if c.kind == ControlKind::Joystick {
            Point::new(0.16, 0.7)
        } else {
            let at = Point::new(next / (count + 1.0), 0.5);
            next += 1.0;
            at
        };
    }
    true
}

/// Saves the key map in `%LOCALAPPDATA%\WSA-Rust\keymaps`; the one before stays as
/// `<package>.json.bak` (`SaveProfile`).
pub fn save_profile(profile: &Profile) -> Result<(), String> {
    let folder =
        profile_folder().ok_or_else(|| format!("\"{}\": no local application data folder", profile.package))?;
    save_profile_in(&folder, profile)
}

/// [`save_profile`] into `folder`.
pub fn save_profile_in(folder: &Path, profile: &Profile) -> Result<(), String> {
    if !safe_file_name(&profile.package) {
        return Err(format!("\"{}\" is not a package name", profile.package));
    }
    let _ = std::fs::create_dir_all(folder);
    let path = profile_path(folder, &profile.package);
    let mut temp = path.clone().into_os_string();
    temp.push(".new");
    let temp = PathBuf::from(temp);
    // Unbuffered: an error of any part of the write (a full disk) is seen here (legacy bug K2).
    if let Err(e) = std::fs::write(&temp, write_profile(profile)) {
        let code = e.raw_os_error().map_or(0, |c| c as u32);
        let _ = std::fs::remove_file(&temp);
        return Err(wsa_win::error_text(&temp.display().to_string(), code));
    }
    // The key map before this save stays as <package>.json.bak (one step back, for a slip in the
    // editor).
    let mut backup = path.clone().into_os_string();
    backup.push(".bak");
    crate::sys::replace_file(&path, &temp, Path::new(&backup))
        .map_err(|code| wsa_win::error_text(&path.display().to_string(), code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::CTRL;

    const EXAMPLE: &str = r#"{ "package": "com.example.game", "toggle": "F12", "freeCursor": "LAlt", "hints": true,
      "controls": [
        { "type": "joystick", "x": 0.15, "y": 0.75, "radius": 0.09, "keys": ["W", "A", "S", "D"] },
        { "type": "look", "x": 0.65, "y": 0.45, "sensitivity": 1.0 },
        { "type": "tap", "key": "Space", "x": 0.92, "y": 0.80 },
        { "type": "tap", "key": "A", "x": 0.20, "y": 0.80, "duration": 50 },
        { "type": "swipe", "key": "E", "x": 0.50, "y": 0.70, "toX": 0.50, "toY": 0.35, "duration": 120 } ] }"#;

    const MOBA: &str = r#"{ "package": "com.moba", "heroX": 0.5, "heroY": 0.45, "walkSpeed": 0.5, "perspective": 0.6,
      "controls": [
        { "type": "joystick", "x": 0.15, "y": 0.75, "radius": 0.09, "keys": [], "walk": "RButton" },
        { "type": "skill", "key": "Q", "x": 0.80, "y": 0.85, "radius": 0.1, "range": 0.4 },
        { "type": "tap", "key": "Ctrl+Q", "x": 0.78, "y": 0.70, "duration": 50 } ] }"#;

    fn temp_folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wsa-keymap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn reads_the_documented_examples() {
        let p = parse_profile(EXAMPLE.as_bytes()).unwrap();
        assert_eq!(p.package, "com.example.game");
        assert_eq!((p.toggle, p.free_cursor, p.hints), (vk::F12, vk::LMENU, true));
        assert_eq!(p.controls.len(), 5);
        let joy = &p.controls[0];
        assert_eq!(joy.kind, ControlKind::Joystick);
        assert_eq!([joy.up, joy.left, joy.down, joy.right], [87, 65, 83, 68]);
        assert_eq!(p.controls[1].key, CAMERA_KEY);
        assert_eq!((p.controls[2].key, p.controls[2].duration_ms), (vk::SPACE, 0));
        assert_eq!(p.controls[3].duration_ms, 50);
        assert_eq!(p.controls[4].to, Point::new(0.5, 0.35));
        assert!(p.looks() && !p.moba());

        let m = parse_profile(MOBA.as_bytes()).unwrap();
        assert!(m.moba());
        assert_eq!(m.hero, Point::new(0.5, 0.45));
        assert!(!m.controls[0].has_keys());
        assert_eq!(m.controls[0].walk, vk::RBUTTON);
        assert_eq!((m.controls[2].key, m.controls[2].mods), (u32::from(b'Q'), CTRL));
    }

    #[test]
    fn writes_the_cpp_format() {
        let p = parse_profile(MOBA.as_bytes()).unwrap();
        let text = write_profile(&p);
        let expected = r#"{
  "controls": [
    {
      "keys": [],
      "radius": 0.09,
      "type": "joystick",
      "walk": "RButton",
      "x": 0.15,
      "y": 0.75
    },
    {
      "key": "Q",
      "radius": 0.1,
      "range": 0.4,
      "type": "skill",
      "x": 0.8,
      "y": 0.85
    },
    {
      "duration": 50,
      "key": "Ctrl+Q",
      "type": "tap",
      "x": 0.78,
      "y": 0.7
    }
  ],
  "freeCursor": "LAlt",
  "heroX": 0.5,
  "heroY": 0.45,
  "hints": true,
  "package": "com.moba",
  "perspective": 0.6,
  "toggle": "F12",
  "walkSpeed": 0.5
}
"#;
        assert_eq!(text, expected);
        assert_eq!(parse_profile(text.as_bytes()).unwrap(), p);
        let e = parse_profile(EXAMPLE.as_bytes()).unwrap();
        assert_eq!(parse_profile(write_profile(&e).as_bytes()).unwrap(), e);
        assert!(!write_profile(&e).contains("heroX"));
    }

    #[test]
    fn joystick_keys() {
        let p =
            parse_profile(br#"{"controls":[{"type":"joystick","x":0.1,"y":0.1,"keys":["Up","","Down",""]}]}"#).unwrap();
        let j = &p.controls[0];
        assert_eq!([j.up, j.left, j.down, j.right], [vk::UP, 0, vk::DOWN, 0]);
        let text = write_profile(&p);
        assert!(
            text.contains("\"Up\",\n        \"\",\n        \"Down\",\n        \"\""),
            "{text}"
        );
        assert_eq!(
            parse_profile(br#"{"controls":[{"type":"joystick","x":0.1,"y":0.1,"keys":["W"]}]}"#).unwrap_err(),
            "control 1: a joystick has four keys (up, left, down, right) or none"
        );
        assert_eq!(
            parse_profile(br#"{"controls":[{"type":"joystick","x":0.1,"y":0.1,"keys":"W"}]}"#).unwrap_err(),
            "control 1: a joystick has four keys (up, left, down, right) or none"
        );
        assert_eq!(
            parse_profile(br#"{"controls":[{"type":"joystick","x":0.1,"y":0.1,"keys":[1,"A","S","D"]}]}"#).unwrap_err(),
            "control 1: unknown key \"\""
        );
        // A radius of 0 (key maps before 0.2.8) is the default.
        let old = parse_profile(br#"{"controls":[{"type":"joystick","x":0.1,"y":0.1,"radius":0}]}"#).unwrap();
        assert_eq!(old.controls[0].radius, DEFAULT_JOYSTICK_RADIUS);
    }

    #[test]
    fn errors_say_what_is_wrong() {
        let cases: &[(&str, &str)] = &[
            ("[]", "a key map is a JSON object"),
            (r#"{"toggle":"Nope"}"#, "toggle: unknown key \"Nope\""),
            (r#"{"freeCursor":5}"#, "freeCursor: unknown key \"\""),
            (r#"{"heroX":0.5}"#, "heroX and heroY from 0 to 1"),
            (r#"{"walkSpeed":9}"#, "walkSpeed from 0.05 to 5"),
            (r#"{"perspective":0.1}"#, "perspective from 0.3 to 1"),
            (r#"{"controls":[{"x":2,"y":0}]}"#, "control 1: x and y from 0 to 1"),
            (r#"{"controls":[{"x":0.1,"y":0.1}]}"#, "control 1: unknown key \"\""),
            (
                r#"{"controls":[{"x":0.1,"y":0.1,"key":"Q","duration":5}]}"#,
                "control 1: duration is 0 or 10 to 2000 ms",
            ),
            (
                r#"{"controls":[{"type":"swipe","x":0.1,"y":0.1,"key":"Q"}]}"#,
                "control 1: toX and toY from 0 to 1",
            ),
            (
                r#"{"controls":[{"type":"swipe","x":0.1,"y":0.1,"key":"Q","toX":0,"toY":0,"duration":10}]}"#,
                "control 1: duration from 20 to 2000 ms",
            ),
            (
                r#"{"controls":[{"type":"skill","x":0.1,"y":0.1,"key":"Q","radius":0}]}"#,
                "control 1: radius above 0, at most 0.5",
            ),
            (
                r#"{"controls":[{"type":"skill","x":0.1,"y":0.1,"key":"Q","range":2}]}"#,
                "control 1: range from 0.05 to 1.5",
            ),
            (
                r#"{"controls":[{"type":"look","x":0.1,"y":0.1,"sensitivity":21}]}"#,
                "control 1: sensitivity above 0, at most 20",
            ),
            (
                r#"{"controls":[{"type":"wheel","x":0.1,"y":0.1}]}"#,
                "control 1: type is tap, swipe, joystick, look or skill",
            ),
            (r#"{"controls":[{"type":"wheel"}]}"#, "control 1: x and y from 0 to 1"),
            (
                r#"{"controls":[{"type":"look","x":0.1,"y":0.1},{"type":"look","x":0.2,"y":0.1}]}"#,
                "one look control at most",
            ),
            (
                r#"{"controls":[{"type":"joystick","x":0.1,"y":0.1},{"type":"joystick","x":0.2,"y":0.1}]}"#,
                "one joystick at most",
            ),
        ];
        for (text, error) in cases {
            assert_eq!(parse_profile(text.as_bytes()).unwrap_err(), *error, "{text}");
        }
        assert!(parse_profile(b"{").unwrap_err().starts_with("JSON: "));
    }

    #[test]
    fn defaults_and_rounding() {
        let p = parse_profile(br#"{"toggle":null,"hints":"no","controls":[{"x":0,"y":1,"key":"q","duration":49.6}]}"#)
            .unwrap();
        assert_eq!(
            (p.toggle, p.hints, p.walk_speed, p.perspective),
            (vk::F12, true, 0.5, 0.6)
        );
        assert_eq!((p.controls[0].key, p.controls[0].duration_ms), (u32::from(b'Q'), 50));
        let swipe = parse_profile(br#"{"controls":[{"type":"swipe","x":0,"y":0,"key":"E","toX":1,"toY":1}]}"#).unwrap();
        assert_eq!(swipe.controls[0].duration_ms, DEFAULT_SWIPE_MS);
    }

    #[test]
    fn package_names() {
        assert!(safe_file_name("com.example.game_2"));
        assert!(!safe_file_name(""));
        assert!(!safe_file_name(".hidden"));
        assert!(!safe_file_name("a/b"));
        assert!(!safe_file_name("..\\x"));
        assert!(!safe_file_name("é.x"));
        assert!(!safe_file_name(&"a".repeat(201)));
        assert!(safe_file_name(&"a".repeat(200)));
    }

    #[test]
    fn saves_loads_and_keeps_a_backup() {
        let folder = temp_folder("save");
        let mut p = parse_profile(EXAMPLE.as_bytes()).unwrap();
        save_profile_in(&folder, &p).unwrap();
        assert_eq!(load_profile_in(&folder, "com.example.game").unwrap(), p);
        assert!(
            !profile_path(&folder, "com.example.game")
                .with_extension("json.bak")
                .exists()
        );
        p.hints = false;
        save_profile_in(&folder, &p).unwrap();
        assert!(!load_profile_in(&folder, "com.example.game").unwrap().hints);
        let backup = std::fs::read(folder.join("com.example.game.json.bak")).unwrap();
        assert!(parse_profile(&backup).unwrap().hints);
        assert!(!folder.join("com.example.game.json.new").exists());

        let missing = load_profile_in(&folder, "com.missing").unwrap_err();
        assert!(missing.starts_with("no key map for com.missing ("), "{missing}");
        assert_eq!(
            load_profile_in(&folder, "..\\x").unwrap_err(),
            "\"..\\x\" is not a package name"
        );
        p.package = "a/b".into();
        assert_eq!(
            save_profile_in(&folder, &p).unwrap_err(),
            "\"a/b\" is not a package name"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_file_name_is_the_package() {
        let folder = temp_folder("name");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("com.real.json"),
            br#"{"package":"com.other","controls":[]}"#,
        )
        .unwrap();
        assert_eq!(load_profile_in(&folder, "com.real").unwrap().package, "com.real");
        std::fs::write(folder.join("com.bad.json"), b"{\"controls\":[{\"x\":3,\"y\":0}]}").unwrap();
        let error = load_profile_in(&folder, "com.bad").unwrap_err();
        assert!(
            error.ends_with("com.bad.json: control 1: x and y from 0 to 1"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn key_maps_of_0_2_7_are_spread() {
        let folder = temp_folder("old");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("com.old.json"),
            br#"{"controls":[{"type":"tap","key":"Q","x":0,"y":0},{"type":"joystick","x":0,"y":0},{"type":"tap","key":"E","x":0,"y":0}]}"#,
        )
        .unwrap();
        let p = load_profile_in(&folder, "com.old").unwrap();
        assert_eq!(p.controls[0].at, Point::new(1.0 / 3.0, 0.5));
        assert_eq!(p.controls[1].at, Point::new(0.16, 0.7));
        assert_eq!(p.controls[2].at, Point::new(2.0 / 3.0, 0.5));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
