// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Where the controls are on the overlay, in pixels of the game's part of the window: the shapes the
//! overlay draws and the editor hits. Port of the geometry of `legacy/src/keymap/Overlay.cpp` (`Pos`,
//! `TapRadius`, `JoyRadius`, `TapRect`, `HeroRadius`, `RangeRadii`, `RangeHandle`, `SlantHandle`,
//! `Label`, `MouseIcon`). Text widths and key names come through [`Style`].

use crate::geometry::Rect;
use crate::keys::{CTRL, SHIFT, mouse_key, vk};
use crate::profile::{Control, Point, Profile};
use wsa_lang::Catalog;

/// A place on the overlay, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spot {
    pub x: f32,
    pub y: f32,
}

impl Spot {
    pub(crate) const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Not further than `reach` from `other`.
    pub(crate) fn within(self, other: Spot, reach: f32) -> bool {
        let (dx, dy) = (self.x - other.x, self.y - other.y);
        dx * dx + dy * dy <= reach * reach
    }
}

/// A box on the overlay, in pixels (`D2D1_RECT_F`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Box2 {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Box2 {
    pub(crate) const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// `half` to both sides of `x`, from `top` to `bottom`.
    pub(crate) fn around(x: f32, half: f32, top: f32, bottom: f32) -> Self {
        Self::new(x - half, top, x + half, bottom)
    }

    pub(crate) fn contains(&self, p: Spot) -> bool {
        p.x >= self.left && p.x <= self.right && p.y >= self.top && p.y <= self.bottom
    }
}

/// The overlay's fonts (`Ui::Font`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Font {
    Body,
    Strong,
    Caption,
    Label,
}

/// What the shapes need of the fonts and the keyboard layout.
pub(crate) trait Style {
    /// The display's DPI.
    fn dpi(&self) -> u32;
    /// A single line's width in pixels.
    fn width(&self, text: &str, font: Font) -> f32;
    /// The key's name as the keyboard layout shows it ("Space", "Leertaste").
    fn key_label(&self, key: u32) -> String;

    /// Pixels of `v` at 96 DPI (`Fonts::F`).
    fn f(&self, v: f32) -> f32 {
        v * self.dpi() as f32 / 96.0
    }
}

/// The overlay over one game: its size, its fonts and its language.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub w: f32,
    pub h: f32,
    pub style: &'a dyn Style,
    pub texts: &'a Catalog<'static>,
}

impl<'a> View<'a> {
    pub(crate) fn new(content: &Rect, style: &'a dyn Style, texts: &'a Catalog<'static>) -> Self {
        Self {
            w: content.width() as f32,
            h: content.height() as f32,
            style,
            texts,
        }
    }

    pub(crate) fn f(&self, v: f32) -> f32 {
        self.style.f(v)
    }

    pub(crate) fn text(&self, id: u32) -> String {
        self.texts.get(id).into_owned()
    }

    pub(crate) fn spot(&self, p: Point) -> Spot {
        Spot::new(p.x as f32 * self.w, p.y as f32 * self.h)
    }

    pub(crate) fn tap_radius(&self) -> f32 {
        self.f(21.0)
    }

    pub(crate) fn hero_radius(&self) -> f32 {
        self.f(24.0)
    }

    /// A joystick's or a skill's radius.
    pub(crate) fn radius(&self, c: &Control) -> f32 {
        c.radius as f32 * self.h
    }

    /// A tap's, a swipe's or a skill's key with its modifiers, as the keyboard names them ("Strg+Q").
    pub(crate) fn label(&self, c: &Control) -> String {
        if c.key == 0 {
            return "?".to_owned();
        }
        let mut label = String::new();
        for (modifier, key) in [(CTRL, vk::CONTROL), (SHIFT, vk::SHIFT)] {
            if c.mods & modifier != 0 {
                label.push_str(&self.style.key_label(key));
                label.push('+');
            }
        }
        label + &self.style.key_label(c.key)
    }

