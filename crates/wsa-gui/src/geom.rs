// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Rectangles, colours and DPI scaling shared by every surface: the `D2D1_RECT_F` helpers of
//! `legacy/src/gui/Theme.h` (`ToF`, `Inset`, `Rgb`, `White`, `Black`) without Windows types, so
//! the layout code can be tested anywhere.

/// A rectangle in client pixels (floating point, as Direct2D draws).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    #[must_use]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[must_use]
    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    #[must_use]
    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    /// Nothing to draw: no width or no height.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// `Inset`: each side moved in by `dx` / `dy`.
    #[must_use]
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.left + dx, self.top + dy, self.right - dx, self.bottom - dy)
    }

    /// The point is inside (right and bottom edges excluded).
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// The part inside `other` (may be empty).
    #[must_use]
    pub fn intersect(&self, other: &RectF) -> Self {
        Self::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        )
    }

    /// Whole pixels, each edge rounded (`std::lround`).
    #[must_use]
    pub fn round(&self) -> RectI {
        RectI::new(
            lround(self.left),
            lround(self.top),
            lround(self.right),
            lround(self.bottom),
        )
    }

    /// Whole pixels, each edge truncated towards zero (`static_cast<LONG>`).
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn truncate(&self) -> RectI {
        RectI::new(self.left as i32, self.top as i32, self.right as i32, self.bottom as i32)
    }
}

/// A rectangle in whole pixels (`RECT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    #[must_use]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[must_use]
    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    #[must_use]
    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// `ToF`.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn to_f(&self) -> RectF {
        RectF::new(self.left as f32, self.top as f32, self.right as f32, self.bottom as f32)
    }

    /// Wholly inside `area`.
    #[must_use]
    pub const fn inside(&self, area: &RectI) -> bool {
        self.left >= area.left && self.top >= area.top && self.right <= area.right && self.bottom <= area.bottom
    }

    /// The point is inside (right and bottom excluded, as `PtInRect`).
    #[must_use]
    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// `self`, no larger than `area`, centred on it (`CentredIn` of MainWindowLayout.cpp).
    #[must_use]
    pub fn centred_in(&self, area: &RectI) -> RectI {
        let w = self.width().min(area.width());
        let h = self.height().min(area.height());
        let x = area.left + (area.width() - w) / 2;
        let y = area.top + (area.height() - h) / 2;
        RectI::new(x, y, x + w, y + h)
    }

    #[must_use]
    pub const fn offset(&self, dx: i32, dy: i32) -> RectI {
        RectI::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }
}

/// `std::lround` for the coordinates the window uses (always far inside `i32`).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn lround(v: f32) -> i32 {
    v.round() as i32
}

/// `MulDiv(v, dpi, 96)`: rounds to nearest like Windows' MulDiv (halves away from zero).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn mul_div(v: i32, numerator: i32, denominator: i32) -> i32 {
    if denominator == 0 {
        return -1;
    }
    let product = i64::from(v) * i64::from(numerator);
    let d = i64::from(denominator);
    let half = d.abs() / 2;
    let rounded = if (product < 0) == (d < 0) {
        (product.abs() + half) / d.abs()
    } else {
        -((product.abs() + half) / d.abs())
    };
    rounded as i32
}

/// A colour with straight (not premultiplied) alpha, components 0..1 (`D2D1_COLOR_F`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// `Rgb(0xRRGGBB, alpha)`.
    #[must_use]
    pub const fn rgb_a(hex: u32, a: f32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as f32 / 255.0,
            g: ((hex >> 8) & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a,
        }
    }

    /// `Rgb(0xRRGGBB)`, opaque.
    #[must_use]
    pub const fn rgb(hex: u32) -> Self {
        Self::rgb_a(hex, 1.0)
    }

    #[must_use]
    pub const fn white(a: f32) -> Self {
        Self {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a,
        }
    }

    #[must_use]
    pub const fn black(a: f32) -> Self {
        Self {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a,
        }
    }

    /// The same colour with its alpha scaled (`Mix` of Widgets.cpp).
    #[must_use]
    pub const fn mix(self, alpha: f32) -> Self {
        Self {
            a: self.a * alpha,
            ..self
        }
    }

    /// The same colour at alpha `a`.
    #[must_use]
    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// `self` drawn over the opaque `base`.
    #[must_use]
    pub fn over(self, base: Color) -> Self {
        Self {
            r: self.r * self.a + base.r * (1.0 - self.a),
            g: self.g * self.a + base.g * (1.0 - self.a),
            b: self.b * self.a + base.b * (1.0 - self.a),
            a: 1.0,
        }
    }

    /// `ToColorRef`: 0x00BBGGRR of an opaque colour (alpha ignored).
    #[must_use]
    pub fn to_colorref(self) -> u32 {
        let byte = |v: f32| -> u32 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let b = (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            b
        };
        byte(self.r) | (byte(self.g) << 8) | (byte(self.b) << 16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mul_div_rounds_like_windows() {
        assert_eq!(mul_div(12, 144, 96), 18);
        assert_eq!(mul_div(13, 120, 96), 16); // 16.25
        assert_eq!(mul_div(10, 120, 96), 13); // 12.5 rounds away from zero
        assert_eq!(mul_div(-10, 120, 96), -13);
        assert_eq!(mul_div(5, 1, 0), -1);
    }

    #[test]
    fn colours_and_colorref() {
        let c = Color::rgb(0x1F8F55);
        assert_eq!(c.to_colorref(), 0x558F1F);
        assert_eq!(Color::white(0.5).to_colorref(), 0xFF_FFFF);
        let over = Color::white(0.5).over(Color::rgb(0x000000));
        assert!((over.r - 0.5).abs() < 1e-6 && (over.a - 1.0).abs() < f32::EPSILON);
        assert!((Color::white(0.4).mix(0.5).a - 0.2).abs() < 1e-6);
    }

    #[test]
    fn rects() {
        let r = RectF::new(0.0, 0.0, 10.0, 20.0);
        assert!(r.contains(0.0, 0.0) && !r.contains(10.0, 5.0));
        assert_eq!(r.inset(1.0, 2.0), RectF::new(1.0, 2.0, 9.0, 18.0));
        assert!(RectF::new(5.0, 5.0, 5.0, 9.0).is_empty());
        assert_eq!(RectF::new(0.4, 0.6, 9.5, 10.49).round(), RectI::new(0, 1, 10, 10));
        let big = RectI::new(0, 0, 3000, 2000);
        let work = RectI::new(0, 0, 1920, 1040);
        assert_eq!(big.centred_in(&work), work);
        assert_eq!(
            RectI::new(0, 0, 100, 50).centred_in(&work),
            RectI::new(910, 495, 1010, 545)
        );
        assert!(RectI::new(1, 1, 5, 5).inside(&work));
    }
}
