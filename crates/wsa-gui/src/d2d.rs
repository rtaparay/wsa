// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Rendering foundation: DPI-scaled DirectWrite fonts and a Direct2D canvas painted into a
//! premultiplied 32-bit DIB. Port of `Graphics`, `Fonts`, `Canvas`, `TextWidth`, `TextHeight`,
//! `Paint` and `ApplyBackdrop` of `legacy/src/gui/Theme.{h,cpp}`.
//!
//! Mica needs per-pixel alpha in the window's redirection surface, which GDI cannot produce (it
//! writes alpha 0). Every surface is therefore painted with Direct2D into a premultiplied DIB and
//! copied to the window as a whole: transparent pixels show the Mica backdrop, cards are
//! translucent layers on top of it, text is anti-aliased with correct alpha.
#![allow(unsafe_code)]

use crate::geom::{Color, RectF, RectI, mul_div};
use crate::theme;
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_FLAT,
    D2D1_DASH_STYLE_DASH, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_LINE_JOIN_MITER, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_TRIMMING_GRANULARITY_NONE, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, RestoreDC, SRCCOPY, SaveDC, SelectObject, SetViewportOrgEx,
};
use windows::Win32::UI::Controls::MARGINS;
use windows_core::{BOOL, HSTRING};
use windows_numerics::{Matrix3x2, Vector2};

/// The fonts of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Body,
    Strong,
    Caption,
    Label,
    Mono,
    Icon,
    IconSmall,
    Title,
}

impl Font {
    const ALL: [Font; 8] = [
        Font::Body,
        Font::Strong,
        Font::Caption,
        Font::Label,
        Font::Mono,
        Font::Icon,
        Font::IconSmall,
        Font::Title,
    ];

    /// The size in DIP (Theme.cpp's table).
    #[must_use]
    pub const fn dip(self) -> f32 {
        match self {
            Font::Body | Font::Strong | Font::Icon => 13.0,
            Font::Caption | Font::Mono => 11.5,
            Font::Label => 10.5,
            Font::IconSmall => 10.0,
            Font::Title => 19.0,
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Horizontal alignment of a single line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A single line drawn shorter than it is (with an ellipsis): where it shows, and all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct CutText {
    pub rect: RectF,
    pub text: String,
}

struct Factories {
    d2d: windows_core::Result<ID2D1Factory>,
    dwrite: windows_core::Result<IDWriteFactory>,
}

/// The render target and the reusable top-down DIB it draws into (`Graphics::Buffer`).
struct Surface {
    target: Option<ID2D1DCRenderTarget>,
    dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.target = None;
        // SAFETY: the DIB is deselected before both GDI objects are deleted (Graphics::~Graphics).
        unsafe {
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
        }
    }
}

thread_local! {
    static FACTORIES: Factories = Factories {
        // SAFETY: plain factory creation; the result owns its reference and stays on this thread.
        d2d: unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) },
        // SAFETY: as above.
        dwrite: unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) },
    };
    /// One surface for every paint of the thread; a paint takes it out while it runs, so a paint
    /// inside another (never wanted, but a message may cause it) gets one of its own.
    static SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) };
}

impl Surface {
    const fn new() -> Self {
        Self {
            target: None,
            dc: HDC(std::ptr::null_mut()),
            dib: HBITMAP(std::ptr::null_mut()),
            old: HGDIOBJ(std::ptr::null_mut()),
            width: 0,
            height: 0,
        }
    }

    fn target(&mut self) -> Option<ID2D1DCRenderTarget> {
        if self.target.is_none() {
            // Software rendering: no GPU read-back per paint and no device to lose for a small UI.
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
            let d2d = d2d_factory()?;
            // SAFETY: `props` lives across the call.
            self.target = unsafe { d2d.CreateDCRenderTarget(&raw const props) }.ok();
        }
        self.target.clone()
    }

