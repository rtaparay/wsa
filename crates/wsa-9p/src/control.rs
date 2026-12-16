// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The control side of Windows folders in Android: what the host and `wsa-folders` say over
//! vsock port [`FOLDERS_PORT`] (`android/device/wsa/wsa_x86_64/folders/protocol.h`), and how
//! the host names and numbers its shares (`legacy/src/host/Folders.cpp`). The files themselves
//! travel over 9P2000.L on [`PLAN9_PORT`], one connection per share.
//!
//! Every message starts with a magic (`u32`, little-endian):
//! - host -> Android, [`LIST_MAGIC`]: every share wanted now. A `u32` count, then per share its
//!   name in the 9P server (the `aname`) and its folder's name under `/sdcard/PC`, each a `u16`
//!   length and the bytes;
//! - Android -> host, [`RESULT_MAGIC`]: one per share it tried to mount, the folder's name
//!   (`u16` length, UTF-8) and an `i32`: 0, or the errno of the failure.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

/// `"WSFD"`: `wsa-folders` in Android.
pub const FOLDERS_PORT: u32 = 0x5753_4644;
/// `"WSP9"`: the 9P server for WSA's VM.
pub const PLAN9_PORT: u32 = 0x5753_5039;
/// `'F','L','D','S'`.
pub const LIST_MAGIC: u32 = 0x5344_4C46;
/// `'F','R','E','S'`.
pub const RESULT_MAGIC: u32 = 0x5345_5246;
/// The most shares in a list (the host sends the first 64).
pub const MAX_SHARES: usize = 64;
/// The longest name Android takes in a list (bytes).
pub const MAX_NAME_BYTES: usize = 1024;
/// The longest folder name the host makes (bytes, UTF-8), and the most Android takes.
pub const MAX_FOLDER_BYTES: usize = 255;
/// The most UTF-16 units of a folder name the host makes from a Windows path.
pub const MAX_FOLDER_CHARS: usize = 80;

/// A control message that is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlError {
    /// Another magic than the one expected.
    UnknownMagic(u32),
    /// More shares than [`MAX_SHARES`].
    TooManyShares(u32),
    /// A name of 0 or more than [`MAX_NAME_BYTES`] bytes.
    BadLength(u16),
    /// A share or folder name the guest refuses ([`valid_share`], [`valid_folder`]).
    InvalidName,
    /// A name too long for its `u16` length.
    TooLong,
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownMagic(m) => write!(f, "unknown message 0x{m:08x}"),
            Self::TooManyShares(n) => write!(f, "{n} shares in one list"),
            Self::BadLength(n) => write!(f, "name of {n} bytes"),
            Self::InvalidName => f.write_str("invalid share in the list"),
            Self::TooLong => f.write_str("name longer than 65535 bytes"),
        }
    }
}

impl std::error::Error for ControlError {}

/// One share of a list: its name in the 9P server and its folder under `/sdcard/PC`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedShare {
    /// The `aname` (`wsa1`, `wsa2`, ...).
    pub share: String,
    /// The folder's name (`C`, `Photos`, ...).
    pub folder: String,
}

/// The guest's `ValidShare`: letters, digits, `-`, `_`, `.`; not empty.
#[must_use]
pub fn valid_share(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.')
}

/// The guest's `ValidFolder`: not empty, at most 255 bytes, not starting with `.`, no `/`, no
/// NUL.
#[must_use]
pub fn valid_folder(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_FOLDER_BYTES
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\0')
}

