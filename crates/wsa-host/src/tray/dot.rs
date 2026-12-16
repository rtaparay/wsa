// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The orange dot of the notification icon while an update is available (the drawing of `WithDot`
//! in `legacy/src/host/Tray.cpp`), on plain pixels.

/// Windows' attention orange.
const DOT: [f32; 3] = [0xF7 as f32, 0x63 as f32, 0x0C as f32];

/// Draws a dot in the lower right corner of a `w` x `h` picture (top row first, 0xAARRGGBB, alpha
/// not multiplied in), cut free from the picture by a thin transparent ring so that it reads on
/// any taskbar.
pub(super) fn paint(pixels: &mut [u32], w: usize, h: usize) {
    let width = w as f32;
    let r = width * 0.21;
    let ring = r + (width * 0.07).max(1.0);
    let (cx, cy) = (width - r - 0.5, h as f32 - r - 0.5);
    for (y, row) in pixels.chunks_exact_mut(w.max(1)).take(h).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            if d >= ring + 0.5 {
                continue;
            }
            let cut = (ring + 0.5 - d).clamp(0.0, 1.0);
            let cover = (r + 0.5 - d).clamp(0.0, 1.0);
            let a = (*p >> 24) as f32 / 255.0 * (1.0 - cut); // the picture, cut around the dot
            let out = cover + a * (1.0 - cover);
            let mix = |dot: f32, shift: u32| {
                let picture = ((*p >> shift) & 0xFF) as f32;
                if out > 0.0 {
                    ((dot * cover + picture * a * (1.0 - cover)) / out).round() as u32
                } else {
                    0
                }
            };
            *p = ((out * 255.0).round() as u32) << 24 | mix(DOT[0], 16) << 16 | mix(DOT[1], 8) << 8 | mix(DOT[2], 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_and_its_ring() {
        for size in [16usize, 20, 32, 48] {
            let picture = 0xFF10_2030;
            let mut pixels = vec![picture; size * size];
            paint(&mut pixels, size, size);
            let at = |x: usize, y: usize| pixels[y * size + x];
            let r = size as f32 * 0.21;
            let center = (size as f32 - r - 0.5) as usize;
            assert_eq!(at(center, center), 0xFFF7_630C, "{size}");
            assert_eq!(at(0, 0), picture);
            assert_eq!(at(size - 1, 0), picture);
            // The ring: cut out of the picture, not covered by the dot.
            assert!(pixels.iter().any(|p| p >> 24 == 0 || (p >> 24 < 0x80)), "{size}");
        }
        paint(&mut [], 0, 0);
    }
}