    /// The memory DC with a DIB of at least this size (grows only); None when it cannot be made.
    fn buffer(&mut self, width: i32, height: i32) -> Option<HDC> {
        if !self.dib.is_invalid() && width <= self.width && height <= self.height {
            return Some(self.dc);
        }
        // SAFETY: GDI objects owned by `self`; the old DIB is deselected before it is deleted.
        unsafe {
            if self.dc.is_invalid() {
                self.dc = CreateCompatibleDC(None);
                if self.dc.is_invalid() {
                    return None;
                }
            }
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
                self.old = HGDIOBJ::default();
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
                self.dib = HBITMAP::default();
            }
        }
        // Round up to avoid reallocating on every pixel of a window resize. The size is remembered
        // only once the bitmap exists: a failed allocation must not look like a big enough buffer.
        let (w, h) = (
            self.width.max((width + 255) & !255),
            self.height.max((height + 255) & !255),
        );
        (self.width, self.height) = (0, 0);
        self.dib = create_dib(Some(self.dc), w, h)?.0;
        (self.width, self.height) = (w, h);
        // SAFETY: selecting our own DIB into our own memory DC.
        self.old = unsafe { SelectObject(self.dc, self.dib.into()) };
        Some(self.dc)
    }
}

/// A 32-bit top-down DIB section and its pixels.
fn create_dib(dc: Option<HDC>, width: i32, height: i32) -> Option<(HBITMAP, *mut u8)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: `info` describes a 32-bit top-down DIB; `bits` receives its pixel pointer.
    let dib = unsafe { CreateDIBSection(dc, &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0) }.ok()?;
    (!dib.is_invalid()).then_some((dib, bits.cast()))
}

/// Direct2D and DirectWrite exist (`Graphics::Ready`).
#[must_use]
pub fn ready() -> bool {
    failure().is_none()
}

/// Why [`ready`] is false: the call that failed (`Graphics::Failure`; show it with
/// [`crate::text::error`]).
#[must_use]
pub fn failure() -> Option<wsa_win::Error> {
    FACTORIES.with(|f| match (&f.d2d, &f.dwrite) {
        (Err(e), _) => Some(wsa_win::Error::from_windows("D2D1CreateFactory", e)),
        (_, Err(e)) => Some(wsa_win::Error::from_windows("DWriteCreateFactory", e)),
        _ => None,
    })
}

fn d2d_factory() -> Option<ID2D1Factory> {
    FACTORIES.with(|f| f.d2d.as_ref().ok().cloned())
}

fn dwrite() -> Option<IDWriteFactory> {
    FACTORIES.with(|f| f.dwrite.as_ref().ok().cloned())
}

/// A font family is installed (`Graphics::HasFamily`).
#[must_use]
pub fn has_family(family: &str) -> bool {
    let Some(dw) = dwrite() else { return false };
    let mut fonts: Option<IDWriteFontCollection> = None;
    // SAFETY: `fonts` receives the system collection.
    if unsafe { dw.GetSystemFontCollection(&raw mut fonts, false) }.is_err() {
        return false;
    }
    let Some(fonts) = fonts else { return false };
    let mut index = 0u32;
    let mut exists = BOOL(0);
    let name = HSTRING::from(family);
    // SAFETY: the name lives across the call; index and exists are written.
    unsafe { fonts.FindFamilyName(&name, &raw mut index, &raw mut exists) }.is_ok() && exists.as_bool()
}

/// DirectWrite formats for one DPI. Sizes are in physical pixels (render targets run at 96 DPI).
#[derive(Debug, Clone)]
pub struct Fonts {
    dpi: u32,
    ui_family: String,
    mono_family: String,
    formats: [Option<IDWriteTextFormat>; 8],
    sizes: [f32; 8],
}

impl Default for Fonts {
    fn default() -> Self {
        Self {
            dpi: 96,
            ui_family: "Segoe UI".into(),
            mono_family: "Consolas".into(),
            formats: Default::default(),
            sizes: [0.0; 8],
        }
    }
}

