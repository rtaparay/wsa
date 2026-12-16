// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The release manifest: model, parsing and validation (port of `legacy/src/core/Manifest.cpp`).

use crate::digest::Sha256Digest;
use crate::json::{self, JsonError, Value};
use crate::paths::safe_target;
use serde::Serialize;
use std::fmt;

/// The only manifest format this crate reads (`"format": 1`).
pub const FORMAT: u64 = 1;

/// The processor family this build installs for (C++ `Config::kArch`): `"arm64"` on aarch64,
/// `"x64"` otherwise.
pub const HOST_ARCH: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };

/// How a component is unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentKind {
    /// A disk image: one file at `target`.
    Disk,
    /// One file at `target` (the kernel, the initrd, WSAPatch.exe).
    File,
    /// A tar unpacked into the folder `target` (`"."` = the install folder).
    Archive,
}

impl ComponentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ComponentKind::Disk => "disk",
            ComponentKind::File => "file",
            ComponentKind::Archive => "archive",
        }
    }
}

/// One downloadable part of a release (one zstd stream).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Component {
    /// `"system"`, `"system_ext"`, `"product"`, `"vendor"`, `"kernel"`, `"initrd"`, `"windows"`,
    /// `"metadata"`, `"userdata"`, `"wsapatch"`.
    pub id: String,
    pub kind: ComponentKind,
    /// Relative to the install folder; checked by [`safe_target`] (an archive may also be `"."`).
    pub target: String,
    /// Resolved against the manifest's URL ([`resolve_url`]).
    pub url: String,
    /// Bytes of the `.zst` file.
    pub packed_size: u64,
    /// SHA-256 of the `.zst` file: an installed component with the same digest is not downloaded again.
    pub packed_sha256: Sha256Digest,
    /// SHA-256 of a disk or file as installed; absent for archives and old releases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<Sha256Digest>,
    /// Unpacked bytes (archive: all files together); 0 = unknown, and then unpacking is unbounded.
    pub size: u64,
    /// The component's version; the release's version when not given.
    pub version: String,
    /// Only installed when needed (`wsapatch`).
    pub optional: bool,
}

/// What [`plan`](crate::plan()) needs to know of a component in the install folder to call it present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// Counted as present without looking (an archive other than `windows`).
    Always,
    /// Present when this path (relative to the install folder, `/`-separated) exists.
    PathExists(String),
}

/// The file whose existence marks the Windows part as installed (C++ `Config::kPackageManifest`).
pub const PACKAGE_MANIFEST: &str = "AppxManifest.xml";

impl Component {
    /// Port of `Present` in `legacy/src/core/Install.cpp`: a disk or file is present when its
    /// target exists; the `windows` archive when `AppxManifest.xml` exists in its folder; any other
    /// archive always.
    pub fn presence(&self) -> Presence {
        match self.kind {
            ComponentKind::Archive if self.id == "windows" => {
                Presence::PathExists(format!("{}/{PACKAGE_MANIFEST}", self.target))
            }
            ComponentKind::Archive => Presence::Always,
            ComponentKind::Disk | ComponentKind::File => Presence::PathExists(self.target.clone()),
        }
    }
}

/// WSA-Rust Setup (WSA-Rust.msi) as the release lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppRelease {
    /// `"0.2.0"`; never empty.
    pub version: String,
    /// Resolved against the manifest's URL; never empty.
    pub url: String,
    /// Never 0.
    pub size: u64,
    pub sha256: Sha256Digest,
    /// The oldest WSA-Rust.exe that may install this release; `None` = any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<String>,
}

/// The KernelSU-Next release of the images' kernelsu.ko.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KernelSuRelease {
    /// `"v3.4.2"`: `v`, then digits and dots, shorter than 32 characters (it becomes part of a URL).
    pub tag: String,
    /// `33355`; never 0.
    pub version: u32,
}

/// A parsed and validated release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// The URL (or path) it was loaded from.
    pub source: String,
    /// `"WSA-Rust"` when not given.
    pub name: String,
    pub version: String,
    pub android: String,
    pub variant: String,
    /// As written (`"x64"` when not given); equal to the expected family, ignoring ASCII case.
    pub arch: String,
    pub min_windows_build: u32,
    /// Never empty; ids are unique.
    pub components: Vec<Component>,
    /// Absent, or not usable as listed (an incomplete entry is left out, the release stays usable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<AppRelease>,
    /// Absent (or not valid): no KernelSU-Next mode with this release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernelsu: Option<KernelSuRelease>,
    /// The manifest's bytes as parsed: what a signature catalog vouches for.
    #[serde(skip)]
    pub raw: Vec<u8>,
    /// manifest.cat next to it, when the loader found one (not read here).
    #[serde(skip)]
    pub catalog: Option<Vec<u8>>,
    /// Set by the loader once the catalog is checked: signed by WSA-Rust's publisher and listing
    /// the SHA-256 of `raw`. Always `false` out of [`parse`].
    #[serde(skip)]
    pub official: bool,
}

