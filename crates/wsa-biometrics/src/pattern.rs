// WSA-Next © 2026 Marek Wesołowski - wesmar
//! An unlock pattern drawn with the mouse, without the window ([`crate::lock_window`] draws it).
//!
//! The C++ window (`legacy/src/host/AndroidLock.cpp`) only took a pattern typed as the numbers of its
//! dots; Android's own unlock window lets it be drawn. The rules are Android's
//! (`LockPatternView`): nine dots, 1 to 9 row by row, each used once, and a line that passes exactly
//! over a dot that is not used yet takes it too (1 to 3 is 1-2-3).

/// Dots a pattern needs at least (`LockPatternUtils.MIN_LOCK_PATTERN_SIZE`).
pub const MIN_DOTS: usize = 4;

/// How far from a dot's centre the mouse takes it, as a part of the distance between two dots.
const HIT_RADIUS: f32 = 0.33;

/// The pattern being drawn. Dots are 0 to 8 here, '1' to '9' in [`Pattern::digits`].
#[derive(Default)]
pub struct Pattern {
    dots: [u8; 9],
    len: usize,
}

impl std::fmt::Debug for Pattern {
    /// Not the dots: they are the user's secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pattern").field("len", &self.len).finish()
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Pattern {
    /// The dots so far, in order.
    #[must_use]
    pub fn dots(&self) -> &[u8] {
        &self.dots[..self.len]
    }

    /// Forgets the pattern, and overwrites it.
    pub fn clear(&mut self) {
        self.dots = [0; 9];
        self.len = 0;
        std::hint::black_box(&self.dots);
    }

    fn push(&mut self, dot: u8) -> bool {
        if dot > 8 || self.dots().contains(&dot) {
            return false;
        }
        self.dots[self.len] = dot;
        self.len += 1;
        true
    }

    /// Takes `dot`, after the one the line passes over; whether the pattern grew.
    pub fn touch(&mut self, dot: u8) -> bool {
        if dot > 8 || self.dots().contains(&dot) {
            return false;
        }
        if let Some(&last) = self.dots().last() {
            let (a, b) = ((last / 3, last % 3), (dot / 3, dot % 3));
            // Exactly between them there is a dot when both distances are even.
            if a.0.abs_diff(b.0) % 2 == 0 && a.1.abs_diff(b.1) % 2 == 0 {
                self.push((a.0 + b.0) / 2 * 3 + (a.1 + b.1) / 2);
            }
        }
        self.push(dot)
    }

    /// The mouse moved from one point to another, in a square with corners (0, 0) and (1, 1): takes
    /// every dot on the way, as a fast mouse jumps over them. Whether the pattern grew.
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32)) -> bool {
        const STEPS: u8 = 48;
        let mut grew = false;
        for step in 0..=STEPS {
            let t = f32::from(step) / f32::from(STEPS);
            let point = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            if let Some(dot) = hit(point) {
                grew |= self.touch(dot);
            }
        }
        grew
    }

    /// The pattern as Android takes it: the numbers of its dots, 1 to 9.
    #[must_use]
    pub fn digits(&self) -> Vec<u8> {
        self.dots().iter().map(|dot| b'1' + dot).collect()
    }
}

/// The centre of `dot` in the square with corners (0, 0) and (1, 1).
#[must_use]
pub fn center(dot: u8) -> (f32, f32) {
    let at = |i: u8| (f32::from(i) + 0.5) / 3.0;
    (at(dot % 3), at(dot / 3))
}

/// The dot at a point of that square.
#[must_use]
pub fn hit(point: (f32, f32)) -> Option<u8> {
    (0..9).find(|&dot| {
        let (x, y) = center(dot);
        (point.0 - x).hypot(point.1 - y) <= HIT_RADIUS / 3.0
    })
}

/// Whether `text` can be a pattern: [`MIN_DOTS`] to 9 different digits from 1 to 9.
#[must_use]
pub fn is_pattern(text: &[u8]) -> bool {
    (MIN_DOTS..=9).contains(&text.len())
        && text
            .iter()
            .enumerate()
            .all(|(i, c)| (b'1'..=b'9').contains(c) && !text[..i].contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(numbers: &[u8]) -> Vec<u8> {
        let mut p = Pattern::default();
        for n in numbers {
            p.touch(n - 1);
        }
        p.digits()
    }

    #[test]
    fn lines_take_the_dot_they_pass_over() {
        assert_eq!(draw(&[1, 3]), b"123");
        assert_eq!(draw(&[1, 9]), b"159");
        assert_eq!(draw(&[7, 1]), b"741");
        assert_eq!(draw(&[1, 6]), b"16", "passes between dots");
        assert_eq!(draw(&[2, 1, 3]), b"213", "2 is used already");
        assert_eq!(draw(&[1, 1, 2, 1]), b"12", "each dot once");
        assert_eq!(draw(&[1, 2, 3, 6, 5, 4, 7, 8, 9, 5]), b"123654789");
    }

    #[test]
    fn drawn_with_jumps_of_the_mouse() {
        let mut p = Pattern::default();
        assert!(p.drag(center(0), center(2)));
        assert!(p.drag(center(2), center(8)));
        assert!(!p.drag(center(8), center(8)));
        assert_eq!(p.digits(), b"12369");
        p.clear();
        assert!(p.dots().is_empty());
        assert!(!p.drag((-5.0, -5.0), (-1.0, 9.0)), "outside");
        assert!(!p.drag((f32::NAN, 0.0), (0.0, f32::INFINITY)));
    }

    #[test]
    fn dots_are_where_they_are_drawn() {
        for dot in 0..9 {
            assert_eq!(hit(center(dot)), Some(dot));
        }
        assert_eq!(hit((0.333, 0.333)), None, "between four dots");
    }

    #[test]
    fn typed_patterns() {
        assert!(is_pattern(b"1236") && is_pattern(b"123654789"));
        for bad in [&b"123"[..], b"1230", b"1231", b"12a4", b"1234567891", b""] {
            assert!(!is_pattern(bad));
        }
        assert_eq!(format!("{:?}", Pattern::default()), "Pattern { len: 0 }");
    }
}
