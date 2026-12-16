// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Direct2D for the overlay: the GUI's fonts for one DPI and a canvas painted into a premultiplied
//! 32-bit DIB. Port of what `legacy/src/keymap/Overlay.cpp` used of `legacy/src/gui/Theme.{h,cpp}`
//! (`Fonts`, `Canvas`, `TextWidth`) and of its own drawing calls (`Brush`, `Ring`, `Oval`, `Surface`, the
//! painting half of `Render`). All of it belongs to the thread that made it.
#![allow(unsafe_code)]

use crate::view::{Box2, Font, Spot, Style};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows_core::{BOOL, HSTRING};
use windows_numerics::Vector2;
use wsa_win::wide::to_wide;

/// A colour with alpha, not premultiplied (`D2D1_COLOR_F`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Color {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl Color {
    /// `0xRRGGBB` (`Ui::Rgb`).
    pub(crate) const fn rgb(hex: u32, a: f32) -> Self {
        Self {
            r: (hex >> 16 & 0xFF) as f32 / 255.0,
            g: (hex >> 8 & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a,
        }
    }

    pub(crate) const fn white(a: f32) -> Self {
        Self::rgb(0xFF_FF_FF, a)
    }

    pub(crate) const fn black(a: f32) -> Self {
        Self::rgb(0, a)
    }

    const fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

fn d2d_rect(r: &Box2) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn vector(p: Spot) -> Vector2 {
    Vector2 { x: p.x, y: p.y }
}

/// The overlay's text formats for one DPI, sizes in physical pixels (the render target runs at 96 DPI)
/// (`Ui::Fonts`).
#[derive(Debug)]
pub(crate) struct Fonts {
    dwrite: IDWriteFactory,
    dpi: u32,
    formats: [Option<IDWriteTextFormat>; 4],
}

impl Fonts {
    fn new(dwrite: IDWriteFactory) -> Self {
        Self {
            dwrite,
            dpi: 0,
            formats: [const { None }; 4],
        }
    }

    fn has_family(&self, family: &str) -> bool {
        let mut fonts: Option<IDWriteFontCollection> = None;
        // SAFETY: `fonts` receives the system's font collection.
        if unsafe { self.dwrite.GetSystemFontCollection(&raw mut fonts, false) }.is_err() {
            return false;
        }
        let (mut index, mut exists) = (0u32, BOOL(0));
        // SAFETY: the name lives across the call; `index` and `exists` are written.
        fonts.is_some_and(|fonts| unsafe {
            fonts
                .FindFamilyName(&HSTRING::from(family), &raw mut index, &raw mut exists)
                .is_ok()
        }) && exists.as_bool()
    }

    /// The formats for `dpi` (`Fonts::Create`); nothing to do when they are made.
    fn set_dpi(&mut self, dpi: u32) {
        let dpi = if dpi == 0 { 96 } else { dpi };
        if dpi == self.dpi {
            return;
        }
        self.dpi = dpi;
        let variable = "Segoe UI Variable Text";
        let family = HSTRING::from(if self.has_family(variable) {
            variable
        } else {
            "Segoe UI"
        });
        let locale = HSTRING::from("en-us");
        self.formats = [Font::Body, Font::Strong, Font::Caption, Font::Label].map(|font| {
            let (size, weight) = match font {
                Font::Body => (13.0, DWRITE_FONT_WEIGHT_NORMAL),
                Font::Strong => (13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                Font::Caption => (11.5, DWRITE_FONT_WEIGHT_NORMAL),
                Font::Label => (10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            };
            let (style, stretch, size) = (DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, self.f(size));
            // SAFETY: the strings live across the call.
            let format = unsafe {
                self.dwrite
                    .CreateTextFormat(&family, None, weight, style, stretch, size, &locale)
            };
            let format = format.ok()?;
            // SAFETY: sets properties of a format owned here; `trimming` lives across its call.
            unsafe {
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER); // all of the overlay's text is
                if let Ok(ellipsis) = self.dwrite.CreateEllipsisTrimmingSign(&format) {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = format.SetTrimming(&raw const trimming, &ellipsis);
                }
            }
            Some(format)
        });
    }

    fn format(&self, font: Font) -> Option<&IDWriteTextFormat> {
        self.formats[font as usize].as_ref()
    }
}

impl Style for Fonts {
    fn dpi(&self) -> u32 {
        self.dpi
    }

    fn width(&self, text: &str, font: Font) -> f32 {
        let Some(format) = self.format(font) else {
            return 0.0;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: the text lives across the call (the layout copies it); `metrics` receives the result.
        let measured = unsafe {
            self.dwrite
                .CreateTextLayout(&to_wide(text), format, 1.0e6, 1.0e6)
                .and_then(|layout| layout.GetMetrics(&raw mut metrics))
        };
        measured.map_or(0.0, |()| metrics.widthIncludingTrailingWhitespace)
    }

    fn key_label(&self, key: u32) -> String {
        crate::sys::key_label(key)
    }
}

/// A memory DC with a 32-bit top-down DIB that only grows (`Surface`).
#[derive(Debug, Default)]
struct Surface {
    dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
    bits: *const u32,
}

impl Surface {
    fn fit(&mut self, width: i32, height: i32) -> bool {
        if !self.dib.is_invalid() && width <= self.width && height <= self.height {
            return true;
        }
        if self.dc.is_invalid() {
            // SAFETY: a memory DC like the screen's, owned by `self`.
            self.dc = unsafe { CreateCompatibleDC(None) };
        }
        if self.dc.is_invalid() {
            return false;
        }
        let (width, height) = (width.max(self.width), height.max(self.height));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` describes a 32-bit DIB; `bits` receives the address of its pixels.
        let dib = unsafe { CreateDIBSection(Some(self.dc), &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0) };
        let Ok(dib) = dib else {
            return false;
        };
        // SAFETY: the new DIB goes into the DC owned here before the one it replaces is deleted.
        unsafe {
            let previous = SelectObject(self.dc, dib.into());
            if self.old.is_invalid() {
                self.old = previous;
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
        }
        (self.dib, self.width, self.height, self.bits) = (dib, width, height, bits.cast());
        true
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: GDI objects owned by `self`; the DIB is out of the DC before both are deleted.
        unsafe {
            if !self.dc.is_invalid() {
                if !self.old.is_invalid() {
                    SelectObject(self.dc, self.old);
                }
                let _ = DeleteDC(self.dc);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
        }
    }
}

/// The overlay's Direct2D objects.
#[derive(Debug)]
pub(crate) struct Graphics {
    d2d: ID2D1Factory,
    target: Option<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)>,
    surface: Surface,
    fonts: Fonts,
}

impl Graphics {
    /// `None` when Windows has no Direct2D or DirectWrite.
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: makes a factory for this thread, owned by the result.
        let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
        // SAFETY: the process's shared DirectWrite factory, one more reference to it.
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
        Some(Self {
            d2d,
            target: None,
            surface: Surface::default(),
            fonts: Fonts::new(dwrite),
        })
    }

    pub(crate) fn set_dpi(&mut self, dpi: u32) {
        self.fonts.set_dpi(dpi);
    }

    pub(crate) fn fonts(&self) -> &Fonts {
        &self.fonts
    }

    fn target(&mut self) -> Option<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)> {
        if self.target.is_none() {
            // Software rendering: no GPU read-back per paint and no device loss to handle.
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let color = Color::black(1.0).d2d();
            // SAFETY: `props` and `color` live across their calls; the results own their references.
            self.target = unsafe {
                let target = self.d2d.CreateDCRenderTarget(&raw const props).ok()?;
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType has no alpha
                let brush = target.CreateSolidColorBrush(&raw const color, None).ok()?;
                Some((target, brush))
            };
        }
        self.target.clone()
    }

    /// Draws `width` x `height` pixels on a clear surface; the DC that holds them, or `None` when
    /// nothing could be drawn.
    pub(crate) fn paint(&mut self, width: i32, height: i32, draw: impl FnOnce(&Canvas<'_>)) -> Option<HDC> {
        if !self.surface.fit(width, height) {
            return None;
        }
        let (target, brush) = self.target()?;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let clear = Color::black(0.0).d2d();
        // SAFETY: draws into the DC owned here, between BeginDraw and EndDraw; `bounds` and `clear` live
        // across their calls.
        let ended = unsafe {
            target.BindDC(self.surface.dc, &raw const bounds).ok()?;
            target.BeginDraw();
            target.Clear(Some(&raw const clear));
            draw(&Canvas {
                target: &target,
                brush: &brush,
                fonts: &self.fonts,
            });
            target.EndDraw(None, None)
        };
        if ended.is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET) {
            self.target = None;
        }
        // SAFETY: waits for GDI's queued drawing of this thread; no arguments.
        unsafe {
            let _ = GdiFlush();
        }
        Some(self.surface.dc)
    }

    /// A pixel of the last paint, premultiplied 0xAARRGGBB.
    #[cfg(test)]
    pub(crate) fn pixel(&self, x: i32, y: i32) -> u32 {
        assert!(x >= 0 && y >= 0 && x < self.surface.width && y < self.surface.height);
        // SAFETY: the pixel is inside the DIB, which `self` keeps.
        unsafe { *self.surface.bits.add((y * self.surface.width + x) as usize) }
    }
}

/// What the overlay draws with while it paints (`Ui::Canvas`).
pub(crate) struct Canvas<'a> {
    target: &'a ID2D1DCRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    fonts: &'a Fonts,
}

impl Canvas<'_> {
    pub(crate) fn fonts(&self) -> &Fonts {
        self.fonts
    }

    fn brush(&self, c: Color) -> &ID2D1SolidColorBrush {
        let color = c.d2d();
        // SAFETY: sets the colour of the brush the canvas borrows; `color` lives across the call.
        unsafe { self.brush.SetColor(&raw const color) };
        self.brush
    }

    /// A filled box, its corners round with `radius`.
    pub(crate) fn fill(&self, r: Box2, c: Color, radius: f32) {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        let rounded = rounded(&r, radius);
        let brush = self.brush(c);
        // SAFETY: draws between BeginDraw and EndDraw (Graphics::paint); the shape lives across the call.
        unsafe {
            if radius > 0.0 {
                self.target.FillRoundedRectangle(&raw const rounded, brush);
            } else {
                self.target.FillRectangle(&raw const rounded.rect, brush);
            }
        }
    }

    /// A box's outline, its middle on the edge.
    pub(crate) fn outline(&self, r: Box2, c: Color, radius: f32, width: f32) {
        let rounded = rounded(&r, radius);
        // SAFETY: as in `fill`.
        unsafe {
            self.target
                .DrawRoundedRectangle(&raw const rounded, self.brush(c), width, None);
        }
    }

    /// A box's outline kept inside it (`Canvas::Stroke`).
    pub(crate) fn stroke(&self, r: Box2, c: Color, radius: f32, width: f32) {
        let half = width / 2.0;
        let inner = Box2::new(r.left + half, r.top + half, r.right - half, r.bottom - half);
        if inner.right > inner.left && inner.bottom > inner.top {
            self.outline(inner, c, radius, width);
        }
    }

    pub(crate) fn line(&self, a: Spot, b: Spot, c: Color, width: f32) {
        // SAFETY: as in `fill`.
        unsafe { self.target.DrawLine(vector(a), vector(b), self.brush(c), width, None) };
    }

    pub(crate) fn disc(&self, at: Spot, radius: f32, c: Color) {
        let ellipse = ellipse(at, radius, radius);
        // SAFETY: as in `fill`.
        unsafe { self.target.FillEllipse(&raw const ellipse, self.brush(c)) };
    }

    pub(crate) fn ring(&self, at: Spot, radius: f32, c: Color, width: f32) {
        self.oval(at, (radius, radius), c, width);
    }

    pub(crate) fn oval(&self, at: Spot, radii: (f32, f32), c: Color, width: f32) {
        let ellipse = ellipse(at, radii.0, radii.1);
        // SAFETY: as in `fill`.
        unsafe { self.target.DrawEllipse(&raw const ellipse, self.brush(c), width, None) };
    }

    /// A single line in the middle of `r`, with an ellipsis when it does not fit.
    pub(crate) fn text(&self, text: &str, r: Box2, font: Font, c: Color) {
        let Some(format) = self.fonts.format(font) else {
            return;
        };
        if text.is_empty() || r.right <= r.left {
            return;
        }
        let (rect, options, mode) = (d2d_rect(&r), D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        // SAFETY: as in `fill`; the text lives across the call.
        unsafe {
            self.target
                .DrawText(&to_wide(text), format, &raw const rect, self.brush(c), options, mode);
        }
    }
}

fn rounded(r: &Box2, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d_rect(r),
        radiusX: radius,
        radiusY: radius,
    }
}

fn ellipse(at: Spot, rx: f32, ry: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: vector(at),
        radiusX: rx,
        radiusY: ry,
    }
}