/// The fonts of a window, shared by what is drawn in it (the menu bar, the log, the tooltip...). A
/// DPI change replaces them while whoever paints or measures keeps the ones it took.
#[derive(Debug, Clone)]
pub struct SharedFonts(Rc<RefCell<Rc<Fonts>>>);

impl SharedFonts {
    #[must_use]
    pub fn new(dpi: u32) -> Self {
        Self(Rc::new(RefCell::new(Rc::new(Fonts::new(dpi)))))
    }

    /// The fonts now. Take them once at the start of a paint or a layout.
    #[must_use]
    pub fn get(&self) -> Rc<Fonts> {
        Rc::clone(&self.0.borrow())
    }

    /// `WM_DPICHANGED`, or the window's DPI once it exists.
    pub fn set_dpi(&self, dpi: u32) {
        if self.get().dpi != dpi {
            let fonts = Rc::new(Fonts::new(dpi));
            *self.0.borrow_mut() = fonts;
        }
    }
}

impl Fonts {
    /// The formats for `dpi` (0 = 96).
    #[must_use]
    pub fn new(dpi: u32) -> Self {
        let mut fonts = Self {
            dpi: if dpi == 0 { 96 } else { dpi },
            ..Self::default()
        };
        fonts.create();
        fonts
    }

    /// `Fonts::Create`.
    fn create(&mut self) {
        let Some(dw) = dwrite() else { return };
        let pick = |a: &str, b: &str| if has_family(a) { a.to_owned() } else { b.to_owned() };
        self.ui_family = pick("Segoe UI Variable Text", "Segoe UI");
        let display = pick("Segoe UI Variable Display", "Segoe UI");
        self.mono_family = pick("Cascadia Mono", "Consolas");
        let icons = pick("Segoe Fluent Icons", "Segoe MDL2 Assets");
        for font in Font::ALL {
            let (family, weight): (&str, DWRITE_FONT_WEIGHT) = match font {
                Font::Body | Font::Caption => (&self.ui_family, DWRITE_FONT_WEIGHT_NORMAL),
                Font::Strong | Font::Label => (&self.ui_family, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                Font::Mono => (&self.mono_family, DWRITE_FONT_WEIGHT_NORMAL),
                Font::Icon | Font::IconSmall => (&icons, DWRITE_FONT_WEIGHT_NORMAL),
                Font::Title => (&display, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            };
            let size = self.f(font.dip());
            self.sizes[font.index()] = size;
            let family = HSTRING::from(family);
            // SAFETY: the strings live across the call.
            let format = unsafe {
                dw.CreateTextFormat(
                    &family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::from("en-us"),
                )
            };
            let format = format.ok();
            if let Some(format) = &format {
                // SAFETY: setting properties of a format we own.
                unsafe {
                    let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    if let Ok(ellipsis) = dw.CreateEllipsisTrimmingSign(format) {
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = format.SetTrimming(&raw const trimming, &ellipsis);
                    }
                }
            }
            self.formats[font.index()] = format;
        }
    }

    #[must_use]
    pub fn format(&self, font: Font) -> Option<&IDWriteTextFormat> {
        self.formats[font.index()].as_ref()
    }

    #[must_use]
    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    /// `S`: whole DIP to pixels (`MulDiv`).
    #[must_use]
    #[allow(clippy::cast_possible_wrap)]
    pub fn s(&self, v: i32) -> i32 {
        mul_div(v, self.dpi as i32, 96)
    }

    /// `F`: DIP to pixels.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn f(&self, v: f32) -> f32 {
        v * self.dpi as f32 / 96.0
    }

    #[must_use]
    pub fn size(&self, font: Font) -> f32 {
        self.sizes[font.index()]
    }

    /// "Segoe UI Variable Text" or "Segoe UI".
    #[must_use]
    pub fn ui_family(&self) -> &str {
        &self.ui_family
    }

    /// "Cascadia Mono" or "Consolas".
    #[must_use]
    pub fn mono_family(&self) -> &str {
        &self.mono_family
    }

    /// `TextWidth`: width without a render target (layout and menus measure before painting).
    #[must_use]
    pub fn text_width(&self, font: Font, text: &str) -> f32 {
        let Some(layout) = text_layout(self.format(font), text, 1.0e6, false) else {
            return 0.0;
        };
        metrics(&layout).map_or(0.0, |m| m.widthIncludingTrailingWhitespace)
    }

    /// `TextHeight`: wrapped height at `width`.
    #[must_use]
    pub fn text_height(&self, font: Font, text: &str, width: f32) -> f32 {
        let Some(layout) = text_layout(self.format(font), text, width, true) else {
            return 0.0;
        };
        metrics(&layout).map_or(0.0, |m| m.height)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn text_layout(format: Option<&IDWriteTextFormat>, text: &str, width: f32, wrap: bool) -> Option<IDWriteTextLayout> {
    let dw = dwrite()?;
    let format = format?;
    let units = wide(text);
    // SAFETY: `units` lives across the call; the layout copies it.
    let layout = unsafe { dw.CreateTextLayout(&units, format, width.max(1.0), 1.0e6) }.ok()?;
    // SAFETY: setting properties of a layout we own.
    unsafe {
        let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        if wrap {
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let none = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_NONE,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = layout.SetTrimming(&raw const none, None);
        }
    }
    Some(layout)
}

fn metrics(layout: &IDWriteTextLayout) -> Option<DWRITE_TEXT_METRICS> {
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: `m` receives the metrics.
    unsafe { layout.GetMetrics(&raw mut m) }.ok().map(|()| m)
}

fn d2d_rect(r: &RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn d2d_color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

/// What a window draws with while it paints.
pub struct Canvas<'a> {
    rt: ID2D1RenderTarget,
    fonts: &'a Fonts,
    brush: Option<ID2D1SolidColorBrush>,
    cut: Option<&'a RefCell<Vec<CutText>>>,
    clips: Vec<RectF>,
}

impl std::fmt::Debug for Canvas<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Canvas").finish_non_exhaustive()
    }
}

impl<'a> Canvas<'a> {
    #[must_use]
    pub fn fonts(&self) -> &'a Fonts {
        self.fonts
    }

