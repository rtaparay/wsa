// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Which names reach the file system, and the paths made of them.
//!
//! The C++ host has no rules of its own here: it hands the files to Windows' Plan9 server
//! (`vp9fs.dll`), and the only name checks in the C++ are those of the WSFD share list
//! ([`crate::control`]). This server checks every name Android sends before the [`FileSystem`]
//! sees it, so a Windows implementation can join the components with `\` as they are:
//!
//! - empty, `.` and `..` are no names (a walk handles `.` and `..` itself, clamped at the
//!   share's root);
//! - `/`, `\`, NUL, the control characters 1-31 and `< > : " | ? *` are refused (`:` would also
//!   open an NTFS alternate data stream);
//! - a trailing `.` or space is refused (Windows drops them, so `a.` would be `a`);
//! - the DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9`, the
//!   superscript `COM¹`.. forms, `CONIN$`, `CONOUT$`) are refused with or without an extension;
//! - a name is at most [`MAX_NAME_BYTES`] bytes, a path at most [`MAX_PATH_BYTES`].
//!
//! Refused names answer `EINVAL` when Android creates or renames, `ENOENT` when it looks one up
//! (no such file can exist), `ENAMETOOLONG` when too long.
//!
//! [`FileSystem`]: crate::fs::FileSystem

use crate::errno::Errno;
use std::fmt;

/// The longest name (bytes, UTF-8), as Android's `NAME_MAX`.
pub const MAX_NAME_BYTES: usize = 255;
/// The longest path below a share's root (bytes, separators counted).
pub const MAX_PATH_BYTES: usize = 4096;

const RESERVED_CHARS: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*'];
const DEVICES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

fn is_device(name: &str) -> bool {
    // The part before the first dot, without trailing spaces, as Windows reads device names.
    let base = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = base.to_ascii_uppercase();
    if DEVICES.contains(&upper.as_str()) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(c), None) = (chars.next(), chars.next())
                && (c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
            {
                return true;
            }
        }
    }
    false
}

/// Checks one name for creation (see the module's rules).
pub fn check_name(name: &str) -> Result<(), Errno> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(Errno::EINVAL);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(Errno::ENAMETOOLONG);
    }
    if name.chars().any(|c| (c as u32) < 0x20 || RESERVED_CHARS.contains(&c)) {
        return Err(Errno::EINVAL);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(Errno::EINVAL);
    }
    if is_device(name) {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

/// Checks a name looked up by a walk: as [`check_name`], but a name that cannot exist is
/// `ENOENT`.
pub fn check_lookup(name: &str) -> Result<(), Errno> {
    check_name(name).map_err(|e| if e == Errno::EINVAL { Errno::ENOENT } else { e })
}

/// A path below a share's root: checked names, never `.` or `..`. The root is the empty path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelPath(Vec<String>);

impl RelPath {
    /// The share's root.
    #[must_use]
    pub fn root() -> Self {
        Self(Vec::new())
    }

    /// A path from names, each checked with [`check_name`] and the whole with
    /// [`MAX_PATH_BYTES`].
    pub fn from_names<I, S>(names: I) -> Result<Self, Errno>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut path = Self::root();
        for name in names {
            path = path.join(&name.into())?;
        }
        Ok(path)
    }

    /// A path from `a/b/c` (for tests and logs); empty for the root.
    pub fn parse(text: &str) -> Result<Self, Errno> {
        if text.is_empty() {
            return Ok(Self::root());
        }
        Self::from_names(text.split('/'))
    }

    /// True for the share's root.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The names from the root down.
    #[must_use]
    pub fn components(&self) -> &[String] {
        &self.0
    }

    /// The last name; `None` for the root.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// The parent; the root's parent is the root.
    #[must_use]
    pub fn parent(&self) -> Self {
        let mut parent = self.0.clone();
        parent.pop();
        Self(parent)
    }

    /// This path with `name` below it (checked).
    pub fn join(&self, name: &str) -> Result<Self, Errno> {
        check_name(name)?;
        let bytes: usize = self.0.iter().map(|c| c.len() + 1).sum::<usize>() + name.len();
        if bytes > MAX_PATH_BYTES {
            return Err(Errno::ENAMETOOLONG);
        }
        let mut path = self.0.clone();
        path.push(name.to_owned());
        Ok(Self(path))
    }

    /// True when `self` is `prefix` or below it.
    #[must_use]
    pub fn starts_with(&self, prefix: &Self) -> bool {
        self.0.starts_with(&prefix.0)
    }

    /// `self` with its leading `from` replaced by `to` (when it starts with `from`).
    #[must_use]
    pub fn rebase(&self, from: &Self, to: &Self) -> Option<Self> {
        if !self.starts_with(from) {
            return None;
        }
        let mut path = to.0.clone();
        path.extend_from_slice(&self.0[from.0.len()..]);
        Some(Self(path))
    }

    /// The path with `separator` between the names (`\` for Windows).
    #[must_use]
    pub fn joined(&self, separator: &str) -> String {
        self.0.join(separator)
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.joined("/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in [
            "a",
            "file.txt",
            ".hidden",
            "...a",
            "con1",
            "COM10",
            "LPT",
            "Console.txt",
            "ñandú",
            "a b",
            "x..y",
        ] {
            assert_eq!(check_name(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "a\0b",
            "a:b",
            "a*",
            "a?",
            "a\"",
            "a<",
            "a>",
            "a|",
            "\u{1}",
            "\t",
            "a.",
            "a ",
            "...",
            "CON",
            "con",
            "Con.txt",
            "NUL.tar.gz",
            "nul ",
            "COM1",
            "com9.log",
            "LPT0",
            "COM¹",
            "lpt³.x",
            "AUX",
            "PRN",
            "CONIN$",
            "conout$.x",
            "CON .txt",
        ] {
            assert_eq!(check_name(bad), Err(Errno::EINVAL), "{bad:?}");
        }
        assert_eq!(check_name(&"a".repeat(255)), Ok(()));
        assert_eq!(check_name(&"a".repeat(256)), Err(Errno::ENAMETOOLONG));
        assert_eq!(check_lookup("CON"), Err(Errno::ENOENT));
        assert_eq!(check_lookup(&"a".repeat(256)), Err(Errno::ENAMETOOLONG));
    }

    #[test]
    fn paths() {
        let p = RelPath::parse("a/b/c").unwrap();
        assert_eq!(p.to_string(), "a/b/c");
        assert_eq!(p.joined("\\"), "a\\b\\c");
        assert_eq!(p.parent().to_string(), "a/b");
        assert_eq!(RelPath::root().parent(), RelPath::root());
        assert!(RelPath::parse("a/../b").is_err());
        assert!(RelPath::parse("a//b").is_err());
        let from = RelPath::parse("a").unwrap();
        let to = RelPath::parse("z/y").unwrap();
        assert_eq!(p.rebase(&from, &to).unwrap().to_string(), "z/y/b/c");
        assert_eq!(RelPath::parse("ab").unwrap().rebase(&from, &to), None);
        let deep = RelPath::from_names(std::iter::repeat_n("x".repeat(200), 20)).unwrap();
        assert_eq!(deep.join(&"y".repeat(200)), Err(Errno::ENAMETOOLONG));
    }
}
