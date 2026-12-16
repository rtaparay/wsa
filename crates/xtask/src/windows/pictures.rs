// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The pictures of the wizard, at Windows Installer's own scale (370 x 234 units = 493 x 312 pixels at 96
//! DPI), so the 48-pixel icon is drawn 1:1: the welcome / finish picture (a dark panel with the icon on the
//! left, white behind the text) and the banner of the other pages.
//!
//! The script drew them with GDI+; these are the same bytes.

use crate::error::{Result, fail};

const WIDTH: usize = 493;
const ICON: usize = 48;
const WHITE: [u8; 3] = [0xFF; 3];

/// The panel goes from #0B1220 at the top to #0E3B2A at the bottom. Every channel only grows, one step at
/// a time: the rows where it does, as GDI+'s gradient rounds them.
const TOP: [u8; 3] = [0x0B, 0x12, 0x20];
const STEPS: [&[u16]; 3] = [
    &[49, 147, 264],
    &[
        4, 10, 17, 25, 35, 43, 49, 56, 64, 74, 82, 88, 95, 103, 113, 121, 127, 134, 140, 147, 153, 161, 171, 179, 186,
        192, 200, 210, 218, 225, 231, 239, 249, 257, 264, 270, 278, 288, 296, 303, 309,
    ],
    &[10, 49, 69, 108, 147, 166, 205, 225, 264, 303],
];

/// The picture of the welcome and finish pages.
pub fn dialog(icon: &[u8]) -> Result<Vec<u8>> {
    let mut picture = Picture::white(312);
    for y in 0..312 {
        let mut color = TOP;
        for (channel, steps) in color.iter_mut().zip(STEPS) {
            *channel += steps.iter().filter(|&&row| usize::from(row) <= y).count() as u8;
        }
        picture.row(y)[..164].fill(color);
        picture.row(y)[164..166].fill([0x3D, 0xDC, 0x84]);
    }
    picture.draw(&logo(icon)?, 58, 96);
    Ok(picture.bmp())
}

/// The banner of the other pages.
pub fn banner(icon: &[u8]) -> Result<Vec<u8>> {
    let mut picture = Picture::white(58);
    picture.draw(&logo(icon)?, WIDTH - ICON - 12, 5);
    Ok(picture.bmp())
}

struct Picture(Vec<[u8; 3]>);

impl Picture {
    fn white(height: usize) -> Self {
        Self(vec![WHITE; WIDTH * height])
    }

    fn row(&mut self, y: usize) -> &mut [[u8; 3]] {
        &mut self.0[y * WIDTH..][..WIDTH]
    }

    /// Draws the icon over the picture, rounding as GDI+ does.
    fn draw(&mut self, logo: &[[u8; 4]], x: usize, y: usize) {
        let part = |color: u8, alpha: u8| {
            let product = u32::from(color) * u32::from(alpha) + 128;
            ((product + (product >> 8)) >> 8) as u8
        };
        for (row, pixels) in logo.as_chunks::<ICON>().0.iter().enumerate() {
            for (under, &[r, g, b, alpha]) in self.row(y + row)[x..].iter_mut().zip(pixels) {
                for (channel, color) in under.iter_mut().zip([r, g, b]) {
                    *channel = part(color, alpha) + part(*channel, 255 - alpha);
                }
            }
        }
    }

    /// A 24-bit .bmp: rows from the bottom up, blue first, each filled up to a multiple of four bytes.
    fn bmp(&self) -> Vec<u8> {
        let stride = (WIDTH * 3).next_multiple_of(4);
        let height = self.0.len() / WIDTH;
        let size = stride * height;
        let mut out = Vec::with_capacity(54 + size);
        out.extend(b"BM");
        for number in [54 + size, 0, 54, 40, WIDTH, height] {
            out.extend((number as u32).to_le_bytes());
        }
        out.extend([1, 0, 24, 0]); // one plane, 24 bits per pixel
        for number in [0u32, 0, 3780, 3780, 0, 0] {
            out.extend(number.to_le_bytes()); // no compression; 3780 pixels per meter are 96 DPI
        }
        for row in self.0.as_chunks::<WIDTH>().0.iter().rev() {
            for [r, g, b] in row {
                out.extend([b, g, r]);
            }
            out.resize(out.len() + stride - WIDTH * 3, 0);
        }
        out
    }
}

/// The 48 x 48 picture of an .ico as red, green, blue and alpha, from the top down. Only the kind the
/// product's icon has: 32 bits per pixel, not compressed.
fn logo(icon: &[u8]) -> Result<Vec<[u8; 4]>> {
    let number = |at: usize, size: usize| {
        let bytes = icon.get(at..at + size)?;
        Some(bytes.iter().rev().fold(0usize, |n, &b| n << 8 | usize::from(b)))
    };
    let pixels = |entry: usize| {
        // The picture's own header says what it is (the product's icon gives a wrong height in its list): its
        // size, with twice the height for the mask, 32 bits and no compression.
        let header = number(entry + 12, 4)?;
        let size = (number(header + 4, 4)?, number(header + 8, 4)?);
        let kind = (number(header, 4)?, number(header + 14, 2)?, number(header + 16, 4)?);
        let first = header + 40;
        icon.get(first..first + ICON * ICON * 4)
            .filter(|_| size == (ICON, ICON * 2) && kind == (40, 32, 0))
    };
    let bytes = (0..number(4, 2).unwrap_or(0))
        .find_map(|i| pixels(6 + 16 * i))
        .ok_or_else(|| fail("resources\\icon.ico has no 48 x 48 picture of 32 bits without compression"))?;
    let (rows, _) = bytes.as_chunks::<{ ICON * 4 }>();
    Ok(rows
        .iter()
        .rev()
        .flat_map(|row| row.as_chunks::<4>().0)
        .map(|&[b, g, r, alpha]| [r, g, b, alpha])
        .collect())
}