    /// The render target (bitmaps, dashed strokes).
    #[must_use]
    pub fn target(&self) -> &ID2D1RenderTarget {
        &self.rt
    }

    /// From here on, [`Canvas::text`] lists what it cuts short - the part that shows - in `cut`,
    /// which is emptied first ([`crate::tooltip::Tooltip::cut`]).
    pub fn collect_cut(&mut self, cut: &'a RefCell<Vec<CutText>>) {
        cut.borrow_mut().clear();
        self.cut = Some(cut);
    }

    fn brush(&mut self, c: Color) -> Option<ID2D1SolidColorBrush> {
        let color = d2d_color(c);
        if let Some(brush) = &self.brush {
            // SAFETY: setting the colour of our own brush.
            unsafe { brush.SetColor(&raw const color) };
        } else {
            // SAFETY: `color` lives across the call.
            self.brush = unsafe { self.rt.CreateSolidColorBrush(&raw const color, None) }.ok();
        }
        self.brush.clone()
    }

    pub fn clear(&mut self, c: Color) {
        let color = d2d_color(c);
        // SAFETY: between BeginDraw and EndDraw (paint()).
        unsafe { self.rt.Clear(Some(&raw const color)) };
    }

    /// Every pixel of `r` becomes exactly `c`, its alpha included (the others draw over what is there).
    pub fn replace(&mut self, r: RectF, c: Color) {
        self.push_clip(r);
        self.clear(c);
        self.pop_clip();
    }

    pub fn fill(&mut self, r: RectF, c: Color, radius: f32) {
        if r.is_empty() {
            return;
        }
        let Some(brush) = self.brush(c) else { return };
        let rect = d2d_rect(&r);
        // SAFETY: drawing between BeginDraw and EndDraw with our brush.
        unsafe {
            if radius > 0.0 {
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                self.rt.FillRoundedRectangle(&raw const rounded, &brush);
            } else {
                self.rt.FillRectangle(&raw const rect, &brush);
            }
        }
    }

