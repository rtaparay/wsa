// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Screen rectangles in physical pixels (the `RECT` work of `legacy/src/keymap/GameWindow.cpp` and
//! `Session.cpp`), free of Windows types so that the mapper and the editor are plain logic.

use crate::profile::Point;

/// A rectangle in physical pixels; right and bottom are outside it (`RECT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// First column.
    pub left: i32,
    /// First row.
    pub top: i32,
    /// The column after the last.
    pub right: i32,
    /// The row after the last.
    pub bottom: i32,
}

impl Rect {
    /// A rectangle from its edges.
    #[must_use]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Columns.
    #[must_use]
    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    /// Rows.
    #[must_use]
    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// Has no pixel (`IsRectEmpty`).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// The pixel is inside (`PtInRect`).
    #[must_use]
    pub const fn contains(&self, (x, y): (i32, i32)) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Moved by `dx`, `dy` (`OffsetRect`).
    #[must_use]
    pub const fn offset(&self, dx: i32, dy: i32) -> Self {
        Self::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }

    /// Its middle pixel: where the session holds the cursor while the mouse looks around.
    #[must_use]
    pub const fn middle(&self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }

    /// A screen point as a place in the rectangle, 0 to 1 across it, its edge when it is outside
    /// (`InGame`); the middle when the rectangle is empty.
    #[must_use]
    pub fn place(&self, (x, y): (i32, i32)) -> Point {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        if width <= 0.0 || height <= 0.0 {
            return Point::default();
        }
        Point {
            x: ((f64::from(x - self.left) + 0.5) / width).clamp(0.0, 1.0),
            y: ((f64::from(y - self.top) + 0.5) / height).clamp(0.0, 1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_edges() {
        let r = Rect::new(100, 200, 300, 300);
        assert_eq!((r.width(), r.height(), r.middle()), (200, 100, (200, 250)));
        assert!(r.contains((100, 200)) && r.contains((299, 299)));
        assert!(!r.contains((300, 250)) && !r.contains((200, 300)));
        assert_eq!(r.place((199, 249)), Point::new(99.5 / 200.0, 49.5 / 100.0));
        assert_eq!(r.place((0, 900)), Point::new(0.0, 1.0));
        assert_eq!(Rect::default().place((5, 5)), Point::default());
        assert!(Rect::default().is_empty() && !r.is_empty());
        assert_eq!(r.offset(-100, -200), Rect::new(0, 0, 200, 100));
    }
}
