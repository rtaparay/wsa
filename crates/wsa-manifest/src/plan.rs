// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What to download, and what a release asks of WSA-Rust (pure ports of `MakePlan` and
//! `JohnsonOrder` in `legacy/src/core/Install.cpp`, `AppTooOld` / `NewerApp` / the release check
//! of `Record` in `legacy/src/core/Update.cpp`, and the component check of `VerifyInstalled` in
//! `legacy/src/core/Release.cpp`).

use crate::manifest::{AppRelease, Component, ComponentKind, Manifest, Presence};
use crate::state::InstalledState;
use crate::version::compare_versions;
use std::cmp::Ordering;

/// What the plan needs to know of this Windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanOptions {
    /// Windows needs WSAPatch (C++ `SystemInfo::NeedsPatch`: build >= 28000 and the client not
    /// patched): only then is the optional `wsapatch` component part of the plan.
    pub needs_patch: bool,
}

/// One component of the release and whether it has to be downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanItem<'m> {
    pub component: &'m Component,
    /// False: already installed with the same content.
    pub needed: bool,
}

/// What has to be downloaded into a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan<'m> {
    /// In manifest order; optional components left out unless needed.
    pub items: Vec<PlanItem<'m>>,
    /// `packedSize` of the needed components.
    pub download_bytes: u64,
    /// `size` of the needed components.
    pub disk_bytes: u64,
    /// The source offers an older release than the installed one (a mirror not synced yet, a
    /// local test release replaced): not an update, installed only when asked for.
    pub older: bool,
}

impl<'m> Plan<'m> {
    /// Nothing to download.
    pub fn up_to_date(&self) -> bool {
        self.items.iter().all(|i| !i.needed)
    }

    /// The needed components in the order to download and unpack them: Johnson's rule for a
    /// two-machine flow shop, with typical rates (network 25 MB/s, unpacking 400 MB/s). Jobs whose
    /// download is not longer than their unpacking go first by increasing download time, the rest
    /// last by decreasing unpacking time; ties keep manifest order. In practice: the largest
    /// unpacked size first.
    pub fn download_order(&self) -> Vec<&'m Component> {
        const DOWNLOAD_RATE: f64 = 25e6; // bytes/s: a 200 Mbit/s connection
        const UNPACK_RATE: f64 = 400e6; // bytes/s written: zstd -d, SHA-256 and the disk
        struct Job<'c> {
            c: &'c Component,
            a: f64,
            b: f64,
        }
        let (mut first, mut last): (Vec<Job<'m>>, Vec<Job<'m>>) = self
            .items
            .iter()
            .filter(|i| i.needed)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let (packed, size) = (i.component.packed_size as f64, i.component.size as f64);
                Job {
                    c: i.component,
                    a: packed / DOWNLOAD_RATE,
                    b: size / UNPACK_RATE,
                }
            })
            .partition(|j| j.a <= j.b);
        first.sort_by(|x, y| x.a.total_cmp(&y.a));
        last.sort_by(|x, y| y.b.total_cmp(&x.b));
        first.into_iter().chain(last).map(|j| j.c).collect()
    }
}

/// What has to be downloaded (port of `MakePlan`). A component is skipped when the state lists it
/// with the same `packedSha256` and it is present in the folder (`exists` answers for a path
/// relative to the install folder, see [`Component::presence`]). Optional components are only
/// planned when they are `wsapatch` and Windows needs it.
pub fn plan<'m>(
    manifest: &'m Manifest,
    state: &InstalledState,
    options: &PlanOptions,
    exists: impl Fn(&str) -> bool,
) -> Plan<'m> {
    let mut plan = Plan {
        items: Vec::new(),
        download_bytes: 0,
        disk_bytes: 0,
        older: release_older_than_installed(manifest, state),
    };
    for c in &manifest.components {
        if c.optional && !(c.id == "wsapatch" && options.needs_patch) {
            continue;
        }
        let present = || match c.presence() {
            Presence::Always => true,
            Presence::PathExists(path) => exists(&path),
        };
        let same = state
            .components
            .get(&c.id)
            .is_some_and(|sha| *sha == c.packed_sha256.to_hex())
            && present();
        plan.items.push(PlanItem {
            component: c,
            needed: !same,
        });
        if !same {
            plan.download_bytes = plan.download_bytes.saturating_add(c.packed_size);
            plan.disk_bytes = plan.disk_bytes.saturating_add(c.size);
        }
    }
    plan
}