fn append_text(out: &mut Vec<u8>, text: &str) -> Result<(), ControlError> {
    let len = u16::try_from(text.len()).map_err(|_| ControlError::TooLong)?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

/// The host's list message.
pub fn encode_list(shares: &[ListedShare]) -> Result<Vec<u8>, ControlError> {
    let mut out = Vec::new();
    out.extend_from_slice(&LIST_MAGIC.to_le_bytes());
    let count = u32::try_from(shares.len()).map_err(|_| ControlError::TooLong)?;
    out.extend_from_slice(&count.to_le_bytes());
    for s in shares {
        append_text(&mut out, &s.share)?;
        append_text(&mut out, &s.folder)?;
    }
    Ok(out)
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(bytes)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// The shares of a list as `wsa-folders` keeps them: folder name -> share name.
pub type WantedShares = BTreeMap<String, String>;

/// A list as `wsa-folders` reads it from the start of `buf`: `Ok(None)` until it is all there,
/// then the wanted shares keyed by folder (a folder listed twice keeps its last share) and the
/// bytes it took. Any error ends the connection, as in the guest.
pub fn decode_list(buf: &[u8]) -> Result<Option<(WantedShares, usize)>, ControlError> {
    let mut c = Cursor { data: buf, at: 0 };
    let (Some(magic), Some(count)) = (c.u32(), c.u32()) else {
        return Ok(None);
    };
    if magic != LIST_MAGIC {
        return Err(ControlError::UnknownMagic(magic));
    }
    if count as usize > MAX_SHARES {
        return Err(ControlError::TooManyShares(count));
    }
    let mut wanted = BTreeMap::new();
    let text = |c: &mut Cursor<'_>| -> Result<Option<String>, ControlError> {
        let Some(len) = c.u16() else { return Ok(None) };
        if len == 0 || usize::from(len) > MAX_NAME_BYTES {
            return Err(ControlError::BadLength(len));
        }
        let Some(bytes) = c.take(usize::from(len)) else {
            return Ok(None);
        };
        // The guest keeps bytes; names that are not UTF-8 cannot be valid shares, and folder
        // names come from the host's UTF-8.
        Ok(Some(
            String::from_utf8(bytes.to_vec()).map_err(|_| ControlError::InvalidName)?,
        ))
    };
    for _ in 0..count {
        let Some(share) = text(&mut c)? else { return Ok(None) };
        let Some(folder) = text(&mut c)? else { return Ok(None) };
        if !valid_share(&share) || !valid_folder(&folder) {
            return Err(ControlError::InvalidName);
        }
        wanted.insert(folder, share);
    }
    Ok(Some((wanted, c.at)))
}

/// Android's answer for one share: the folder and 0 or an errno.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountResult {
    /// The folder's name (as sent; not checked by the host).
    pub folder: String,
    /// 0, or the errno of the failure.
    pub error: i32,
}

/// The guest's result message. Folder names longer than 65535 bytes are an error.
pub fn encode_result(folder: &str, error: i32) -> Result<Vec<u8>, ControlError> {
    let mut out = Vec::new();
    out.extend_from_slice(&RESULT_MAGIC.to_le_bytes());
    append_text(&mut out, folder)?;
    out.extend_from_slice(&error.to_le_bytes());
    Ok(out)
}

/// A result as the host reads it from the start of `buf`: `Ok(None)` until it is all there,
/// then the result and the bytes it took. Folder bytes that are not UTF-8 are replaced (the host
/// only logs them).
pub fn decode_result(buf: &[u8]) -> Result<Option<(MountResult, usize)>, ControlError> {
    let mut c = Cursor { data: buf, at: 0 };
    let Some(magic) = c.u32() else { return Ok(None) };
    if magic != RESULT_MAGIC {
        return Err(ControlError::UnknownMagic(magic));
    }
    let Some(len) = c.u16() else { return Ok(None) };
    let Some(folder) = c.take(usize::from(len)) else {
        return Ok(None);
    };
    let Some(error) = c.take(4) else { return Ok(None) };
    let result = MountResult {
        folder: String::from_utf8_lossy(folder).into_owned(),
        error: i32::from_le_bytes([error[0], error[1], error[2], error[3]]),
    };
    Ok(Some((result, c.at)))
}

// ---- The host's shares ----

/// One share the settings ask for: its folder's name in `/sdcard/PC` and the Windows path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsShare {
    /// The folder's name.
    pub name: String,
    /// The Windows path (`C:\`, `D:\Photos`).
    pub path: String,
}

/// Windows compares these names and paths without case (`_wcsicmp`); this folds with Unicode
/// lowercase, which agrees for every name a person types.
fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn same_text(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// The root name of a Windows path, as `std::filesystem::path::root_name`: `E:` or
/// `\\server`; empty when it has none.
fn root_name(path: &str) -> &str {
    let chars: Vec<char> = path.chars().take(3).collect();
    if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        return &path[..2];
    }
    if chars.len() >= 3 && is_separator(chars[0]) && is_separator(chars[1]) && !is_separator(chars[2]) {
        let end = path[2..].find(is_separator).map_or(path.len(), |i| i + 2);
        return &path[..end];
    }
    ""
}

