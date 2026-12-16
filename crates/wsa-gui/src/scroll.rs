// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Vertical scrolling shared by the log and the apps list: port of `Scroller` and `WheelStep` of
//! `legacy/src/gui/Widgets.{h,cpp}`. A thin thumb at the right edge that grows under the mouse.
use crate::d2d::{Canvas, Fonts};
use crate::geom::{RectF, RectI};
use crate::{sys, theme};

/// The state of one scrolled area; all lengths in pixels. Set `content` and `view` after a layout,
/// then [`Scroller::clamp`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Scroller {
    /// How far the content is scrolled up.
    pub offset: f32,
    pub content: f32,
    pub view: f32,
    pub dragging: bool,
    /// The pointer is on the bar.
    pub hot: bool,
    grab_y: f32,
    grab_offset: f32,
}

impl Scroller {
    /// The largest offset.
    #[must_use]
    pub fn max(&self) -> f32 {
        (self.content - self.view).max(0.0)
    }

    /// There is something to scroll.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.content > self.view + 0.5
    }

    /// Scrolled to the end (within a pixel).
    #[must_use]
    pub fn at_end(&self) -> bool {
        self.offset >= self.max() - 1.0
    }

    pub fn clamp(&mut self) {
        self.offset = self.offset.clamp(0.0, self.max());
    }

    pub fn scroll_to(&mut self, offset: f32) {
        self.offset = offset;
        self.clamp();
    }

    /// Scrolls as little as needed to show `top..bottom` of the content.
    pub fn ensure_visible(&mut self, top: f32, bottom: f32) {
        if top < self.offset {
            self.offset = top;
        } else if bottom > self.offset + self.view {
            self.offset = bottom - self.view;
        }
        self.clamp();
    }

    /// The bar's whole length in the area `client`.
    #[must_use]
    pub fn track(client: RectI, f: &Fonts) -> RectF {
        let c = client.to_f();
        RectF::new(
            c.right - f.f(9.0),
            c.top + f.f(3.0),
            c.right - f.f(2.0),
            c.bottom - f.f(3.0),
        )
    }

    #[must_use]
    pub fn thumb(&self, client: RectI, f: &Fonts) -> RectF {
        let t = Self::track(client, f);
        let h = t.height();
        let share = if self.content > 0.0 {
            self.view / self.content
        } else {
            1.0
        };
        let thumb = f.f(24.0).max(h * share).min(h.max(0.0)); // never longer than its track
        let max = self.max();
        let y = t.top
            + if max > 0.0 {
                (h - thumb) * self.offset / max
            } else {
                0.0
            };
        RectF::new(t.left, y, t.right, y + thumb)
    }

    pub fn draw(&self, c: &mut Canvas<'_>, client: RectI) {
        if !self.is_visible() {
            return;
        }
        let (f, p) = (c.fonts(), theme::palette());
        let wide = self.hot || self.dragging;
        let width = f.f(if wide { 6.0 } else { 3.0 });
        let t = self.thumb(client, f);
        let thumb = RectF::new(t.right - width, t.top, t.right, t.bottom);
        c.fill(thumb, if wide { p.thumb_hot } else { p.thumb }, width / 2.0);
    }

    /// `WM_LBUTTONDOWN`: true when it was on the bar (capture the mouse then). Beside the thumb it
    /// scrolls a page.
    pub fn mouse_down(&mut self, (x, y): (i32, i32), client: RectI, f: &Fonts) -> bool {
        if !self.is_visible() || (x as f32) < Self::track(client, f).left - f.f(3.0) {
            return false;
        }
        let thumb = self.thumb(client, f);
        let y = y as f32;
        if y < thumb.top {
            self.offset -= self.view;
        } else if y > thumb.bottom {
            self.offset += self.view;
        }
        self.clamp();
        self.dragging = true;
        self.grab_y = y;
        self.grab_offset = self.offset;
        true
    }

    /// `WM_MOUSEMOVE`: true when something changed (repaint).
    pub fn mouse_move(&mut self, (x, y): (i32, i32), client: RectI, f: &Fonts) -> bool {
        if self.dragging {
            let range = Self::track(client, f).height() - self.thumb(client, f).height();
            let before = self.offset;
            if range > 0.0 {
                self.offset = self.grab_offset + (y as f32 - self.grab_y) * self.max() / range;
            }
            self.clamp();
            return self.offset != before;
        }
        let now = self.is_visible() && x as f32 >= Self::track(client, f).left - f.f(3.0);
        std::mem::replace(&mut self.hot, now) != now
    }

    /// `WM_MOUSEWHEEL`: `step` pixels a notch ([`wheel_step`]); true when the offset changed.
    pub fn wheel(&mut self, delta: i32, step: f32) -> bool {
        const WHEEL_DELTA: f32 = 120.0;
        let before = self.offset;
        self.offset -= delta as f32 / WHEEL_DELTA * step;
        self.clamp();
        self.offset != before
    }
}

