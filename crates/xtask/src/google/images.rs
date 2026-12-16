// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask extract-images`: WSA's (Android 13) and the AOSP GSIs' partition images as plain
//! directory trees, with every APEX payload unpacked, so the DEX tools can work on files (port of
//! `extract_images.sh`).
//!
//! What is there already is not made again, so everything gets its name only when it is whole.

use crate::error::{At, Result, fail};
use crate::google::emulator::unzip;
use crate::google::files::{self, Temporary, make_dirs, remove};
use crate::google::run;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

fn log(text: &str) {
    eprintln!("[extract] {text}");
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// `path` with `ending` added to its name.
fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(ending);
    text.into()
}

/// `[[ -s file ]]`.
fn has_content(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() > 0)
}

pub fn command(args: &[String]) -> Result<()> {
    let args = crate::google::positional(args, 2, 2, "extract-images <inputs_dir> <work_dir>")?;
    crate::google::only_on_linux("extract-images")?;
    let (input, work) = (Path::new(args[0]), Path::new(args[1]));
    make_dirs(&work.join("img/a13"))?;
    make_dirs(&work.join("tree/a13"))?;

    // Android 13 (WSA 2407.40000.4.0)
    for partition in ["system", "system_ext", "product", "vendor"] {
        let image = work.join(format!("img/a13/{partition}.img"));
        let source = input.join(format!("wsa-2407-a13-pkg/{partition}.vhdx"));
        vhdx_to_raw(&source, &image)?;
        dump_tree(&image, &work.join(format!("tree/a13/{partition}")))?;
    }

    // Newer Android versions (AOSP GSI, system only): one aosp<N>-gsi/ directory per version
    let mut versions = vec!["a13".to_owned()];
    for folder in files::matching(input, "aosp", "-gsi")? {
        let archives = files::matching(&folder, "", ".zip")?;
        let Some(archive) = archives.first() else {
            log(&format!("{}: no .zip, left out", name(&folder)));
            continue;
        };
        let version = gsi_version(&name(&folder));
        let image = work.join(format!("img/{version}/system.img"));
        make_dirs(&work.join(format!("img/{version}")))?;
        make_dirs(&work.join(format!("tree/{version}")))?;
        if !has_content(&image) {
            log(&format!("unzip {} system.img -> {version}", name(archive)));
            unzip(archive, "system.img", &image)?;
        }
        dump_tree(&image, &work.join(format!("tree/{version}/system")))?;
        versions.push(version);
    }
    for version in versions {
        unpack_apexes(work, &version)?;
    }
    log("done");
    Ok(())
}

/// `aosp14-gsi`: `a14`.
fn gsi_version(folder: &str) -> String {
    let version = folder.strip_prefix("aosp").unwrap_or(folder);
    format!("a{}", version.strip_suffix("-gsi").unwrap_or(version))
}

fn vhdx_to_raw(source: &Path, image: &Path) -> Result<()> {
    if has_content(image) {
        return Ok(());
    }
    log(&format!("convert {} -> {}", name(source), image.display()));
    let part = with_ending(image, ".tmp");
    let mut command = Command::new("qemu-img");
    command
        .args(["convert", "-f", "vhdx", "-O", "raw"])
        .arg(source)
        .arg(&part);
    run::run(&mut command, true)?;
    fs::rename(&part, image).at(image)
}

/// The whole tree of an ext4 image, unless it is there already.
fn dump_tree(image: &Path, to: &Path) -> Result<()> {
    if to.is_dir() {
        return Ok(());
    }
    log(&format!("rdump {} -> {}", name(image), to.display()));
    dump(image, to)
}

