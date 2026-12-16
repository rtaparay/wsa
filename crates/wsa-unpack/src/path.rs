// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Checked relative paths: the only kind of path this crate hands to a [`Sink`](crate::Sink).

use crate::error::UnpackError;
use std::fmt;
use std::path::{Path, PathBuf};
use wsa_manifest::paths::{FORBIDDEN_CHARS, reserved_name, safe_target};

/// A path relative to a folder, as checked elements: each one non-empty, not `.` or `..`, free
/// of separators, `:`, `*?"<>|` and control characters, and not a name Windows reserves. Joined
/// under a root it cannot leave it. The empty path is the root itself.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct SafeRelPath {
    parts: Vec<String>,
}

impl SafeRelPath {
    /// The root itself.
    pub fn root() -> Self {
        Self::default()
    }

    /// A tar entry's name, by the C++ `SafePath` rules (`legacy/src/install/Unpack.cpp`): `/` and
    /// `\` both separate; empty and `.` elements are dropped, so a leading separator makes no
    /// absolute path (`/etc/x` and `\\server\share\x` stay inside, as `etc/x` and
    /// `server/share/x`); `..`, `:` (drive letters, `\\?\`, streams), `*?"<>|`, controls and
    /// reserved names (`CON`, `nul.txt`, `COM1`, `name.`, `name `) are refused. A name that is not
    /// UTF-8 is refused too (C++: replaced by U+FFFD).
    pub fn from_tar_name(name: &[u8]) -> Result<Self, UnpackError> {
        let unsafe_path = || UnpackError::TarUnsafePath(String::from_utf8_lossy(name).into_owned());
        let text = std::str::from_utf8(name).map_err(|_| unsafe_path())?;
        let mut parts = Vec::new();
        for part in text.split(['/', '\\']) {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".."
                || part.contains(':')
                || part.contains(FORBIDDEN_CHARS)
                || reserved_name(part)
                || part.chars().any(|c| u32::from(c) < 0x20)
            {
                return Err(unsafe_path());
            }
            parts.push(part.to_owned());
        }
        Ok(Self { parts })
    }

    /// A manifest component target (already checked by the manifest): [`safe_target`], or `"."`
    /// for the install folder. `None` for anything else.
    pub fn from_target(target: &str) -> Option<Self> {
        if target == "." {
            return Some(Self::root());
        }
        if !safe_target(target) || target.chars().any(|c| u32::from(c) < 0x20) {
            return None;
        }
        Some(Self {
            parts: target.split(['/', '\\']).map(str::to_owned).collect(),
        })
    }

    pub fn is_root(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn parts(&self) -> &[String] {
        &self.parts
    }

    /// The first element (what a removal of the folder's entries deletes); `None` for the root.
    pub fn first(&self) -> Option<&str> {
        self.parts.first().map(String::as_str)
    }

    /// `self` followed by `other`.
    pub fn join(&self, other: &SafeRelPath) -> SafeRelPath {
        Self {
            parts: self.parts.iter().chain(&other.parts).cloned().collect(),
        }
    }

    /// The same path with `.new` appended to its last element (the root stays the root).
    pub fn staged(&self) -> SafeRelPath {
        let mut parts = self.parts.clone();
        if let Some(last) = parts.last_mut() {
            last.push_str(".new");
        }
        Self { parts }
    }

    /// The parent folder (the root for a single element and for the root).
    pub fn parent(&self) -> SafeRelPath {
        Self {
            parts: self.parts[..self.parts.len().saturating_sub(1)].to_vec(),
        }
    }

    /// Under `root`, with the platform's separators.
    pub fn under(&self, root: &Path) -> PathBuf {
        let mut path = root.to_path_buf();
        path.extend(&self.parts);
        path
    }

    /// Key for comparisons the way Windows compares names (without case).
    pub(crate) fn fold_key(&self) -> String {
        self.parts
            .iter()
            .map(|p| p.to_lowercase())
            .collect::<Vec<_>>()
            .join("/")
    }
}

impl fmt::Display for SafeRelPath {
    /// `/`-separated; `.` for the root.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.parts.is_empty() {
            f.write_str(".")
        } else {
            f.write_str(&self.parts.join("/"))
        }
    }
}

impl fmt::Debug for SafeRelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SafeRelPath({self})")
    }
}
