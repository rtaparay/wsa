// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Files as the shell's tools handle them (`cp`, `cmp -s`, `mktemp -d`, `rm -rf`, `strings`), and where
//! this repository is.

use crate::error::{At, Result, fail};
use crate::hash;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The root of this repository: from cargo (`cargo xtask`), from the current folder, or where this
/// program was built.
pub fn repository() -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR") {
        candidates.extend(Path::new(&manifest).ancestors().nth(2).map(Path::to_owned));
    }
    if let Ok(folder) = std::env::current_dir() {
        candidates.extend(folder.ancestors().map(Path::to_owned));
    }
    candidates.extend(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .map(Path::to_owned),
    );
    candidates
        .into_iter()
        .find(|c| c.join("crates/xtask").is_dir() && c.join("android/device/wsa").is_dir())
        .ok_or_else(|| fail("the WSA-Rust repository was not found: run this from inside it"))
}

pub fn make_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).at(path)
}

pub fn make_parent(path: &Path) -> Result<()> {
    path.parent().map_or(Ok(()), make_dir)
}

/// `cp`: a new file gets the permissions of `from` (and the umask), an existing one keeps its own.
/// `fs::copy` would set them in both cases.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    let mut input = File::open(from).at(from)?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(input.metadata().at(from)?.permissions().mode() & 0o777);
    }
    let mut out = options.open(to).at(to)?;
    hash::copy(&mut input, &mut out).at(to)?;
    Ok(())
}

/// `chmod`; nothing on Windows.
pub fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).at(path)?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// `cmp -s`: whether both can be read and have the same bytes.
pub fn same(a: &Path, b: &Path) -> bool {
    let size = |path: &Path| fs::metadata(path).map(|m| m.len()).ok();
    size(a).is_some() && size(a) == size(b) && matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// `rm -rf`: a link is removed, not what it leads to.
pub fn remove(path: &Path) -> Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other.at(path),
    }
}

/// `sha256sum <names>` in `folder`.
pub fn sha256sum(folder: &Path, names: &[&str]) -> Result<String> {
    names
        .iter()
        .map(|name| Ok(format!("{}  {name}\n", hash::file(&folder.join(name))?.1)))
        .collect()
}

/// The `vermagic=` values of a kernel module, one per line (`strings | sed -n 's/^vermagic=//p'`).
pub fn vermagic(module: &Path) -> Result<String> {
    let data = fs::read(module).at(module)?;
    let values: Vec<_> = data
        .split(|b| !matches!(b, b'\t' | b' '..=b'~'))
        .filter_map(|text| text.strip_prefix(b"vermagic="))
        .map(String::from_utf8_lossy)
        .collect();
    Ok(values.join("\n"))
}

/// A folder of its own under the system's temporary one (`mktemp -d`), removed with it.
#[derive(Debug)]
pub struct Temporary(PathBuf);

impl Temporary {
    pub fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let name = format!("wsa-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(name);
            match private(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                other => return other.at(&path).map(|()| Self(path)),
            }
        }
    }
}

#[cfg(unix)]
fn private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn private(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

impl std::ops::Deref for Temporary {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