fn dump(image: &Path, to: &Path) -> Result<()> {
    let part = with_ending(to, ".tmp");
    remove(&part)?;
    make_dirs(&part)?;
    // debugfs splits its request as a shell would: the quotes are for a path with spaces.
    let text = part.to_str().filter(|text| !text.contains('"'));
    let text = text.ok_or_else(|| fail(format!("{}: debugfs cannot take this path", part.display())))?;
    let request = format!("rdump / \"{text}\"");
    let output = run::output(Command::new("debugfs").args(["-R", &request]).arg(image))?;
    // debugfs succeeds whatever happens, and complains about every owner it may not set: an image it
    // cannot read shows in that nothing came out. Such a tree must not be taken for a finished one.
    if fs::read_dir(&part).at(&part)?.next().is_none() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said
            .lines()
            .find(|line| !line.starts_with("debugfs "))
            .unwrap_or("nothing in it");
        remove(&part)?;
        return Err(fail(format!("{}: {said}", image.display())));
    }
    fs::rename(&part, to).at(to)
}

/// APEX payloads: `<tree>/system/system/apex/*.apex|*.capex` (system-as-root layout).
fn unpack_apexes(work: &Path, version: &str) -> Result<()> {
    let tree = work.join("tree").join(version);
    let mut system = tree.join("system");
    if system.join("system").is_dir() {
        system.push("system");
    }
    let apexes = system.join("apex");
    let out = tree.join("apex");
    make_dirs(&out)?;
    let mut packages = files::matching(&apexes, "", ".apex")?;
    packages.extend(files::matching(&apexes, "", ".capex")?);
    for package in packages {
        let file = name(&package);
        let compressed = file.ends_with(".capex");
        let name = file
            .strip_suffix(if compressed { ".capex" } else { ".apex" })
            .unwrap_or(&file);
        let target = out.join(name);
        if target.is_dir() {
            continue;
        }
        let temporary = Temporary(tree.join(".apex.tmp"));
        remove(&temporary.0)?;
        make_dirs(&temporary.0)?;
        let payload = temporary.0.join("apex_payload.img");
        if compressed {
            let original = temporary.0.join("original_apex");
            unzip(&package, "original_apex", &original)?;
            unzip(&original, "apex_payload.img", &payload)?;
        } else if let Err(e) = unzip(&package, "apex_payload.img", &payload) {
            log(&format!("WARN {name}: {e}"));
            continue;
        }
        match filesystem(&payload)? {
            "ext4" => dump(&payload, &target)?,
            other => log(&format!("WARN {name}: payload is not ext4 ({other})")),
        }
    }
    let count = files::names(&out)?.len();
    log(&format!("{version}: {count} APEX payloads unpacked"));
    Ok(())
}

/// The file system of an image, by its magic number.
fn filesystem(image: &Path) -> Result<&'static str> {
    let mut start = Vec::new();
    let mut file = File::open(image).at(image)?;
    file.seek(SeekFrom::Start(1024)).at(image)?;
    file.take(64).read_to_end(&mut start).at(image)?;
    Ok(match start.as_slice() {
        // ext2, ext3 and ext4 share it.
        [_, rest @ ..] if rest.get(55..57) == Some(&[0x53, 0xef]) => "ext4",
        [0xe2, 0xe1, 0xf5, 0xe0, ..] => "EROFS filesystem",
        [0x10, 0x20, 0xf5, 0xf2, ..] => "F2FS filesystem",
        _ => "data",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::tests::Folder;

    #[test]
    fn names_the_version_and_the_file_system() {
        assert_eq!(gsi_version("aosp14-gsi"), "a14");
        assert_eq!(gsi_version("aosp15-qpr2-gsi"), "a15-qpr2");
        let folder = Folder::new("images-filesystem");
        let of = |at: usize, magic: &[u8]| {
            let mut image = vec![0u8; 4096];
            image[1024 + at..1024 + at + magic.len()].copy_from_slice(magic);
            filesystem(&folder.write("image", image)).unwrap()
        };
        assert_eq!(of(56, &[0x53, 0xef]), "ext4");
        assert_eq!(of(0, &0xe0f5_e1e2u32.to_le_bytes()), "EROFS filesystem");
        assert_eq!(of(0, &0xf2f5_2010u32.to_le_bytes()), "F2FS filesystem");
        assert_eq!(of(0, b"?"), "data");
        assert_eq!(filesystem(&folder.write("short", b"short")).unwrap(), "data");
    }
}
