// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Files and folders as `cp`, `cp -a`, `mv`, `rm -rf` and `rsync -rl --checksum --delete` leave them.

use crate::error::{At, Result, fail};
use std::ffi::OsString;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The permission bits; what a new file gets on a system without them.
fn mode(metadata: &Metadata) -> u32 {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o7777;
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0o644
    }
}

fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).at(path)?;
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

fn symlink(target: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link).at(link);
    #[cfg(not(unix))]
    Err(fail(format!(
        "{}: a link to {} needs Linux",
        link.display(),
        target.display()
    )))
}

/// `[[ -x file ]]`.
pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (cfg!(not(unix)) || mode(&m) & 0o111 != 0))
}

/// `mkdir -p`.
pub fn make_dirs(path: &Path) -> Result<()> {
    fs::create_dir_all(path).at(path)
}

/// `rm -rf`.
pub fn remove(path: &Path) -> Result<()> {
    let done = match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match done {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done.at(path),
    }
}

/// The names in a folder, sorted (a shell pattern leaves the hidden ones out: so does this).
pub fn names(folder: &Path) -> Result<Vec<OsString>> {
    let mut names = all_names(folder)?;
    names.retain(|name| !name.as_encoded_bytes().starts_with(b"."));
    Ok(names)
}

fn all_names(folder: &Path) -> Result<Vec<OsString>> {
    let mut names = fs::read_dir(folder)
        .and_then(|entries| entries.map(|e| Ok(e?.file_name())).collect::<io::Result<Vec<_>>>())
        .at(folder)?;
    names.sort();
    Ok(names)
}

/// The paths `folder/<prefix>*<suffix>`, sorted; none when there is no such folder.
pub fn matching(folder: &Path, prefix: &str, suffix: &str) -> Result<Vec<PathBuf>> {
    if !folder.is_dir() {
        return Ok(Vec::new());
    }
    let fits = |name: &[u8]| {
        name.len() >= prefix.len() + suffix.len()
            && name.starts_with(prefix.as_bytes())
            && name.ends_with(suffix.as_bytes())
    };
    Ok(names(folder)?
        .into_iter()
        .filter(|name| fits(name.as_encoded_bytes()))
        .map(|name| folder.join(name))
        .collect())
}

/// Every regular file under `folder`, sorted (`find -type f`: links are neither followed nor listed).
pub fn regular_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        for name in all_names(&folder)? {
            let path = folder.join(name);
            let kind = fs::symlink_metadata(&path).at(&path)?;
            if kind.is_dir() {
                left.push(path);
            } else if kind.is_file() {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Opens a file for writing as `cp` does: one that exists keeps its permissions, a new one gets
/// `mode` without what the umask takes.
fn create(path: &Path, mode: u32) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode & 0o777);
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path).at(path)
}

/// `cp from to`.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    let mut input = File::open(from).at(from)?;
    let mut out = create(to, mode(&input.metadata().at(from)?))?;
    // One copy names both files: the message must not blame the wrong one.
    crate::hash::copy(&mut input, &mut out)
        .map(drop)
        .map_err(|e| fail(format!("{} to {}: {e}", from.display(), to.display())))
}

/// `cp -a from to` without the owner: a folder with everything in it, links as links, the same
/// permissions. `times` keeps the files' times too.
pub fn copy_tree(from: &Path, to: &Path, times: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(from).at(from)?;
    if metadata.is_symlink() {
        return symlink(&fs::read_link(from).at(from)?, to);
    }
    if metadata.is_dir() {
        fs::create_dir(to).at(to)?;
        for name in all_names(from)? {
            copy_tree(&from.join(&name), &to.join(&name), times)?;
        }
    } else if metadata.is_file() {
        copy(from, to)?;
        if times {
            let modified = metadata.modified().at(from)?;
            let file = OpenOptions::new().write(true).open(to).at(to)?;
            file.set_times(FileTimes::new().set_modified(modified)).at(to)?;
        }
    } else {
        return Err(fail(format!("{}: neither a file, a folder nor a link", from.display())));
    }
    set_mode(to, mode(&metadata))
}

/// `mv from to`, also to another disk.
pub fn move_tree(from: &Path, to: &Path) -> Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_tree(from, to, true)?;
    remove(from)
}

/// A file of an unpacked image, checked to be in it: a link in a downloaded image must not bring a
/// file of this machine in.
pub fn inside(root: &Path, path: &Path) -> Result<PathBuf> {
    let root = fs::canonicalize(root).at(root)?;
    let real = fs::canonicalize(path).at(path)?;
    if !real.starts_with(&root) {
        return Err(fail(format!("{}: a link out of {}", path.display(), root.display())));
    }
    Ok(real)
}

fn same_content(a: &Path, b: &Path) -> Result<bool> {
    let (mut x, mut y) = (File::open(a).at(a)?, File::open(b).at(b)?);
    if x.metadata().at(a)?.len() != y.metadata().at(b)?.len() {
        return Ok(false);
    }
    let (mut p, mut q) = (Vec::new(), Vec::new());
    loop {
        p.clear();
        q.clear();
        let n = (&mut x).take(1 << 20).read_to_end(&mut p).at(a)?;
        (&mut y).take(1 << 20).read_to_end(&mut q).at(b)?;
        if p != q {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// `rsync -rl --checksum --delete from/ to/`: `to` becomes the same as `from`, and a file that has the
/// same content already is not touched, so it keeps its time.
pub fn synchronise(from: &Path, to: &Path) -> Result<()> {
    make_dirs(to)?;
    let wanted = all_names(from)?;
    for name in all_names(to)? {
        if wanted.binary_search(&name).is_err() {
            remove(&to.join(name))?;
        }
    }
    for name in wanted {
        let (source, target) = (from.join(&name), to.join(&name));
        let old = fs::symlink_metadata(&target).ok();
        if fs::symlink_metadata(&source).at(&source)?.is_dir() {
            if old.is_some_and(|m| !m.is_dir()) {
                remove(&target)?;
            }
            synchronise(&source, &target)?;
            continue;
        }
        let permissions = match old {
            Some(m) if m.is_file() => {
                if same_content(&source, &target)? {
                    continue;
                }
                Some(mode(&m))
            }
            Some(_) => {
                remove(&target)?;
                None
            }
            None => None,
        };
        // Under another name first: never half a file under the real one.
        let mut part = OsString::from(".");
        part.push(&name);
        part.push(".part");
        let part = to.join(part);
        remove(&part)?;
        copy(&source, &part)?;
        if let Some(permissions) = permissions {
            set_mode(&part, permissions)?;
        }
        fs::rename(&part, &target).at(&target)?;
    }
    Ok(())
}

/// Writes a text file.
pub fn write(path: &Path, text: &str) -> Result<()> {
    create(path, 0o666)?.write_all(text.as_bytes()).at(path)
}

/// `$(cat file 2>/dev/null)`.
pub fn read_mark(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    text.trim_end_matches('\n').to_owned()
}

/// Removes a folder when it goes out of scope, whatever happened.
#[derive(Debug)]
pub struct Temporary(pub PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = remove(&self.0);
    }
}
