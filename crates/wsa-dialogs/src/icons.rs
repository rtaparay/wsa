// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The icons of Android apps, for the panel and the share menu: `AndroidAppIcon` and `Pixels` of
//! `legacy/src/gui/AppsPanel.cpp`.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{GENERIC_READ, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::SHDefExtractIconW;
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows_core::HSTRING;
use wsa_core::launch::share_package_valid;
use wsa_gui::gdi::Icon;

/// Where an app's icon may be.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IconSource {
    pub package: String,
    /// The icon file of its shortcut and the icon's index in it; empty for none.
    pub file: PathBuf,
    pub index: i32,
}

/// Reads icons. Needs COM on the thread; kept and used there.
pub(crate) struct Icons {
    factory: Option<IWICImagingFactory>,
    /// WSA's own pictures, `<package>.png`.
    folder: PathBuf,
}

impl Icons {
    /// WSA's folder of this user.
    pub fn new() -> Self {
        let data = wsa_core::paths::package_data_folder().unwrap_or_default();
        Self::in_folder(data.join("LocalState"))
    }

    pub fn in_folder(folder: PathBuf) -> Self {
        // SAFETY: no outer object; without COM on this thread the call only fails.
        let factory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok();
        Self { factory, folder }
    }

    /// An app's icon, `px` square, premultiplied BGRA: WSA's own, extracted from Android, else that of
    /// its shortcut. Empty when neither loads.
    pub fn get(&self, source: &IconSource, px: i32) -> Vec<u8> {
        self.own(source, px)
            .or_else(|| self.of_shortcut(source, px))
            .unwrap_or_default()
    }

    fn own(&self, source: &IconSource, px: i32) -> Option<Vec<u8>> {
        // Android names the package: it must not name a file elsewhere.
        if !share_package_valid(&source.package) {
            return None;
        }
        let png = self.folder.join(format!("{}.png", source.package));
        if !png.is_file() {
            return None;
        }
        // SAFETY: a live factory; the file name lives across the call.
        let frame = unsafe {
            self.factory
                .as_ref()?
                .CreateDecoderFromFilename(
                    &HSTRING::from(png.as_os_str()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?
                .GetFrame(0)
                .ok()?
        };
        self.pixels(&frame.into(), px)
    }

    fn of_shortcut(&self, source: &IconSource, px: i32) -> Option<Vec<u8>> {
        if source.file.as_os_str().is_empty() {
            return None;
        }
        let file = HSTRING::from(source.file.as_os_str());
        let (mut icon, size) = (HICON::default(), px as u32 & 0xFFFF);
        // SAFETY: the name lives across the call; `icon` receives an icon that is ours.
        let icon = unsafe {
            let found = SHDefExtractIconW(&file, source.index, 0, Some(&raw mut icon), None, size | (size << 16));
            if found != S_OK || icon.is_invalid() {
                return None;
            }
            Icon::from_raw(icon)
        };
        // SAFETY: a live factory and icon; the bitmap copies it.
        let bitmap = unsafe { self.factory.as_ref()?.CreateBitmapFromHICON(icon.get()) }.ok()?;
        self.pixels(&bitmap.into(), px)
    }

    /// Scaled after the conversion to premultiplied colours: no dark fringes.
    fn pixels(&self, source: &IWICBitmapSource, px: i32) -> Option<Vec<u8>> {
        let factory = self.factory.as_ref()?;
        let side = u32::try_from(px).ok().filter(|side| (1..=1024).contains(side))?;
        let mut pixels = vec![0u8; side as usize * side as usize * 4];
        // SAFETY: live interfaces; `pixels` holds side * 4 bytes a row and `side` rows.
        unsafe {
            let converter = factory.CreateFormatConverter().ok()?;
            let format = GUID_WICPixelFormat32bppPBGRA;
            converter
                .Initialize(
                    source,
                    &raw const format,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&converter, side, side, WICBitmapInterpolationModeHighQualityCubic)
                .ok()?;
            scaler.CopyPixels(std::ptr::null(), side * 4, &mut pixels).ok()?;
        }
        Some(pixels)
    }
}

/// The icon file and index of a shortcut found by `wsa-core`.
pub(crate) fn source_of(app: &wsa_core::apps_in_windows::LauncherApp) -> IconSource {
    IconSource {
        package: app.package.clone(),
        file: Path::new(&app.icon).to_owned(),
        index: app.icon_index,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_shortcut_icons() {
        let _com = wsa_win::com::ComApartment::mta();
        let folder = std::env::temp_dir().join(format!("wsa-dialogs-icons-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        // 2 x 2, green at half opacity.
        let green = crate::preview::png(2, 2, &[0x00, 0x80, 0x00, 0x80].repeat(4));
        std::fs::write(folder.join("org.example.app.png"), &green).unwrap();
        std::fs::write(folder.join("outside.png"), &green).unwrap();
        std::fs::write(folder.join("org.broken.png"), b"no picture").unwrap();
        let icons = Icons::in_folder(folder.clone());
        let source = |package: &str, file: &str| IconSource {
            package: package.into(),
            file: file.into(),
            index: 0,
        };
        let own = icons.get(&source("org.example.app", ""), 32);
        assert_eq!(own.len(), 32 * 32 * 4);
        assert!(own[1] > 0, "{:?}", &own[..4]);
        // No picture, and none to be had: empty. A package never leaves the folder.
        assert!(icons.get(&source("org.missing", ""), 32).is_empty());
        let inside = Icons::in_folder(folder.join("sub"));
        assert!(inside.get(&source(r"..\outside", ""), 32).is_empty());
        // The shortcut's icon stands in, also for a picture that is damaged.
        let explorer = std::env::var("SystemRoot").unwrap() + r"\explorer.exe";
        for package in ["org.missing", "org.broken"] {
            let shell = icons.get(&source(package, &explorer), 48);
            assert_eq!(shell.len(), 48 * 48 * 4);
            assert!(shell.iter().any(|&v| v != 0));
        }
        assert!(icons.get(&source("org.example.app", ""), 0).is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