    pub fn stroke(&mut self, r: RectF, c: Color, radius: f32, width: f32) {
        let inner = r.inset(width / 2.0, width / 2.0); // keep the stroke inside, on pixel centres
        if inner.is_empty() {
            return;
        }
        let Some(brush) = self.brush(c) else { return };
        let rect = d2d_rect(&inner);
        // SAFETY: as in fill.
        unsafe {
            if radius > 0.0 {
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                self.rt.DrawRoundedRectangle(&raw const rounded, &brush, width, None);
            } else {
                self.rt.DrawRectangle(&raw const rect, &brush, width, None);
            }
        }
    }

    /// A dashed rounded rectangle (the apps panel's drop area).
    pub fn stroke_dashed(&mut self, r: RectF, c: Color, radius: f32, width: f32) {
        let Some(factory) = d2d_factory() else { return };
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_FLAT,
            endCap: D2D1_CAP_STYLE_FLAT,
            dashCap: D2D1_CAP_STYLE_FLAT,
            lineJoin: D2D1_LINE_JOIN_MITER,
            miterLimit: 10.0,
            dashStyle: D2D1_DASH_STYLE_DASH,
            dashOffset: 0.0,
        };
        // SAFETY: `props` lives across the call.
        let Ok(dashes): windows_core::Result<ID2D1StrokeStyle> =
            (unsafe { factory.CreateStrokeStyle(&raw const props, None) })
        else {
            return;
        };
        let Some(brush) = self.brush(c) else { return };
        let rounded = D2D1_ROUNDED_RECT {
            rect: d2d_rect(&r),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in fill.
        unsafe { self.rt.DrawRoundedRectangle(&raw const rounded, &brush, width, &dashes) };
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), c: Color, width: f32) {
        let Some(brush) = self.brush(c) else { return };
        // SAFETY: as in fill.
        unsafe {
            self.rt.DrawLine(
                Vector2 { x: a.0, y: a.1 },
                Vector2 { x: b.0, y: b.1 },
                &brush,
                width,
                None,
            )
        };
    }

    pub fn circle(&mut self, center: (f32, f32), radius: f32, c: Color) {
        let Some(brush) = self.brush(c) else { return };
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 {
                x: center.0,
                y: center.1,
            },
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in fill.
        unsafe { self.rt.FillEllipse(&raw const ellipse, &brush) };
    }

    /// Single line, vertically centred, ellipsis when it does not fit.
    pub fn text(&mut self, text: &str, r: RectF, font: Font, c: Color, align: Align) {
        let Some(format) = self.fonts.format(font).cloned() else {
            return;
        };
        if text.is_empty() || r.right <= r.left {
            return;
        }
        let Some(brush) = self.brush(c) else { return };
        let units = wide(text);
        let rect = d2d_rect(&r);
        let alignment = match align {
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        };
        // SAFETY: drawing between BeginDraw and EndDraw; `units` and `rect` live across the call.
        unsafe {
            let _ = format.SetTextAlignment(alignment);
            self.rt.DrawText(
                &units,
                &format,
                &raw const rect,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        if let Some(cut) = self.cut
            && self.fonts.text_width(font, text) > r.width() + 0.5
        {
            let shown = self.clips.last().map_or(r, |clip| r.intersect(clip));
            if !shown.is_empty() {
                cut.borrow_mut().push(CutText {
                    rect: shown,
                    text: text.to_owned(),
                });
            }
        }
    }

    /// A single glyph of the icon fonts, centred.
    pub fn icon(&mut self, glyph: char, r: RectF, font: Font, c: Color) {
        let mut buffer = [0u8; 4];
        self.text(glyph.encode_utf8(&mut buffer), r, font, c, Align::Center);
    }

    /// Wrapped paragraph from the top of `r`; returns the height used.
    pub fn paragraph(&mut self, text: &str, r: RectF, font: Font, c: Color) -> f32 {
        let Some(layout) = text_layout(self.fonts.format(font), text, r.width(), true) else {
            return 0.0;
        };
        let Some(brush) = self.brush(c) else { return 0.0 };
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe {
            self.rt.DrawTextLayout(
                Vector2 { x: r.left, y: r.top },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        metrics(&layout).map_or(0.0, |m| m.height)
    }

    #[must_use]
    pub fn width(&self, text: &str, font: Font) -> f32 {
        self.fonts.text_width(font, text)
    }

    #[must_use]
    pub fn paragraph_height(&self, text: &str, width: f32, font: Font) -> f32 {
        self.fonts.text_height(font, text, width)
    }

    pub fn push_clip(&mut self, r: RectF) {
        let rect = d2d_rect(&r);
        // SAFETY: drawing between BeginDraw and EndDraw; popped by pop_clip.
        unsafe {
            self.rt
                .PushAxisAlignedClip(&raw const rect, D2D1_ANTIALIAS_MODE_ALIASED)
        };
        let clip = self.clips.last().map_or(r, |outer| r.intersect(outer));
        self.clips.push(clip);
    }

    pub fn pop_clip(&mut self) {
        // SAFETY: matches a push_clip.
        unsafe { self.rt.PopAxisAlignedClip() };
        self.clips.pop();
    }

    /// A premultiplied BGRA image `px` square, drawn into `r` at `opacity`.
    pub fn bitmap(&mut self, pixels: &[u8], px: u32, r: RectF, opacity: f32) -> bool {
        if px == 0 || pixels.len() != (px as usize) * (px as usize) * 4 {
            return false;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        // SAFETY: `pixels` holds px*px*4 bytes with pitch px*4; the bitmap copies them.
        let bitmap = unsafe {
            self.rt.CreateBitmap(
                D2D_SIZE_U { width: px, height: px },
                Some(pixels.as_ptr().cast()),
                px * 4,
                &raw const props,
            )
        };
        let Ok(bitmap) = bitmap else { return false };
        let rect = d2d_rect(&r);
        // SAFETY: drawing between BeginDraw and EndDraw.
        unsafe {
            self.rt.DrawBitmap(
                &bitmap,
                Some(&raw const rect),
                opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            )
        };
        true
    }
}

/// Paints `rect` (client coordinates of `dc`) through the thread's surface. `gdi` runs after Direct2D
/// on the same pixels (its origin moved to the same coordinates), for areas that must match GDI-drawn
/// child controls.
///
/// `draw` runs again when Direct2D lost its target in the middle of it (a sleep, a driver update):
/// the window was validated by `BeginPaint`, so a lost frame would stay on the screen.
pub fn paint<'a>(
    dc: HDC,
    rect: RectI,
    fonts: &'a Fonts,
    mut draw: impl FnMut(&mut Canvas<'a>),
    gdi: Option<&dyn Fn(HDC)>,
) {
    let (width, height) = (rect.width(), rect.height());
    if width <= 0 || height <= 0 {
        return;
    }
    let mut surface = SURFACE.with(RefCell::take).unwrap_or_else(Surface::new);
    for _attempt in 0..2 {
        let Some(buffer) = surface.buffer(width, height) else {
            break;
        };
        let Some(target) = surface.target() else { break };
        if !draw_frame(&target, buffer, rect, fonts, &mut draw) {
            surface.target = None; // made again for the second attempt, or the next paint
            continue;
        }
        // SAFETY: GDI on our buffer, state saved and restored; then one copy to the window's DC.
        unsafe {
            if let Some(gdi) = gdi {
                let saved = SaveDC(buffer);
                let _ = SetViewportOrgEx(buffer, -rect.left, -rect.top, None);
                gdi(buffer);
                let _ = RestoreDC(buffer, saved);
            }
            let _ = BitBlt(dc, rect.left, rect.top, width, height, Some(buffer), 0, 0, SRCCOPY);
        }
        break;
    }
    SURFACE.with(|s| s.replace(Some(surface)));
}

/// Direct2D's half of a paint; false when the target is lost.
fn draw_frame<'a>(
    target: &ID2D1DCRenderTarget,
    buffer: HDC,
    rect: RectI,
    fonts: &'a Fonts,
    draw: &mut impl FnMut(&mut Canvas<'a>),
) -> bool {
    let local = crate::gdi::rect(RectI::new(0, 0, rect.width(), rect.height()));
    let transform = Matrix3x2::translation(-(rect.left as f32), -(rect.top as f32));
    // SAFETY: our target bound to our memory DC, then BeginDraw, paired with EndDraw below.
    unsafe {
        if target.BindDC(buffer, &raw const local).is_err() {
            return false;
        }
        target.BeginDraw();
        target.SetTransform(&raw const transform);
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    }
    draw(&mut Canvas {
        rt: (**target).clone(),
        fonts,
        brush: None,
        cut: None,
        clips: Vec::new(),
    });
    // SAFETY: closes the BeginDraw above.
    let ended = unsafe { target.EndDraw(None, None) };
    !matches!(ended, Err(e) if e.code() == D2DERR_RECREATE_TARGET)
}

/// `WM_PAINT` of a window that draws all of its client area: [`paint`] between `BeginPaint` and
/// `EndPaint`.
pub fn paint_window<'a>(
    hwnd: HWND,
    fonts: &'a Fonts,
    mut draw: impl FnMut(&mut Canvas<'a>),
    gdi: Option<&dyn Fn(HDC)>,
) {
    crate::gdi::with_paint(hwnd, |dc| {
        paint(dc, crate::sys::client_rect(hwnd), fonts, &mut draw, gdi)
    });
}

/// Runs `draw` on a memory DC `width` x `height` pixels big, cleared to zero, and returns its pixels:
/// premultiplied BGRA, top-down. For looking at what a paint does without a window.
pub fn render(width: i32, height: i32, draw: impl FnOnce(HDC)) -> Option<Vec<u8>> {
    let bytes = usize::try_from(i64::from(width) * i64::from(height) * 4).ok()?;
    // SAFETY: our own DC and DIB, the DIB selected while `draw` runs and deselected before both are
    // deleted; GdiFlush ends GDI's writes before the `bytes` of the section are read.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let pixels = create_dib(Some(dc), width, height).map(|(dib, bits)| {
            let old = SelectObject(dc, dib.into());
            draw(dc);
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits, bytes).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
            pixels
        });
        let _ = DeleteDC(dc);
        pixels
    }
}

