// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask package`: port of `scripts/android/package-release.sh`.
//!
//! The same options, checks, `.sources` and `.vendor` records and manifest. What differs:
//!
//! - it also runs on Windows, and needs no zstd, GNU tar or Python;
//! - temporary files go to `<out>/.work`, not to the system's temporary folder;
//! - without the tools that clean the vendor image it stops, unless `--vendor-as-is` (the script
//!   only says so in its log and ships a vendor disk that starts Microsoft's init actions twice);
//! - the modes in the Windows tar are fixed (see [`crate::tar`]);
//! - the manifest is read back with the product's parser before it replaces the last one.

use crate::args::Args;
use crate::component::{Packer, replace};
use crate::device_host::{self, Known};
use crate::error::{At, Result, fail, usage};
use crate::hash::iec;
use crate::manifest_text::{Head, manifest};
use crate::tar::{self, Files, Source};
use crate::tools::Tools;
use crate::vendor::Vendor;
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use wsa_manifest::{CATALOG_ASSET, ComponentKind, ParseOptions, Sha256Digest, parse_with};

/// Processor family of the images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::X64 => "x64",
            Arch::Arm64 => "arm64",
        }
    }
}

/// What to package.
#[derive(Debug, Clone)]
pub struct Options {
    pub images: PathBuf,
    pub wsa: PathBuf,
    pub initrd: PathBuf,
    pub kernel: Option<PathBuf>,
    pub out: PathBuf,
    pub version: String,
    pub android: String,
    pub variant: String,
    pub base_url: String,
    pub wsapatch: Option<PathBuf>,
    pub overlay: Option<PathBuf>,
    pub arch: Arch,
    pub vendor_audio: Option<PathBuf>,
    pub kernelsu: Option<(String, u32)>,
    pub vendor_as_is: bool,
    pub tools: Tools,
    /// The device host files that may be patched.
    pub device_hosts: Vec<Known>,
}

const OPTIONS: [&str; 15] = [
    "--images",
    "--wsa",
    "--initrd",
    "--kernel",
    "--out",
    "--version",
    "--android",
    "--variant",
    "--base-url",
    "--wsapatch",
    "--overlay",
    "--arch",
    "--vendor-audio",
    "--kernelsu",
    "--wsl",
];

impl Options {
    pub fn parse(args: &[String]) -> Result<Self> {
        let args = Args::parse(args, &OPTIONS, &["--vendor-as-is"])?;
        let text = |name, default: &str| args.get(name).unwrap_or(default).to_owned();
        let kernelsu = args.get("--kernelsu").map(kernelsu).transpose()?;
        Ok(Self {
            images: args.require("--images")?.into(),
            wsa: args.require("--wsa")?.into(),
            initrd: args.require("--initrd")?.into(),
            out: args.require("--out")?.into(),
            version: args.require("--version")?.to_owned(),
            kernel: args.path("--kernel"),
            android: text("--android", "Android 15"),
            variant: text("--variant", "Google Play"),
            base_url: text("--base-url", ""),
            wsapatch: args.path("--wsapatch"),
            overlay: args.path("--overlay"),
            arch: match args.get("--arch") {
                None | Some("x64") => Arch::X64,
                Some("arm64") => Arch::Arm64,
                Some(_) => return Err(usage("--arch must be x64 or arm64")),
            },
            vendor_audio: args.path("--vendor-audio"),
            kernelsu,
            vendor_as_is: args.has("--vendor-as-is"),
            tools: Tools::new(args.get("--wsl")),
            device_hosts: device_host::known(),
        })
    }
}

/// `"v3.4.2 33355"`: the tag and version that kernel/build-kernel.sh writes to kernelsu.txt.
fn kernelsu(text: &str) -> Result<(String, u32)> {
    let parsed = text.split_once(' ').and_then(|(tag, version)| {
        let rest = tag.strip_prefix('v')?;
        let valid = rest.starts_with(|c: char| c.is_ascii_digit())
            && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
            && version.chars().all(|c| c.is_ascii_digit());
        Some((tag.to_owned(), valid.then(|| version.parse().ok())??))
    });
    parsed.ok_or_else(|| usage("--kernelsu must be \"<tag> <version>\", e.g. \"v3.4.2 33355\""))
}

