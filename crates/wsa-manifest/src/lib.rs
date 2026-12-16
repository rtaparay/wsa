// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Release manifest (manifest.json): model and validation.
//!
//! A WSA-Rust release is a list of components, each one zstd stream, described by
//! `manifest.json` (written by `scripts/android/package-release.sh`):
//!
//! ```json
//! {
//!   "format": 1,
//!   "name": "WSA-Rust", "version": "15.0.20261212.3",
//!   "android": "Android 15", "variant": "Google Play", "arch": "arm64",
//!   "kernelsu": { "tag": "v3.4.2", "version": 33355 },
//!   "minWindowsBuild": 22000,
//!   "components": [
//!     { "id": "system", "kind": "disk", "target": "system.vhdx", "url": "system.vhdx.zst",
//!       "packedSize": 431234567, "packedSha256": "…", "size": 1085665280, "sha256": "…",
//!       "version": "15.0.20261212.3" }
//!   ],
//!   "app": { "version": "0.4.3", "url": "WSA-Rust.msi", "size": 1568768, "sha256": "…",
//!            "minimum": "0.4.0" }
//! }
//! ```
//!
//! This crate is the pure part of `legacy/src/core/Manifest.cpp`, of the planning in
//! `legacy/src/core/Install.cpp` and `legacy/src/core/Update.cpp`, and of the component check in
//! `legacy/src/core/Release.cpp`:
//!
//! - [`parse`] / [`parse_with`]: JSON ([`json`], strict) into a validated [`Manifest`];
//! - [`InstalledState`]: `wsa-rust.json`, read leniently and written as the C++ wrote it;
//! - [`plan()`]: which components to download; [`app_too_old`], [`newer_app`]: the `app` entry;
//! - [`paths`]: the Windows path rules shared with `wsa-unpack`.
//!
//! Loading over the network and the signature check (manifest.cat, WinTrust) are not here: the
//! manifest keeps its bytes ([`Manifest::raw`]) for the Windows layer to verify.
#![forbid(unsafe_code)]

mod digest;
pub mod json;
mod manifest;
pub mod paths;
mod plan;
pub mod sources;
mod state;
mod version;

pub use digest::{BadDigest, Sha256Digest};
pub use manifest::{
    AppRelease, Component, ComponentKind, FORMAT, HOST_ARCH, KernelSuRelease, Manifest, ManifestError, MemberType,
    PACKAGE_MANIFEST, ParseOptions, Presence, parse, parse_with, resolve_url,
};
pub use plan::{
    FileDigest, Plan, PlanItem, PlanOptions, ReleaseState, app_too_old, newer_app, plan, release_newer_than_installed,
    release_older_than_installed, verify_components,
};
pub use state::{InstalledState, STATE_FILE};
pub use version::compare_versions;

/// The signature catalog next to manifest.json (C++ `Release::kCatalogAsset`).
pub const CATALOG_ASSET: &str = "manifest.cat";
/// The installed release's manifest in the install folder (C++ `Release::kInstalledManifest`).
pub const INSTALLED_MANIFEST: &str = "release.json";
/// The installed release's catalog in the install folder (C++ `Release::kInstalledCatalog`).
pub const INSTALLED_CATALOG: &str = "release.cat";
/// The largest manifest (and catalog) a loader reads (C++ `Net::FetchText(url, 1 << 20)`).
pub const MAX_MANIFEST_BYTES: usize = 1 << 20;