/// `ApplyBackdrop`: refreshes the palette and applies the matching title bar and Mica (or the
/// opaque fallback) to a top-level window.
pub fn apply_backdrop(window: HWND) {
    theme::refresh_theme();
    let dark = BOOL::from(theme::dark_theme());
    let contrast = crate::sys::high_contrast();
    let backdrop: DWM_SYSTEMBACKDROP_TYPE = if contrast { DWMSBT_NONE } else { DWMSBT_MAINWINDOW };
    // SAFETY: each attribute points to a value of its documented type and size.
    unsafe {
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<BOOL>() as u32,
        );
        let mica = DwmSetWindowAttribute(
            window,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
            && !contrast;
        theme::set_mica(mica);
        let margins = if mica {
            MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            }
        } else {
            MARGINS::default()
        };
        let _ = DwmExtendFrameIntoClientArea(window, &raw const margins);
        // Windows 11 without Mica: a seamless caption. With Mica, or under high contrast (which has
        // caption colours of its own), Windows' own again: the colour set before would stay.
        let caption = if mica || contrast {
            DWMWA_COLOR_DEFAULT
        } else {
            theme::palette().opaque_base.to_colorref()
        };
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_CAPTION_COLOR,
            (&raw const caption).cast(),
            size_of::<u32>() as u32,
        );
    }
}