/// The installed release is newer than the manifest's (`Plan::older`).
pub fn release_older_than_installed(manifest: &Manifest, state: &InstalledState) -> bool {
    state.is_installed() && compare_versions(&manifest.version, &state.version) == Ordering::Less
}

/// The manifest offers a newer release than the one installed (what the update check records).
pub fn release_newer_than_installed(manifest: &Manifest, state: &InstalledState) -> bool {
    state.is_installed() && compare_versions(&manifest.version, &state.version) == Ordering::Greater
}

/// This WSA-Rust (`app_version`, C++ `Config::kAppVersion`) is older than the release requires
/// (`app.minimum`): it must not install the release. No `app` entry or no minimum: never.
pub fn app_too_old(manifest: &Manifest, app_version: &str) -> bool {
    manifest
        .app
        .as_ref()
        .and_then(|a| a.minimum.as_deref())
        .is_some_and(|minimum| compare_versions(app_version, minimum) == Ordering::Less)
}

/// The newer WSA-Rust an official manifest offers to an official WSA-Rust.exe, if any
/// (`official_features`: this executable is the publisher's, C++ `Signature::OfficialFeatures`).
pub fn newer_app<'m>(manifest: &'m Manifest, app_version: &str, official_features: bool) -> Option<&'m AppRelease> {
    if !manifest.official || !official_features {
        return None;
    }
    manifest
        .app
        .as_ref()
        .filter(|a| compare_versions(&a.version, app_version) == Ordering::Greater)
}

/// The verdict on an installed official release (C++ `Release::State`; values as stored).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ReleaseState {
    Unknown = 0,
    /// The publisher's release, unchanged.
    Official = 1,
    /// The host is reading the images (first start after installing).
    Checking = 2,
    /// Not an official release (or installed by something else).
    Unsigned = 3,
    /// An official release whose files were changed afterwards.
    Modified = 4,
    /// No WSA installed.
    Missing = 5,
}

/// What reading one installed file gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDigest {
    /// Lower-case hex SHA-256 of the file.
    Digest(String),
    /// Missing or unreadable.
    Unreadable,
    /// The check was canceled while reading.
    Canceled,
}

/// The component part of `VerifyInstalled`, for a manifest whose catalog already vouches for it:
/// every disk and file (archives are Microsoft's part) must have the digest the manifest lists.
/// An optional component that is not there is skipped; a component without `sha256` (a release
/// from before the digests) makes the release unsigned, an unreadable or different file modified.
/// `exists` and `digest` take paths relative to the install folder.
pub fn verify_components(
    manifest: &Manifest,
    exists: impl Fn(&str) -> bool,
    mut digest: impl FnMut(&str) -> FileDigest,
) -> ReleaseState {
    let mut checked = false;
    for c in &manifest.components {
        if c.kind == ComponentKind::Archive {
            continue;
        }
        if c.optional && !exists(&c.target) {
            continue;
        }
        let Some(expected) = c.sha256 else {
            return ReleaseState::Unsigned;
        };
        match digest(&c.target) {
            FileDigest::Canceled => return ReleaseState::Unknown,
            FileDigest::Digest(d) if d == expected.to_hex() => checked = true,
            FileDigest::Digest(_) | FileDigest::Unreadable => return ReleaseState::Modified,
        }
    }
    if checked {
        ReleaseState::Official
    } else {
        ReleaseState::Unsigned
    }
}
