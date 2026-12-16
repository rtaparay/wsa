// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The palette, light or dark, and the surface arithmetic of Mica: port of the `Color` namespace,
//! `ThemeMode`, `RefreshTheme`, `DarkTheme` and `Graphics::{Base, Surface, GdiSurface, GdiOpaque}` of
//! `legacy/src/gui/Theme.{h,cpp}`. The Windows calls (high contrast, DWM backdrop) are in
//! [`crate::d2d`] (`apply_backdrop`); this module holds the values and the choice.
//!
//! The palette in use is read at paint time ([`palette`]), so a theme switch repaints with the
//! new one. The window's thread owns it (one UI thread per process, as in the C++).
use crate::geom::Color;
use std::cell::Cell;
use wsa_win::handle::RegRoot;
use wsa_win::settings::{self, Store};

/// Windows 11's layer values for one theme, with the Android green as the accent (deep enough for
/// white text on accent buttons; a lighter or darker green for text on the layers).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub card: Color,
    pub card_stroke: Color,
    pub control: Color,
    pub control_hot: Color,
    pub control_pressed: Color,
    pub control_disabled: Color,
    pub control_stroke: Color,
    /// An edit field's border.
    pub input_stroke: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub text_disabled: Color,
    pub accent: Color,
    pub accent_hot: Color,
    pub accent_pressed: Color,
    /// Text on accent fills, white in both themes.
    pub on_accent: Color,
    pub on_accent_pressed: Color,
    /// Android green, for text on the layers.
    pub accent_text: Color,
    /// Bluetooth blue, for icons on the layers.
    pub bluetooth: Color,
    /// Sponsor pink (GitHub Sponsors' heart), apart from green = action.
    pub support: Color,
    pub success: Color,
    pub caution: Color,
    pub critical: Color,
    pub hover: Color,
    pub selected: Color,
    pub track: Color,
    /// Scroll bar thumb.
    pub thumb: Color,
    pub thumb_hot: Color,
    /// A dialog's button row.
    pub footer: Color,
    pub footer_line: Color,
    /// Popup menus are opaque windows.
    pub flyout: Color,
    pub flyout_hot: Color,
    pub flyout_stroke: Color,
    /// The window background without Mica.
    pub opaque_base: Color,
}

impl Palette {
    /// Windows 11 dark (the C++ initial values).
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            card: Color::white(0.050),
            card_stroke: Color::white(0.075),
            control: Color::white(0.061),
            control_hot: Color::white(0.090),
            control_pressed: Color::white(0.035),
            control_disabled: Color::white(0.040),
            control_stroke: Color::white(0.075),
            input_stroke: Color::white(0.300),
            text: Color::white(1.000),
            text2: Color::white(0.786),
            text3: Color::white(0.545),
            text_disabled: Color::white(0.363),
            accent: Color::rgb(0x1F8F55),
            accent_hot: Color::rgb(0x26A563),
            accent_pressed: Color::rgb(0x197646),
            on_accent: Color::white(1.000),
            on_accent_pressed: Color::white(0.800),
            accent_text: Color::rgb(0x3DDC84),
            bluetooth: Color::rgb(0x3BA4FF),
            support: Color::rgb(0xDB61A2),
            success: Color::rgb(0x6CCB5F),
            caution: Color::rgb(0xFCE100),
            critical: Color::rgb(0xFF99A4),
            hover: Color::white(0.045),
            selected: Color::white(0.080),
            track: Color::white(0.100),
            thumb: Color::white(0.300),
            thumb_hot: Color::white(0.500),
            footer: Color::black(0.180),
            footer_line: Color::white(0.060),
            flyout: Color::rgb(0x2C2C2C),
            flyout_hot: Color::rgb(0x3A3A3A),
            flyout_stroke: Color::rgb(0x454545),
            opaque_base: Color::rgb(0x202020),
        }
    }

    /// Windows 11 light: white layers over the light Mica, black text in steps; the greens, blue
    /// and pink darkened until they read on white.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            card: Color::white(0.700),
            card_stroke: Color::black(0.058),
            control: Color::white(0.700),
            control_hot: Color::white(0.500),
            control_pressed: Color::white(0.300),
            control_disabled: Color::white(0.300),
            control_stroke: Color::black(0.090),
            input_stroke: Color::black(0.350),
            text: Color::black(0.896),
            text2: Color::black(0.606),
            text3: Color::black(0.446),
            text_disabled: Color::black(0.361),
            accent: Color::rgb(0x1F8F55),
            accent_hot: Color::rgb(0x23995B),
            accent_pressed: Color::rgb(0x1A7A49),
            on_accent: Color::white(1.000),
            on_accent_pressed: Color::white(0.800),
            accent_text: Color::rgb(0x14783F),
            bluetooth: Color::rgb(0x0067C0),
            support: Color::rgb(0xBF3989),
            success: Color::rgb(0x0F7B0F),
            caution: Color::rgb(0x9D5D00),
            critical: Color::rgb(0xC42B1C),
            hover: Color::black(0.037),
            selected: Color::black(0.060),
            track: Color::black(0.120),
            thumb: Color::black(0.300),
            thumb_hot: Color::black(0.450),
            footer: Color::black(0.030),
            footer_line: Color::black(0.080),
            flyout: Color::rgb(0xF9F9F9),
            flyout_hot: Color::rgb(0xEAEAEA),
            flyout_stroke: Color::rgb(0xD5D5D5),
            opaque_base: Color::rgb(0xF3F3F3),
        }
    }

    #[must_use]
    pub const fn of(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}

