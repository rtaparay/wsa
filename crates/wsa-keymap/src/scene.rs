// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the overlay shows: the key map's controls over the game, and the editor. Port of the drawing of
//! `legacy/src/keymap/Overlay.cpp` (`DrawControl`, `DrawMouse`, `KeyDisc`, `DrawKey`, `DrawDurationTag`,
//! `DrawHero`, `DrawRange`, `DrawToolbar`, `DrawEditor`, `DrawPlay`).

use crate::draw::{Canvas, Color};
use crate::editor::{Action, Editor, ToolButton, swipe_duration};
use crate::keys::vk;
use crate::profile::{Control, ControlKind, Profile};
use crate::view::{Box2, Font, Spot, View, mouse_icon};
use wsa_lang::ids::{IDS_KM_FREE_CURSOR, IDS_KM_HERO};

// Over a game, whatever the theme: dark discs, white text, the Android green for what is chosen.
const GREEN: Color = green(1.0);
const BUTTON: Color = Color::rgb(0x2C_2C_2C, 0.92);
const BUTTON_OFF: Color = Color::rgb(0x2C_2C_2C, 0.55);
const SAVE: Color = Color::rgb(0x1F_8F_55, 1.0);

const fn green(a: f32) -> Color {
    Color::rgb(0x3D_DC_84, a)
}

/// The key map in play.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Play<'a> {
    pub profile: &'a Profile,
    /// The mouse looks around: the cursor is hidden and the overlay says how to get it back.
    pub looking: bool,
    /// The skill whose key is held: its range is shown.
    pub aiming: Option<usize>,
}

struct Scene<'a> {
    c: &'a Canvas<'a>,
    v: View<'a>,
    editing: bool,
    looking: bool,
    profile: &'a Profile,
}