pub fn command(args: &[String]) -> Result<()> {
    package(&Options::parse(args)?, &|line| eprintln!("[package] {line}"))
}

/// The work folder, removed at the end whatever happens.
struct Work(PathBuf);

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn package(o: &Options, log: &dyn Fn(&str)) -> Result<()> {
    let pair_path = o.images.join("system_ext.vhdx.pair");
    let pair = pair_path
        .is_file()
        .then(|| fs::read_to_string(&pair_path).at(&pair_path))
        .transpose()?;
    // A new USB-capable kernel must not silently fall back to an unrelated system_ext.
    if let (Some(kernel), None) = (&o.kernel, &pair)
        && fs::read_to_string(kernel.with_file_name("SHA256SUMS")).is_ok_and(|s| s.contains("  vhci-hcd.ko"))
    {
        return Err(usage("missing system_ext.vhdx.pair for USB kernel"));
    }
    fs::create_dir_all(&o.out).at(&o.out)?;
    let work = Work(o.out.join(".work"));
    let _ = fs::remove_dir_all(&work.0);
    fs::create_dir(&work.0).at(&work.0)?;

    let files = windows_files(o, log)?;
    let windows = work.0.join("windows.tar");
    let tar_file = fs::File::create(&windows).at(&windows)?;
    tar::write(&files, &mut BufWriter::with_capacity(crate::hash::BUFFER, tar_file))?;

    let vendor = Vendor {
        tools: &o.tools,
        arch: o.arch,
        image: &o.wsa.join("vendor.vhdx"),
        audio: o.vendor_audio.as_deref(),
        out: &o.out,
        work: &work.0,
        as_is: o.vendor_as_is,
    }
    .prepare(log)?;

    let packer = Packer { out: &o.out, pair, log };
    let kernel = o.kernel.clone().unwrap_or_else(|| o.wsa.join("Tools/kernel"));
    let (disk, file) = (ComponentKind::Disk, ComponentKind::File);
    let mut components = Vec::new();
    for id in ["system", "system_ext", "product"] {
        let name = format!("{id}.vhdx");
        components.push(packer.pack(id, disk, &name, &o.images.join(&name), false)?);
    }
    components.push(packer.pack("vendor", disk, "vendor.vhdx", &vendor, false)?);
    components.push(packer.pack("kernel", file, "Tools/kernel", &kernel, false)?);
    components.push(packer.pack("initrd", file, "Tools/initrd.img", &o.initrd, false)?);
    components.push(packer.pack("windows", ComponentKind::Archive, ".", &windows, false)?);
    // Metadata and the empty user data disk are part of Microsoft's package.
    for id in ["metadata", "userdata"] {
        let name = format!("{id}.vhdx");
        let source = o.wsa.join(&name);
        if source.is_file() {
            components.push(packer.pack(id, disk, &name, &source, false)?);
        }
    }
    if let Some(wsapatch) = &o.wsapatch {
        components.push(packer.pack("wsapatch", file, "WSAPatch.exe", wsapatch, true)?);
    }

    let text = manifest(
        &Head {
            version: &o.version,
            android: &o.android,
            variant: &o.variant,
            arch: o.arch.as_str(),
            kernelsu: o.kernelsu.as_ref().map(|(tag, version)| (tag.as_str(), *version)),
            base_url: &o.base_url,
        },
        &components,
    );
    let options = ParseOptions {
        source_url: String::new(),
        arch: o.arch.as_str().to_owned(),
    };
    let read = parse_with(text.as_bytes(), &options).map_err(|e| fail(e.to_string()))?;
    if read.components.len() != components.len() || read.kernelsu.is_some() != o.kernelsu.is_some() {
        return Err(fail("the manifest does not read back as written"));
    }
    let path = o.out.join("manifest.json");
    let changed = fs::read(&path).is_ok_and(|old| old != text.as_bytes());
    replace(&path, text.as_bytes())?;
    let download: u64 = components.iter().map(|c| c.packed_size).sum();
    log(&format!(
        "manifest.json: release {}, {} components, {} to download",
        o.version,
        components.len(),
        iec(download)
    ));
    if changed {
        log("the manifest before was replaced: write its \"app\" entry again (cargo xtask app)");
        if o.out.join(CATALOG_ASSET).exists() {
            log("manifest.cat is of the manifest before: make it again (cargo xtask catalog) and sign it");
        }
    }
    Ok(())
}

