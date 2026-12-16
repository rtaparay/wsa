// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The app's folders: `DefaultFolder`, `HostFolder` and `AdminOnlyFolder` of
//! `legacy/src/core/Install.{h,cpp}`, `Bt::LogFolder` (`legacy/src/bluetooth/Log.cpp`), and the
//! known folders the installer and the removal use.
use crate::config::{INSTALL_FOLDER, LOCAL_DATA_FOLDER, PACKAGE_FAMILY};
use crate::sys;
use std::path::{Path, PathBuf};

/// `%ProgramFiles%` (falls back to `C:\Program Files`, as the C++).
#[must_use]
pub fn program_files() -> PathBuf {
    sys::known_folder(&sys::FOLDERID_ProgramFiles, 0).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// `%ProgramFiles%\WSA` (C++ `DefaultFolder`: `%ProgramFiles%\WSA-Next`).
#[must_use]
pub fn default_folder() -> PathBuf {
    program_files().join(INSTALL_FOLDER)
}

/// Where the background host's executable is installed: always the default folder (only
/// administrators may change it), whatever folder Android is installed to.
#[must_use]
pub fn host_folder() -> PathBuf {
    default_folder()
}

/// `%LOCALAPPDATA%` (`KF_FLAG_DONT_VERIFY`, as Traces.cpp asked for it).
pub(crate) fn local_app_data() -> Option<PathBuf> {
    sys::known_folder(&sys::FOLDERID_LocalAppData, sys::KF_FLAG_DONT_VERIFY)
}

/// `%LOCALAPPDATA%\WSA-Rust`: the host's logs (`Bt::LogFolder`); `None` when Windows does not know
/// the local application data folder.
#[must_use]
pub fn log_folder() -> Option<PathBuf> {
    sys::known_folder(&sys::FOLDERID_LocalAppData, 0).map(|local| local.join(LOCAL_DATA_FOLDER))
}

/// `%LOCALAPPDATA%\Packages\<family>`: the Android data disk and WSA's state (`PackageDataFolder`).
#[must_use]
pub fn package_data_folder() -> Option<PathBuf> {
    local_app_data().map(|local| local.join("Packages").join(PACKAGE_FAMILY))
}

/// The Start menu's Programs folder of this user.
pub(crate) fn start_menu_programs() -> Option<PathBuf> {
    sys::known_folder(&sys::FOLDERID_Programs, sys::KF_FLAG_DONT_VERIFY)
}

/// `path.lexically_normal()` in lower case, without a trailing separator (for comparisons).
fn comparable(path: &Path) -> String {
    let mut text = wsa_win::release::lexically_normal(&path.to_string_lossy()).to_lowercase();
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    text
}

/// Whether `folder` lies inside `root` (not `root` itself), comparing the lexically normal paths
/// without case (the pure part of `AdminOnlyFolder`).
#[must_use]
pub fn inside(folder: &Path, root: &Path) -> bool {
    let (folder, root) = (comparable(folder), comparable(root));
    if root.is_empty() || root == "." {
        return false;
    }
    let prefix = if root.ends_with('\\') {
        root
    } else {
        format!("{root}\\")
    };
    folder.len() > prefix.len() && folder.starts_with(&prefix) && !folder[prefix.len()..].starts_with("..")
}

/// A folder in `%ProgramFiles%`, whose ACL lets only administrators change files (`AdminOnlyFolder`).
#[must_use]
pub fn admin_only_folder(folder: &Path) -> bool {
    sys::known_folder(&sys::FOLDERID_ProgramFiles, 0).is_some_and(|root| inside(folder, &root))
}

/// The same folder, compared without case after `lexically_normal` (AppsInWindows.cpp `SameFolder`).
pub(crate) fn same_folder(a: &Path, b: &Path) -> bool {
    !a.as_os_str().is_empty() && !b.as_os_str().is_empty() && comparable(a) == comparable(b)
}

/// `std::filesystem::equivalent`: both exist and are the same file or folder (volume and file ID).
pub(crate) fn equivalent(a: &Path, b: &Path) -> bool {
    match (same_file_id(a), same_file_id(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn same_file_id(path: &Path) -> Option<(u64, [u8; 16])> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_READ_ATTRIBUTES, all sharing, FILE_FLAG_BACKUP_SEMANTICS (folders too).
    let file = std::fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(7)
        .custom_flags(0x0200_0000)
        .open(path)
        .ok()?;
    sys::file_id(&file)
}

/// `std::filesystem::absolute(path).lexically_normal()` without a trailing separator (Uninstall.cpp
/// `Normalized`).
#[must_use]
pub fn normalized(folder: &Path) -> PathBuf {
    let absolute = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut text = wsa_win::release::lexically_normal(&absolute.to_string_lossy());
    if text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    PathBuf::from(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_compares_lexically_without_case() {
        let root = Path::new(r"C:\Program Files");
        assert!(inside(Path::new(r"C:\Program Files\WSA"), root));
        assert!(inside(Path::new(r"c:\program files\wsa\sub\"), root));
        assert!(inside(Path::new(r"C:\Program Files\x\..\WSA"), root));
        assert!(!inside(Path::new(r"C:\Program Files"), root));
        assert!(!inside(Path::new(r"C:\Program Files\"), root));
        assert!(!inside(Path::new(r"C:\Program Files\..\Users"), root));
        assert!(!inside(Path::new(r"C:\Program Files (x86)\WSA"), root));
        assert!(!inside(Path::new(r"D:\WSA"), root));
    }

    #[test]
    fn default_folder_is_the_new_identity() {
        let folder = default_folder();
        assert_eq!(folder.file_name().unwrap(), "WSA");
        assert_eq!(host_folder(), folder);
        assert!(admin_only_folder(&folder));
        assert!(!admin_only_folder(&std::env::temp_dir()));
    }

    #[test]
    fn normalized_drops_the_trailing_separator() {
        assert_eq!(normalized(Path::new(r"C:\a\b\")), PathBuf::from(r"C:\a\b"));
        assert_eq!(normalized(Path::new(r"C:\a\.\c\..\b")), PathBuf::from(r"C:\a\b"));
    }

    #[test]
    fn equivalent_follows_identity() {
        let dir = std::env::temp_dir();
        assert!(equivalent(&dir, &dir.join(".")));
        assert!(!equivalent(&dir, &dir.join("no-such-wsa-core-folder")));
    }
}