    /// A tap's shape: a disc, or a pill when its key's name is long ("Space").
    pub(crate) fn tap_box(&self, c: &Control) -> Box2 {
        let at = self.spot(c.at);
        let r = self.tap_radius();
        let mut half = r;
        if c.key != 0 && (!mouse_key(c.key) || c.mods != 0) {
            half = half.max(self.style.width(&self.label(c), Font::Strong) / 2.0 + self.f(10.0));
        }
        Box2::around(at.x, half, at.y - r, at.y + r)
    }

    /// A skill's range around the hero: an oval, as the camera's slant squashes the ground (#166); half
    /// its width and half its height.
    pub(crate) fn range_radii(&self, p: &Profile, skill: &Control) -> (f32, f32) {
        let across = skill.range as f32 * self.h;
        (across, across * p.perspective as f32)
    }

    /// The chosen skill's range has two handles: the green one at its side sets how far the skill
    /// reaches...
    pub(crate) fn range_handle(&self, p: &Profile, skill: &Control) -> Spot {
        let hero = self.spot(p.hero);
        let across = self.range_radii(p, skill).0;
        let right = hero.x + across;
        Spot::new(
            if right <= self.w - self.f(8.0) {
                right
            } else {
                hero.x - across
            },
            hero.y,
        )
    }

    /// ...the white one at its top (its bottom near the top edge) the slant of every skill.
    pub(crate) fn slant_handle(&self, p: &Profile, skill: &Control) -> Spot {
        let hero = self.spot(p.hero);
        let depth = self.range_radii(p, skill).1;
        let top = hero.y - depth;
        Spot::new(hero.x, if top >= self.f(8.0) { top } else { hero.y + depth })
    }
}

/// Drawn as a small mouse: a button with no modifiers.
pub(crate) fn mouse_icon(c: &Control) -> bool {
    c.mods == 0 && matches!(c.key, vk::LBUTTON | vk::RBUTTON | vk::MBUTTON)
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::keys;

    /// Seven pixels a character at 96 DPI, keys by their key map names.
    pub(crate) struct Plain;

    impl Style for Plain {
        fn dpi(&self) -> u32 {
            96
        }
        fn width(&self, text: &str, _: Font) -> f32 {
            text.chars().count() as f32 * 7.0
        }
        fn key_label(&self, key: u32) -> String {
            keys::key_name(key)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Plain;
    use super::*;

    #[test]
    fn shapes() {
        let texts = crate::texts::catalog();
        let v = View::new(&Rect::new(50, 50, 1050, 550), &Plain, &texts);
        assert_eq!((v.w, v.h, v.tap_radius()), (1000.0, 500.0, 21.0));
        let mut c = Control {
            at: Point::new(0.5, 0.5),
            key: u32::from(b'Q'),
            ..Control::default()
        };
        assert_eq!(v.tap_box(&c), Box2::new(479.0, 229.0, 521.0, 271.0));
        c.mods = CTRL | SHIFT;
        assert_eq!(v.label(&c), "Ctrl+Shift+Q");
        assert_eq!(v.tap_box(&c), Box2::new(448.0, 229.0, 552.0, 271.0)); // a pill
        assert!(!mouse_icon(&c));
        c.key = vk::LBUTTON;
        c.mods = 0;
        assert!(mouse_icon(&c));
        assert_eq!(v.tap_box(&c).left, 479.0);
        c.key = 0;
        assert_eq!(v.label(&c), "?");
    }

    #[test]
    fn the_range_handles_stay_on_the_game() {
        let texts = crate::texts::catalog();
        let v = View::new(&Rect::new(0, 0, 1000, 500), &Plain, &texts);
        let mut p = Profile::default();
        let skill = Control {
            range: 0.4,
            ..Control::default()
        };
        let (across, depth) = v.range_radii(&p, &skill);
        assert!(across == 200.0 && (depth - 120.0).abs() < 0.001);
        assert_eq!(v.range_handle(&p, &skill), Spot::new(700.0, 250.0));
        assert!(v.slant_handle(&p, &skill).within(Spot::new(500.0, 130.0), 0.001));
        p.hero = Point::new(0.9, 0.1);
        assert_eq!(v.range_handle(&p, &skill), Spot::new(700.0, 50.0));
        assert!(v.slant_handle(&p, &skill).within(Spot::new(900.0, 170.0), 0.001));
    }
}