/// What is not part of the Windows component: the Android disks, the boot files (components of their
/// own), and the scripts of the tools the package was unpacked with.
fn left_out(path: &[String]) -> bool {
    const NAMES: [&str; 7] = [
        "Install.ps1",
        "Run.bat",
        "MakePri.ps1",
        "makepri.exe",
        "filelist.txt",
        "upgrade-magisk.md",
        "WSAPatch.exe",
    ];
    let name = path.last().map_or("", String::as_str);
    name.ends_with(".vhdx")
        || NAMES.contains(&name)
        || (path.len() > 1 && matches!(path[0].as_str(), "Tools" | "pri" | "xml"))
}

/// The files of the Windows component, with the overlay's in place of Microsoft's and the device
/// host patched.
fn windows_files(o: &Options, log: &dyn Fn(&str)) -> Result<Files> {
    let mut files = Files::new();
    collect(&o.wsa, &mut Vec::new(), &mut files)?;
    if !files.contains_key(["AppxManifest.xml".to_owned()].as_slice()) {
        return Err(fail(format!("no AppxManifest.xml in {}", o.wsa.display())));
    }
    if let Some(overlay) = &o.overlay {
        let folder = overlay.file_name().unwrap_or_default().display();
        for (name, sum) in overlay_sums(overlay)? {
            let path: Vec<String> = name.split('/').map(str::to_owned).collect();
            let file = overlay.join(&name);
            if crate::hash::file(&file)?.1 != sum {
                return Err(fail(format!("overlay checksums do not match ({name})")));
            }
            // Only files the package already has: a typo must not add a stray DLL next to WsaClient.
            let Some(replaced) = files.get_mut(&path) else {
                return Err(fail(format!("overlay {name} replaces nothing in the Windows package")));
            };
            *replaced = Source::File(file);
            log(&format!("windows: {name} from {folder}"));
        }
    }
    // WSA's device host ends itself on a virtiofs request it cannot read, and takes Android's network
    // with it: the corruption callback returns instead.
    let device_host = files.get_mut(["wsldevicehost.dll".to_owned()].as_slice());
    let Some(Source::File(path)) = device_host.as_deref() else {
        return Err(fail(format!("no wsldevicehost.dll in {}", o.wsa.display())));
    };
    let mut data = fs::read(path).at(path)?;
    log(&format!("windows: {}", device_host::patch(&mut data, &o.device_hosts)?));
    files.insert(vec!["wsldevicehost.dll".to_owned()], Source::Bytes(data));
    Ok(files)
}

/// The regular files under `folder` (links are not followed).
fn collect(folder: &Path, path: &mut Vec<String>, files: &mut Files) -> Result<()> {
    for entry in fs::read_dir(folder).at(folder)? {
        let entry = entry.at(folder)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| fail(format!("{}: the name is not Unicode", name.display())))?;
        path.push(name);
        let kind = entry.file_type().at(&entry.path())?;
        if kind.is_dir() {
            collect(&entry.path(), path, files)?;
        } else if kind.is_file() && !left_out(path) {
            files.insert(path.clone(), Source::File(entry.path()));
        }
        path.pop();
    }
    Ok(())
}

/// The overlay's own SHA256SUMS.txt: every line must be a checksum of a file inside the folder.
fn overlay_sums(overlay: &Path) -> Result<Vec<(String, Sha256Digest)>> {
    let path = overlay.join("SHA256SUMS.txt");
    if !path.is_file() {
        return Err(fail(format!("no SHA256SUMS.txt in {}", overlay.display())));
    }
    let text = fs::read_to_string(&path).at(&path)?;
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (sum, name) = line.split_once(' ').unwrap_or((line, ""));
            let name = name.strip_prefix([' ', '*']).unwrap_or(name).replace('\\', "/");
            match Sha256Digest::from_hex(sum) {
                Ok(sum) if wsa_manifest::paths::safe_target(&name) => Ok((name, sum)),
                _ => Err(fail(format!("{}: not a checksum line: {line}", path.display()))),
            }
        })
        .collect()
}