thread_local! {
    static PALETTE: Cell<Palette> = const { Cell::new(Palette::dark()) };
    static DARK: Cell<bool> = const { Cell::new(true) };
    static MICA: Cell<bool> = const { Cell::new(false) };
}

/// The palette in use.
#[must_use]
pub fn palette() -> Palette {
    PALETTE.with(Cell::get)
}

/// `DarkTheme()`: the palette in use is the dark one.
#[must_use]
pub fn dark_theme() -> bool {
    DARK.with(Cell::get)
}

/// Sets the palette; true when it changed.
pub fn use_palette(dark: bool) -> bool {
    if dark == dark_theme() {
        return false;
    }
    PALETTE.with(|p| p.set(Palette::of(dark)));
    DARK.with(|d| d.set(dark));
    true
}

/// Mica is decided per process: either every window gets it or none does (`Graphics::mica`).
#[must_use]
pub fn mica() -> bool {
    MICA.with(Cell::get)
}

pub fn set_mica(on: bool) {
    MICA.with(|m| m.set(on));
}

/// Light or dark: Windows' app mode, or the user's choice (View > Theme), kept in the setting "Theme".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Automatic,
    Light,
    Dark,
}

impl ThemeMode {
    /// The setting's text ("light", "dark", anything else automatic).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Automatic,
        }
    }

    #[must_use]
    pub const fn setting(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Automatic => "auto",
        }
    }
}

/// `GetThemeMode`.
#[must_use]
pub fn theme_mode() -> ThemeMode {
    ThemeMode::parse(&settings::read("Theme", ""))
}

/// `SetThemeMode`: saves it; [`refresh_theme`] applies it.
pub fn set_theme_mode(mode: ThemeMode) {
    let _ = settings::write("Theme", mode.setting());
}

/// The palette a mode asks for: high contrast keeps the dark one under the system colours of the
/// title bar; Automatic follows Windows' app mode.
#[must_use]
pub fn wants_dark(mode: ThemeMode, high_contrast: bool, windows_light_apps: bool) -> bool {
    high_contrast || mode == ThemeMode::Dark || (mode == ThemeMode::Automatic && !windows_light_apps)
}

/// Windows' app mode (Settings > Personalization > Colors): light apps.
#[must_use]
pub fn windows_uses_light_apps() -> bool {
    Store::new(
        RegRoot::CurrentUser,
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
    )
    .read_dword("AppsUseLightTheme", 0)
        != 0
}