impl Manifest {
    /// The component with this id.
    pub fn find(&self, id: &str) -> Option<&Component> {
        self.components.iter().find(|c| c.id == id)
    }
}

/// What [`parse_with`] checks the manifest against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseOptions {
    /// Where the manifest was loaded from: relative URLs are resolved against it.
    pub source_url: String,
    /// The processor family this WSA-Rust installs (compared ignoring ASCII case).
    pub arch: String,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            source_url: String::new(),
            arch: HOST_ARCH.to_owned(),
        }
    }
}

/// Which JSON type a missing member should have had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberType {
    Text,
    Number,
}

/// Why a manifest is refused. `Display` gives the C++ (English) messages.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestError {
    /// Not JSON (as [`json::parse`] accepts it).
    Json(JsonError),
    /// The document is not an object.
    NotAnObject,
    /// `format` is not 1 (or absent): a newer manifest format.
    Format,
    /// A required member is absent or of another type.
    Missing {
        key: &'static str,
        ty: MemberType,
    },
    /// Built for another processor family.
    OtherArch {
        version: String,
        arch: String,
        expected: String,
    },
    UnknownKind {
        kind: String,
        id: String,
    },
    UnsafeTarget(String),
    BadPackedSha256 {
        id: String,
    },
    BadSha256 {
        id: String,
    },
    DuplicateComponent(String),
    NoComponents,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const INVALID: &str = "The release manifest is not valid: ";
        match self {
            ManifestError::Json(e) => write!(f, "{INVALID}{e}"),
            ManifestError::NotAnObject => write!(f, "{INVALID}object expected"),
            ManifestError::Format => f.write_str("The release needs a newer WSA-Rust."),
            ManifestError::Missing {
                key,
                ty: MemberType::Text,
            } => write!(f, "{INVALID}\"{key}\" (text) is missing"),
            ManifestError::Missing {
                key,
                ty: MemberType::Number,
            } => {
                write!(f, "{INVALID}\"{key}\" (number) is missing")
            }
            ManifestError::OtherArch {
                version,
                arch,
                expected,
            } => write!(
                f,
                "Release {version} is built for {arch}, this WSA-Rust for {expected}: pick the release for this PC."
            ),
            ManifestError::UnknownKind { kind, id } => write!(f, "{INVALID}unknown kind \"{kind}\" of \"{id}\""),
            ManifestError::UnsafeTarget(target) => write!(f, "{INVALID}unsafe target \"{target}\""),
            ManifestError::BadPackedSha256 { id } => write!(f, "{INVALID}bad packedSha256 of \"{id}\""),
            ManifestError::BadSha256 { id } => write!(f, "{INVALID}bad sha256 of \"{id}\""),
            ManifestError::DuplicateComponent(id) => write!(f, "{INVALID}component \"{id}\" listed twice"),
            ManifestError::NoComponents => write!(f, "{INVALID}no components"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl From<JsonError> for ManifestError {
    fn from(e: JsonError) -> Self {
        ManifestError::Json(e)
    }
}

/// Resolves `relative` against the URL of the manifest (port of `ResolveUrl`):
///
/// - a URL with `://` is taken as it is;
/// - one starting with `/` is relative to the host (`https://h/a/m.json` + `/x` = `https://h/x`);
/// - anything else is relative to the folder of `base` (`a/b/manifest.json` + `x.zst` = `a/b/x.zst`).
///
/// `base`'s query and fragment are dropped. Like the C++, a `base` without any `/` is used whole
/// as the folder (`manifest.json` + `x` = `manifest.jsonx`): loaders pass URLs.
pub fn resolve_url(base: &str, relative: &str) -> String {
    if relative.contains("://") {
        return relative.to_owned();
    }
    let mut dir = &base[..base.find(['?', '#']).unwrap_or(base.len())];
    if let Some(slash) = dir.rfind('/') {
        dir = &dir[..=slash];
    }
    if relative.starts_with('/') {
        let host = dir
            .find("://")
            .and_then(|scheme| dir[scheme + 3..].find('/').map(|h| scheme + 3 + h));
        return match host {
            Some(host) => format!("{}{relative}", &dir[..host]),
            None => format!("{dir}{relative}"),
        };
    }
    format!("{dir}{relative}")
}

/// Parses a manifest loaded from nowhere in particular, for this build's processor family
/// ([`HOST_ARCH`]). Relative URLs stay relative.
pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
    parse_with(bytes, &ParseOptions::default())
}

fn require_string(item: &Value, key: &'static str) -> Result<String, ManifestError> {
    item.get(key).string().map(str::to_owned).ok_or(ManifestError::Missing {
        key,
        ty: MemberType::Text,
    })
}

/// Parses and validates a manifest (port of `ParseManifest`, same rules and order of checks):
///
/// 1. JSON object with `"format": 1`; `version` (text) required; `arch` (default `"x64"`)
///    must be `options.arch`.
/// 2. Every component: `id`, `kind`, `target`, `url`, `packedSha256` (text) and `packedSize`
///    (number) required; `kind` one of disk, file, archive; `target` safe (or `"."` for an
///    archive); `packedSha256` and, when given as text, `sha256` 64 hex digits; ids unique.
///    Defaults: `size` 0, `version` the release's, `optional` false; a member of another type
///    reads as absent.
/// 3. At least one component (`components` not an array counts as none).
/// 4. `app` is kept only when complete (version, url, size > 0, 64-hex sha256); `kernelsu`
///    only with a valid tag and a non-zero version. Neither ever fails the manifest.
pub fn parse_with(bytes: &[u8], options: &ParseOptions) -> Result<Manifest, ManifestError> {
    let root = json::parse(bytes)?;
    if !root.is_object() {
        return Err(ManifestError::NotAnObject);
    }
    if root.get("format").uint().unwrap_or(0) != FORMAT {
        return Err(ManifestError::Format);
    }
    let url = options.source_url.as_str();
    let version = require_string(&root, "version")?;
    // Android images and the Windows package are built for one architecture: x64 when not named.
    let arch = root.string_or("arch", "x64");
    if !arch.eq_ignore_ascii_case(&options.arch) {
        return Err(ManifestError::OtherArch {
            version,
            arch,
            expected: options.arch.clone(),
        });
    }
    let mut m = Manifest {
        source: url.to_owned(),
        name: root.string_or("name", "WSA-Rust"),
        android: root.string_or("android", ""),
        variant: root.string_or("variant", ""),
        // C++ truncated a value above u32::MAX to its low 32 bits; here it saturates (no Windows qualifies).
        min_windows_build: root
            .get("minWindowsBuild")
            .uint()
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
        version,
        arch,
        components: Vec::new(),
        app: None,
        kernelsu: None,
        raw: bytes.to_vec(),
        catalog: None,
        official: false,
    };

    for item in root.get("components").items() {
        let fields = (
            require_string(item, "id"),
            require_string(item, "kind"),
            require_string(item, "target"),
            require_string(item, "url"),
            require_string(item, "packedSha256"),
        );
        let (id, kind, target, link, packed_sha) = (fields.0?, fields.1?, fields.2?, fields.3?, fields.4?);
        let packed_size = item.get("packedSize").uint().ok_or(ManifestError::Missing {
            key: "packedSize",
            ty: MemberType::Number,
        })?;
        let kind = match kind.as_str() {
            "disk" => ComponentKind::Disk,
            "file" => ComponentKind::File,
            "archive" => ComponentKind::Archive,
            _ => return Err(ManifestError::UnknownKind { kind, id }),
        };
        if !safe_target(&target) && !(kind == ComponentKind::Archive && target == ".") {
            return Err(ManifestError::UnsafeTarget(target));
        }
        let Ok(packed_sha256) = Sha256Digest::from_hex(&packed_sha) else {
            return Err(ManifestError::BadPackedSha256 { id });
        };
        // Not text (or empty) = absent, as in the C++.
        let sha256 = match item.get("sha256").string().unwrap_or("") {
            "" => None,
            text => match Sha256Digest::from_hex(text) {
                Ok(d) => Some(d),
                Err(_) => return Err(ManifestError::BadSha256 { id }),
            },
        };
        if m.find(&id).is_some() {
            return Err(ManifestError::DuplicateComponent(id));
        }
        m.components.push(Component {
            url: resolve_url(url, &link),
            size: item.get("size").uint().unwrap_or(0),
            version: item.string_or("version", &m.version),
            optional: item.get("optional").boolean().unwrap_or(false),
            id,
            kind,
            target,
            packed_size,
            packed_sha256,
            sha256,
        });
    }
    if m.components.is_empty() {
        return Err(ManifestError::NoComponents);
    }

    // WSA-Rust Setup: an entry that is not complete is left out, the release itself stays usable.
    let app = root.get("app");
    if app.is_object() {
        let version = app.string_or("version", "");
        let link = app.string_or("url", "");
        let size = app.get("size").uint().unwrap_or(0);
        let sha256 = Sha256Digest::from_hex(app.get("sha256").string().unwrap_or(""));
        let minimum = app.string_or("minimum", "");
        if let Ok(sha256) = sha256
            && !version.is_empty()
            && !link.is_empty()
            && size != 0
        {
            m.app = Some(AppRelease {
                version,
                url: resolve_url(url, &link),
                size,
                sha256,
                minimum: (!minimum.is_empty()).then_some(minimum),
            });
        }
    }

    // KernelSU-Next: a tag such as "v3.4.2" (it becomes part of a GitHub URL) and its version code.
    let ksu = root.get("kernelsu");
    if ksu.is_object() {
        let tag = ksu.string_or("tag", "");
        // C++ truncated the version to 32 bits (a multiple of 2^32 became 0 and was refused);
        // here a version above u32::MAX is refused.
        let version = ksu
            .get("version")
            .uint()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let tag_ok = tag.len() > 1
            && tag.len() < 32
            && tag.starts_with('v')
            && tag[1..].bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if tag_ok && version != 0 {
            m.kernelsu = Some(KernelSuRelease { tag, version });
        }
    }
    Ok(m)
}