impl Scene<'_> {
    fn f(&self, v: f32) -> f32 {
        self.v.f(v)
    }

    /// A short text in a pill whose top's middle is at `top`.
    fn pill(&self, text: &str, top: Spot, height: f32, pad: f32, fill: f32, alpha: f32) {
        let half = self.v.style.width(text, Font::Caption) / 2.0 + self.f(pad);
        let pill = Box2::around(top.x, half, top.y, top.y + self.f(height));
        self.c.fill(pill, Color::black(fill * alpha), self.f(height / 2.0));
        self.c.text(text, pill, Font::Caption, Color::white(alpha));
    }

    /// A small mouse with the button that is pressed filled in.
    fn mouse(&self, at: Spot, button: u32, alpha: f32) {
        let (w, h, split) = (self.f(12.0), self.f(17.0), self.f(7.0));
        let body = Box2::around(at.x, w / 2.0, at.y - h / 2.0, at.y + h / 2.0);
        let (one, two) = (self.f(1.0), self.f(2.0));
        let (top, bottom) = (body.top + one, body.top + split);
        match button {
            vk::LBUTTON => self.c.fill(Box2::new(body.left + one, top, at.x, bottom), GREEN, two),
            vk::RBUTTON => self.c.fill(Box2::new(at.x, top, body.right - one, bottom), GREEN, two),
            vk::MBUTTON => {
                let wheel = Box2::around(at.x, self.f(1.5), body.top + two, bottom - one);
                self.c.fill(wheel, GREEN, 0.0);
            }
            _ => {}
        }
        let white = Color::white(alpha);
        self.c.outline(body, white, w / 2.0, self.f(1.4));
        let line = |a, b| self.c.line(a, b, white, self.f(1.2));
        line(Spot::new(at.x, body.top), Spot::new(at.x, bottom));
        line(Spot::new(body.left, bottom), Spot::new(body.right, bottom));
    }

    fn key_disc(&self, at: Spot, radius: f32, key: u32, alpha: f32, asked: bool) {
        self.c
            .disc(at, radius, if asked { GREEN } else { Color::black(0.55 * alpha) });
        self.c.ring(at, radius, Color::white(0.85 * alpha), self.f(1.2));
        let label = if key != 0 {
            self.v.style.key_label(key)
        } else {
            "?".to_owned()
        };
        let half = radius.max(self.v.style.width(&label, Font::Label) / 2.0 + self.f(4.0));
        let place = Box2::around(at.x, half, at.y - radius, at.y + radius);
        self.c.text(&label, place, Font::Label, Color::white(alpha));
    }

    /// A tap's, a swipe's or a skill's button with its key.
    fn button(&self, c: &Control, fill: f32, edge: Color, stroke: f32, alpha: f32) {
        let place = self.v.tap_box(c);
        let r = self.v.tap_radius();
        self.c.fill(place, Color::black(fill * alpha), r);
        self.c.outline(place, edge, r, stroke);
        if mouse_icon(c) {
            self.mouse(self.v.spot(c.at), c.key, alpha);
        } else {
            self.c.text(&self.v.label(c), place, Font::Strong, Color::white(alpha));
        }
    }

    fn duration(&self, at: Spot, ms: i32, alpha: f32) {
        let top = at.y + self.v.tap_radius() + self.f(4.0);
        self.pill(&format!("{ms} ms"), Spot::new(at.x, top), 16.0, 6.0, 0.6, alpha);
    }

    fn control(&self, c: &Control, alpha: f32, chosen: Option<Option<usize>>) {
        let asked = chosen.flatten();
        let chosen = chosen.is_some();
        let at = self.v.spot(c.at);
        let r = self.v.tap_radius();
        let pick = |on: f32, off: f32| self.f(if chosen { on } else { off });
        let stroke = pick(3.0, 1.5);
        let edge = if chosen { GREEN } else { Color::white(0.85 * alpha) };
        match c.kind {
            ControlKind::Tap => {
                self.button(c, 0.5, edge, stroke, alpha);
                if c.duration_ms > 0 {
                    self.duration(at, c.duration_ms, alpha);
                }
            }
            ControlKind::Swipe => {
                let to = self.v.spot(c.to);
                let (dx, dy) = (to.x - at.x, to.y - at.y);
                let length = dx.hypot(dy);
                let end = pick(8.0, 6.0);
                if length > self.f(6.0) {
                    let (ux, uy) = (dx / length, dy / length);
                    let tip = Spot::new(to.x - ux * end, to.y - uy * end);
                    self.c.line(at, tip, edge, pick(2.6, 1.8));
                    let head = self.f(10.0);
                    for side in [head * 0.55, head * -0.55] {
                        let barb = Spot::new(tip.x - ux * head - uy * side, tip.y - uy * head + ux * side);
                        self.c.line(tip, barb, edge, pick(2.4, 1.7));
                    }
                }
                self.c
                    .disc(to, end, if chosen { GREEN } else { Color::black(0.55 * alpha) });
                self.c.ring(to, end, edge, self.f(1.4));
                self.button(c, 0.55, edge, stroke, alpha);
                if self.editing {
                    self.duration(at, swipe_duration(c), alpha);
                }
            }
            ControlKind::Joystick => {
                let radius = self.v.radius(c);
                self.c.disc(at, radius, Color::black(0.28 * alpha));
                self.c.ring(at, radius, edge, stroke);
                let disc = self.f(13.0);
                // The walk button in the middle (MOBA): it walks the hero to the cursor.
                match c.walk {
                    0 => self.c.disc(at, self.f(6.0), Color::white(0.7 * alpha)),
                    vk::LBUTTON | vk::RBUTTON | vk::MBUTTON => self.mouse(at, c.walk, alpha),
                    walk => self.key_disc(at, disc, walk, alpha, false),
                }
                // Its keys; a MOBA joystick may have none (the mouse walks): they show up in the editor
                // while it is chosen, where pressing keys adds them.
                if c.has_keys() || (self.editing && chosen) {
                    let spots = [
                        (c.up, 0.0, -radius),
                        (c.left, -radius, 0.0),
                        (c.down, 0.0, radius),
                        (c.right, radius, 0.0),
                    ];
                    for (i, (key, x, y)) in spots.into_iter().enumerate() {
                        self.key_disc(Spot::new(at.x + x, at.y + y), disc, key, alpha, asked == Some(i));
                    }
                }
            }
            ControlKind::Look => {
                self.c.disc(at, r, Color::black(0.45 * alpha));
                self.c.ring(at, r, edge, stroke);
                let white = Color::white(alpha);
                for (x, y) in [(0.0, -r), (0.0, r), (-r, 0.0), (r, 0.0)] {
                    let mark = |k: f32| Spot::new(at.x + x * k, at.y + y * k);
                    self.c.line(mark(0.85), mark(0.45), white, self.f(1.5));
                }
                self.c.disc(at, self.f(2.5), white);
                // the camera's key
                let corner = Spot::new(at.x + r * 0.95, at.y - r * 0.95);
                self.key_disc(corner, self.f(11.0), c.key, alpha, chosen);
                if self.looking {
                    // how to get the cursor back
                    let key = self.v.style.key_label(self.profile.free_cursor);
                    let hint = self.v.texts.format(IDS_KM_FREE_CURSOR, &[&key]);
                    self.pill(&hint, Spot::new(at.x, at.y + r + self.f(6.0)), 20.0, 8.0, 0.5, alpha);
                }
            }
            ControlKind::Skill => {
                // Its key on the button, the ring its finger drags within, and an arrow: aimed with the
                // mouse.
                let reach = self.v.radius(c);
                let ring = if self.editing { 0.5 } else { 0.25 };
                self.c.ring(at, reach, Color::white(ring * alpha), self.f(1.2));
                self.button(c, 0.5, edge, stroke, alpha);
                let k = 0.5f32.sqrt();
                let (from, to, head) = (r + self.f(3.0), reach.max(r + self.f(16.0)), self.f(7.0));
                let tip = Spot::new(at.x + to * k, at.y - to * k);
                let width = self.f(1.6);
                self.c
                    .line(Spot::new(at.x + from * k, at.y - from * k), tip, edge, width);
                for side in [head * 0.55 * k, head * -0.55 * k] {
                    let barb = Spot::new(tip.x - head * k + side, tip.y + head * k + side);
                    self.c.line(tip, barb, edge, width);
                }
            }
        }
    }

    /// The hero's figure (the editor of a MOBA key map): walking and skills aim from it.
    fn hero(&self, chosen: bool) {
        let at = self.v.spot(self.profile.hero);
        let edge = if chosen { GREEN } else { Color::white(0.9) };
        let r = self.v.hero_radius();
        self.c.disc(at, r, Color::black(0.45));
        self.c.ring(at, r, edge, self.f(if chosen { 3.0 } else { 1.5 }));
        self.c.disc(Spot::new(at.x, at.y - self.f(7.0)), self.f(5.5), edge);
        let body = Box2::around(at.x, self.f(9.0), at.y + self.f(1.0), at.y + self.f(13.0));
        self.c.fill(body, edge, self.f(7.0));
        self.pill(
            &self.v.text(IDS_KM_HERO),
            Spot::new(at.x, at.y + r + self.f(4.0)),
            16.0,
            6.0,
            0.6,
            1.0,
        );
    }

    fn range(&self, skill: &Control) {
        let radii = self.v.range_radii(self.profile, skill);
        self.c
            .oval(self.v.spot(self.profile.hero), radii, green(0.8), self.f(1.6));
        let (range, slant) = (
            self.v.range_handle(self.profile, skill),
            self.v.slant_handle(self.profile, skill),
        );
        self.c.disc(range, self.f(7.0), GREEN);
        self.c.ring(range, self.f(7.0), Color::white(1.0), self.f(1.2));
        self.c.disc(slant, self.f(7.0), Color::white(1.0));
        self.c.ring(slant, self.f(7.0), GREEN, self.f(1.6));
    }

    fn tool_button(&self, b: &ToolButton) {
        let fill = match (b.action, b.enabled) {
            (Action::Save, _) => SAVE,
            (_, true) => BUTTON,
            (_, false) => BUTTON_OFF,
        };
        self.c.fill(b.rect, fill, self.f(6.0));
        self.c.stroke(b.rect, Color::white(0.12), self.f(6.0), 1.0);
        let mut place = b.rect;
        if let Some(checked) = b.check {
            let size = self.f(14.0);
            let (left, middle) = (b.rect.left + size, (b.rect.top + b.rect.bottom) / 2.0);
            let square = Box2::new(left, middle - size / 2.0, left + size, middle + size / 2.0);
            if checked {
                self.c.fill(square, SAVE, self.f(3.0));
                let mark = |x: f32, y: f32| Spot::new(left + size * x, middle + size * y);
                for (a, b) in [
                    (mark(0.22, 0.02), mark(0.42, 0.22)),
                    (mark(0.42, 0.22), mark(0.78, -0.2)),
                ] {
                    self.c.line(a, b, Color::white(1.0), self.f(1.6));
                }
            } else {
                self.c.stroke(square, Color::white(0.7), self.f(3.0), self.f(1.2));
            }
            place.left = square.right;
        }
        let white = Color::white(if b.enabled { 1.0 } else { 0.4 });
        self.c.text(&b.text, place, Font::Body, white);
    }

    /// The help at the bottom of the game.
    fn help(&self, lines: &[String]) {
        let line_height = self.f(22.0);
        let widest = lines
            .iter()
            .map(|line| self.v.style.width(line, Font::Body))
            .fold(0.0, f32::max);
        let width = (widest + self.f(32.0)).min(self.v.w - self.f(16.0));
        let bottom = self.v.h - self.f(16.0);
        let top = bottom - lines.len() as f32 * line_height - self.f(12.0);
        let pill = Box2::around(self.v.w / 2.0, width / 2.0, top, bottom);
        self.c.fill(pill, BUTTON, self.f(8.0));
        let mut y = top + self.f(6.0);
        for (i, line) in lines.iter().enumerate() {
            let place = Box2::new(pill.left + self.f(12.0), y, pill.right - self.f(12.0), y + line_height);
            let (font, alpha) = if i == 0 {
                (Font::Body, 1.0)
            } else {
                (Font::Caption, 0.75)
            };
            self.c.text(line, place, font, Color::white(alpha));
            y += line_height;
        }
    }
}