/// `RefreshTheme`: sets the palette for the saved mode; true when it changed.
pub fn refresh_theme() -> bool {
    use_palette(wants_dark(
        theme_mode(),
        crate::sys::high_contrast(),
        windows_uses_light_apps(),
    ))
}

/// `Graphics::Base`: the window background (transparent on Mica).
#[must_use]
pub fn base() -> Color {
    if mica() {
        Color::black(0.0)
    } else {
        palette().opaque_base
    }
}

/// `Graphics::Surface`: the pixel value a child window must fill with to look like `layer` drawn
/// over the base.
#[must_use]
pub fn surface(layer: Color) -> Color {
    surface_of(layer, mica(), palette().opaque_base)
}

/// [`surface`] for a given backdrop (pure, tested).
#[must_use]
pub fn surface_of(layer: Color, mica: bool, opaque_base: Color) -> Color {
    if mica { layer } else { layer.over(opaque_base) }
}

/// `Graphics::GdiSurface`: GDI colour that reproduces `layer` (GDI pixels have alpha 0: on Mica
/// they add to the backdrop).
#[must_use]
pub fn gdi_surface(layer: Color) -> u32 {
    gdi_surface_of(layer, mica(), palette().opaque_base)
}

/// [`gdi_surface`] for a given backdrop (pure, tested).
#[must_use]
pub fn gdi_surface_of(layer: Color, mica: bool, opaque_base: Color) -> u32 {
    if !mica {
        return surface_of(layer, false, opaque_base).to_colorref();
    }
    // Premultiplied value with alpha 0: DWM adds it to the backdrop, matching the D2D layer.
    Color {
        r: layer.r * layer.a,
        g: layer.g * layer.a,
        b: layer.b * layer.a,
        a: 1.0,
    }
    .to_colorref()
}

/// `Graphics::GdiOpaque`: GDI colour of `layer` over the opaque base, for a child that has its own
/// opaque surface. Adding to Mica can only lighten, so dark text of the light theme needs one.
#[must_use]
pub fn gdi_opaque(layer: Color) -> u32 {
    layer.over(palette().opaque_base).to_colorref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_choice() {
        assert_eq!(ThemeMode::parse("light"), ThemeMode::Light);
        assert_eq!(ThemeMode::parse("dark"), ThemeMode::Dark);
        assert_eq!(ThemeMode::parse("auto"), ThemeMode::Automatic);
        assert_eq!(ThemeMode::parse(""), ThemeMode::Automatic);
        assert_eq!(ThemeMode::Light.setting(), "light");
        assert!(
            wants_dark(ThemeMode::Light, true, true),
            "high contrast keeps the dark palette"
        );
        assert!(!wants_dark(ThemeMode::Light, false, false));
        assert!(wants_dark(ThemeMode::Automatic, false, false));
        assert!(!wants_dark(ThemeMode::Automatic, false, true));
        assert!(wants_dark(ThemeMode::Dark, false, true));
    }

    #[test]
    fn palette_switch() {
        assert!(dark_theme());
        assert!(!use_palette(true));
        assert!(use_palette(false));
        assert_eq!(palette(), Palette::light());
        assert!(use_palette(true));
        assert_eq!(palette().opaque_base, Color::rgb(0x202020));
    }

    #[test]
    fn surfaces() {
        let base = Color::rgb(0x202020);
        let card = Color::white(0.05);
        assert_eq!(surface_of(card, true, base), card);
        let opaque = surface_of(card, false, base);
        assert!((opaque.a - 1.0).abs() < f32::EPSILON);
        // 0x20 = 32: 255 * 0.05 + 32 * 0.95 = 43.15 -> 43 = 0x2B.
        assert_eq!(opaque.to_colorref(), 0x2B2B2B);
        // On Mica a GDI pixel adds to the backdrop: the premultiplied value.
        assert_eq!(gdi_surface_of(card, true, base), 0x0D0D0D);
        assert_eq!(gdi_surface_of(card, false, base), 0x2B2B2B);
    }
}