/// How far one wheel notch scrolls a list of rows `row_height` high (Windows' "lines per notch").
#[must_use]
pub fn wheel_step(f: &Fonts, row_height: f32) -> f32 {
    step_for(f, row_height, sys::wheel_scroll_lines())
}

fn step_for(f: &Fonts, row_height: f32, lines: u32) -> f32 {
    let lines = if lines == u32::MAX { 10 } else { lines.max(1) }; // WHEEL_PAGESCROLL: a screen at a time
    row_height.max(f.f(18.0)) * lines as f32 / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: RectI = RectI::new(0, 0, 200, 206);

    fn scroller() -> (Scroller, Fonts) {
        let s = Scroller {
            content: 1000.0,
            view: 200.0,
            ..Default::default()
        };
        (s, Fonts::default())
    }

    #[test]
    fn offsets_stay_in_range() {
        let (mut s, _) = scroller();
        assert_eq!(s.max(), 800.0);
        s.scroll_to(5000.0);
        assert!(s.offset == 800.0 && s.at_end());
        s.ensure_visible(100.0, 120.0);
        assert_eq!(s.offset, 100.0);
        s.ensure_visible(310.0, 330.0);
        assert_eq!(s.offset, 130.0);
        s.content = 50.0;
        s.clamp();
        assert!(s.offset == 0.0 && !s.is_visible() && s.at_end());
    }

    #[test]
    fn the_thumb_follows_and_drags() {
        let (mut s, f) = scroller();
        let thumb = s.thumb(CLIENT, &f);
        assert_eq!((thumb.top, thumb.height()), (3.0, 40.0)); // a fifth of a track of 200
        assert!(!s.mouse_down((100, 50), CLIENT, &f), "not on the bar");
        assert!(s.mouse_down((195, 10), CLIENT, &f) && s.dragging);
        assert!(s.mouse_move((195, 90), CLIENT, &f)); // half of the 160 px the thumb can move
        assert_eq!(s.offset, 400.0);
        assert!(s.mouse_move((195, 9000), CLIENT, &f));
        assert!(s.at_end());
        s.dragging = false;
        assert!(s.mouse_move((195, 100), CLIENT, &f) && s.hot);
        assert!(!s.mouse_move((196, 100), CLIENT, &f));
        // Beside the thumb: a page.
        s.scroll_to(0.0);
        assert!(s.mouse_down((195, 190), CLIENT, &f));
        assert_eq!(s.offset, 200.0);
    }

    #[test]
    fn a_thumb_fits_a_small_track() {
        let (s, f) = scroller();
        let small = RectI::new(0, 0, 200, 20);
        assert!(s.thumb(small, &f).height() <= Scroller::track(small, &f).height());
        assert_eq!(s.thumb(RectI::new(0, 0, 200, 2), &f).height(), 0.0);
    }

    #[test]
    fn wheel_notches() {
        let (mut s, f) = scroller();
        assert_eq!(step_for(&f, 17.0, 3), 27.0);
        assert_eq!(step_for(&f, 52.0, u32::MAX), 260.0);
        assert!(!s.wheel(120, 27.0), "already at the top");
        assert!(s.wheel(-60, 27.0)); // half a notch, from a precise wheel
        assert_eq!(s.offset, 13.5);
    }
}