/// The editor over the game.
pub(crate) fn draw_editor(c: &Canvas<'_>, v: View<'_>, editor: &Editor) {
    let scene = Scene {
        c,
        v,
        editing: true,
        looking: false,
        profile: editor.profile(),
    };
    c.fill(Box2::new(0.0, 0.0, v.w, v.h), Color::black(0.32), 0.0);
    for (i, control) in scene.profile.controls.iter().enumerate() {
        let chosen = (editor.chosen() == Some(i)).then(|| editor.asked_key());
        scene.control(control, 1.0, chosen);
    }
    if scene.profile.moba() {
        if let Some(skill) = editor.chosen_control().filter(|c| c.kind == ControlKind::Skill) {
            scene.range(skill);
        }
        scene.hero(editor.hero_chosen());
    }
    for button in editor.toolbar(&v) {
        scene.tool_button(&button);
    }
    scene.help(&editor.help(&v));
}

/// The key map in play. Every pixel over the game is the overlay's (a layered window lets the mouse
/// through where it is fully clear): WsaClient sees no mouse while the key map plays, as a mouse that
/// hovers or clicks there is another input device to Android, and a new device cancels the fingers of
/// held keys (InputState::shouldCancelPreviousStream). Clicks become fingers of our touchscreen instead
/// (`session.rs`), and the cursor is hidden while the mouse looks.
pub(crate) fn draw_play(c: &Canvas<'_>, v: View<'_>, play: Play<'_>) {
    c.fill(Box2::new(0.0, 0.0, v.w, v.h), Color::black(2.0 / 255.0), 0.0);
    if !play.profile.hints {
        return;
    }
    let scene = Scene {
        c,
        v,
        editing: false,
        looking: play.looking,
        profile: play.profile,
    };
    for control in &play.profile.controls {
        scene.control(control, 0.6, None);
    }
    // The held skill's range, to compare with the circle the game draws around the hero.
    let aiming = play.aiming.and_then(|i| play.profile.controls.get(i));
    if let Some(skill) = aiming.filter(|c| c.kind == ControlKind::Skill) {
        let radii = v.range_radii(play.profile, skill);
        c.oval(v.spot(play.profile.hero), radii, green(0.6), v.f(1.6));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::Graphics;
    use crate::geometry::Rect;
    use crate::profile::parse_profile;

    const KEY_MAP: &str = r#"{"controls":[
        {"type":"joystick","x":0.15,"y":0.7,"radius":0.12,"walk":"RButton"},
        {"type":"look","x":0.65,"y":0.45},
        {"type":"tap","key":"Space","x":0.9,"y":0.8,"duration":50},
        {"type":"tap","key":"LButton","x":0.9,"y":0.6},
        {"type":"swipe","key":"Ctrl+E","x":0.3,"y":0.35,"toX":0.4,"toY":0.25},
        {"type":"skill","key":"Q","x":0.75,"y":0.75,"radius":0.1,"range":0.3}]}"#;

    /// Draws `scene` (nothing is shown) and, with WSA_KEYMAP_BMP_DIR set, writes it there to look at.
    fn painted(name: &str, dpi: u32, scene: impl FnOnce(&Canvas<'_>, View<'_>)) -> Graphics {
        let (width, height) = (1600, 900);
        let mut graphics = Graphics::new().expect("Direct2D");
        graphics.set_dpi(dpi);
        let texts = crate::texts::catalog();
        graphics
            .paint(width, height, |c| {
                scene(c, View::new(&Rect::new(0, 0, width, height), c.fonts(), &texts));
            })
            .expect("a surface");
        if let Some(folder) = std::env::var_os("WSA_KEYMAP_BMP_DIR") {
            let size = (width * height * 4) as u32;
            let mut file = b"BM".to_vec();
            for field in [
                size + 54,
                0,
                54,
                40,
                width as u32,
                (-height) as u32,
                1 | 32 << 16,
                0,
                size,
                0,
                0,
                0,
                0,
            ] {
                file.extend(field.to_le_bytes());
            }
            for y in 0..height {
                for x in 0..width {
                    // over a mid grey game
                    let p = graphics.pixel(x, y);
                    let under = 0x70 * (255 - (p >> 24)) / 255;
                    file.extend([p as u8, (p >> 8) as u8, (p >> 16) as u8].map(|v| (u32::from(v) + under) as u8));
                    file.push(255);
                }
            }
            std::fs::write(std::path::Path::new(&folder).join(format!("{name}.bmp")), file).unwrap();
        }
        graphics
    }

    fn profile() -> Profile {
        parse_profile(KEY_MAP.as_bytes()).unwrap()
    }

    #[test]
    fn the_key_map_in_play_covers_the_game() {
        let p = profile();
        let graphics = painted("play", 96, |c, v| {
            draw_play(
                c,
                v,
                Play {
                    profile: &p,
                    looking: true,
                    aiming: Some(5),
                },
            );
        });
        assert_eq!(graphics.pixel(5, 5) >> 24, 2); // nearly clear, and still the overlay's
        assert!(graphics.pixel(1040, 405) >> 24 > 100); // the camera's middle
        let oval = graphics.pixel(800 + 270, 450); // the skill's range: 0.3 of 900
        assert!((oval >> 8 & 0xFF) > (oval >> 16 & 0xFF), "{oval:08X}");
    }

    #[test]
    fn hints_off_leaves_the_clear_cover() {
        let mut p = profile();
        p.hints = false;
        let play = Play {
            profile: &p,
            looking: false,
            aiming: None,
        };
        let graphics = painted("hidden", 96, |c, v| draw_play(c, v, play));
        assert!(
            [(1040, 405), (240, 630), (1440, 720)]
                .iter()
                .all(|&(x, y)| graphics.pixel(x, y) >> 24 == 2)
        );
    }

    #[test]
    fn the_editor_is_drawn() {
        for (name, dpi, chosen) in [("editor-skill", 96, (1200, 675)), ("editor-joystick", 144, (240, 630))] {
            let mut editor = Editor::new(profile());
            let graphics = painted(name, dpi, |c, v| {
                editor.press(&v, chosen);
                editor.release();
                editor.click(&v, vk::XBUTTON1, chosen);
                draw_editor(c, v, &editor);
            });
            let alpha = graphics.pixel(5, 450) >> 24;
            assert!((80..=83).contains(&alpha), "{alpha}"); // 0.32
            assert!(graphics.pixel(800, 870) >> 24 > 200); // the help
        }
    }
}