/// A folder's name in `/sdcard/PC` (`FolderName` of the C++): the Windows path's own name (`E`
/// for a drive's root), without `:`, without leading dots (hidden in Android) or spaces, at most
/// [`MAX_FOLDER_CHARS`] UTF-16 units and [`MAX_FOLDER_BYTES`] UTF-8 bytes; `Folder` when nothing
/// is left.
#[must_use]
pub fn folder_name(path: &str) -> String {
    let mut trimmed = path;
    while trimmed.encode_utf16().count() > 3 && trimmed.ends_with(is_separator) {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let root = root_name(trimmed);
    let rest = &trimmed[root.len()..];
    let file = rest.rfind(is_separator).map_or(rest, |i| &rest[i + 1..]);
    let name = if file.is_empty() { root } else { file };
    let name: String = name.chars().filter(|&c| c != ':').collect();
    let name = name.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    // Cut at MAX_FOLDER_CHARS UTF-16 units (never inside a surrogate pair), then to the bytes.
    let mut out = String::new();
    let mut units = 0;
    for c in name.chars() {
        units += c.len_utf16();
        if units > MAX_FOLDER_CHARS {
            break;
        }
        out.push(c);
    }
    while out.len() > MAX_FOLDER_BYTES {
        out.pop();
    }
    if out.is_empty() { "Folder".to_owned() } else { out }
}

/// What the settings share now (`WindowsShares` of the C++): the fixed drives `drives` (letters,
/// with "Windows drives" on), then the folders added, each with a name of its own (`Photos`,
/// `Photos (2)`); a folder that is already shared (a drive's root, or added twice) is left out.
#[must_use]
pub fn windows_shares(drives: &[char], folders: &[String]) -> Vec<WindowsShare> {
    let mut shares: Vec<WindowsShare> = drives
        .iter()
        .map(|&d| WindowsShare {
            name: d.to_string(),
            path: format!("{d}:\\"),
        })
        .collect();
    for path in folders {
        if shares.iter().any(|s| same_text(&s.path, path)) {
            continue;
        }
        let base = folder_name(path);
        let mut name = base.clone();
        let mut n = 2;
        while shares.iter().any(|s| same_text(&s.name, &name)) {
            name = format!("{base} ({n})");
            n += 1;
        }
        shares.push(WindowsShare {
            name,
            path: path.clone(),
        });
    }
    shares
}

#[derive(Debug, Clone)]
struct Served {
    path: String,
    share: String,  // its name in the 9P server
    folder: String, // its name in /sdcard/PC
}

/// What [`ShareTable::update`] asks of the host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableUpdate {
    /// The list to send Android, when it differs from the last one sent.
    pub list: Option<Vec<u8>>,
    /// Shares to take out of the 9P server once the list is sent (Android has unmounted them).
    pub removed: Vec<String>,
    /// Shares the settings asked for beyond [`MAX_SHARES`] (left out).
    pub dropped: usize,
}

/// The shares of one WSFD session (the loop of `Session` in the C++): Windows paths served
/// under names `wsa1`, `wsa2`, ... that are never reused in the session.
#[derive(Debug, Clone)]
pub struct ShareTable {
    served: Vec<Served>, // ordered by path, without case
    next: u32,
    sent: Option<Vec<u8>>,
}

impl Default for ShareTable {
    fn default() -> Self {
        Self::new()
    }
}

fn path_order(a: &str, b: &str) -> Ordering {
    fold(a).cmp(&fold(b))
}

impl ShareTable {
    /// A session that serves nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            served: Vec::new(),
            next: 1,
            sent: None,
        }
    }

    /// The settings want `wanted`: shares no longer wanted are dropped, new ones added with
    /// `add(share name, Windows path)` (false: it could not be shared, it is left out and its
    /// number is not given again), and the list for Android is made.
    pub fn update(&mut self, wanted: &[WindowsShare], mut add: impl FnMut(&str, &str) -> bool) -> TableUpdate {
        let dropped = wanted.len().saturating_sub(MAX_SHARES);
        let wanted = &wanted[..wanted.len().min(MAX_SHARES)];
        let mut removed = Vec::new();
        self.served.retain(|s| {
            let keep = wanted.iter().any(|w| same_text(&w.path, &s.path));
            if !keep {
                removed.push(s.share.clone());
            }
            keep
        });
        for w in wanted {
            if let Some(s) = self.served.iter_mut().find(|s| same_text(&s.path, &w.path)) {
                s.folder.clone_from(&w.name); // another share took or left its name
                continue;
            }
            let share = format!("wsa{}", self.next);
            self.next += 1;
            if !add(&share, &w.path) {
                continue;
            }
            let at = self
                .served
                .partition_point(|s| path_order(&s.path, &w.path) == Ordering::Less);
            self.served.insert(
                at,
                Served {
                    path: w.path.clone(),
                    share,
                    folder: w.name.clone(),
                },
            );
        }
        let listed: Vec<ListedShare> = self
            .served
            .iter()
            .map(|s| ListedShare {
                share: s.share.clone(),
                folder: s.folder.clone(),
            })
            .collect();
        // Names the host makes always fit their u16 lengths.
        let list = encode_list(&listed).unwrap_or_default();
        let list = if self.sent.as_ref() == Some(&list) {
            None
        } else {
            self.sent = Some(list.clone());
            Some(list)
        };
        TableUpdate { list, removed, dropped }
    }

    /// The shares served now, in list order.
    #[must_use]
    pub fn served(&self) -> Vec<ListedShare> {
        self.served
            .iter()
            .map(|s| ListedShare {
                share: s.share.clone(),
                folder: s.folder.clone(),
            })
            .collect()
    }
}
