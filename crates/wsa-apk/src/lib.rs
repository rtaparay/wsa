// WSA-Next © 2026 Marek Wesołowski - wesmar
//! ZIP, binary AndroidManifest (AXML) and APK/APKS/XAPK/OBB inspection.
//!
//! Port of `legacy/src/apk/{Zip,Bundle,AppManifest}.{h,cpp}` and of the CLI's `apk-info` text.
//! Every input here is a file the user chose, so it is untrusted: all parsing is bounds-checked,
//! work and memory are bounded by [`Limits`] (see that type for each bound and where its value
//! comes from), and there is no `unsafe`.
//!
//! - [`ZipArchive`]: central directory (ZIP64 too), stored and deflated entries.
//! - [`parse_manifest`], [`resource_string`]: `AndroidManifest.xml` and the app's name from
//!   `resources.arsc`.
//! - [`Bundle`]: which APKs, splits and OBB files of an `.apk`, `.apks`, `.apkm` or `.xapk` go to
//!   Android, and their bytes.
//! - [`apk_info_text`]: what `apk-info` prints.
#![forbid(unsafe_code)]

mod bundle;
mod bytes;
mod error;
mod info;
mod json;
mod limits;
mod manifest;
mod zip;

pub use bundle::{Bundle, BundleInfo, HostArch, Part, inspect, native_abis, safe_name};
pub use error::{Error, Result, ZipDefect};
pub use info::{apk_info_text, format_bytes};
pub use limits::Limits;
pub use manifest::{MAX_STRING, ManifestInfo, parse_manifest, resource_string};
pub use zip::{Method, ZipArchive, ZipEntry, is_safe_entry_name};
