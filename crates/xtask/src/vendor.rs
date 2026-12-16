// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The vendor image: Microsoft's, cleaned (the vendor section of `package-release.sh`, which
//! explains every change).
//!
//! The cleaned image is kept in `<out>/.vendor`, keyed by what it was made from: a VHDX carries
//! random GUIDs, and making it again would change the vendor disk of every release.

use crate::error::{At, Result, fail, usage};
use crate::package::Arch;
use crate::tools::Tools;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

const PROGRAMS: [&str; 2] = ["qemu-img", "debugfs"];
/// 64 MB more while files are replaced, then the original size and 2 MB (512 blocks).
const GROWTH: u64 = 64 << 20;
const BLOCK_SIZE: u64 = 4096;
const EXTRA_BLOCKS: u64 = 512;

#[derive(Debug)]
pub struct Vendor<'a> {
    pub tools: &'a Tools,
    pub arch: Arch,
    /// `vendor.vhdx` of the unpacked WSA package.
    pub image: &'a Path,
    /// ARM64: AOSP's 64-bit android.hardware.audio.service.
    pub audio: Option<&'a Path>,
    pub out: &'a Path,
    pub work: &'a Path,
    /// x64 without the tools: pack the image as unpacked instead of stopping.
    pub as_is: bool,
}

impl Vendor<'_> {
    /// The image to pack.
    pub fn prepare(&self, log: &dyn Fn(&str)) -> Result<PathBuf> {
        let mut key = crate::hash::file(self.image)?.1.to_hex();
        let audio = match (self.arch, self.audio) {
            (Arch::X64, _) => None,
            (Arch::Arm64, Some(audio)) if audio.is_file() => {
                key = format!("{key} {} arm64-vendor-2", crate::hash::file(audio)?.1);
                Some(audio)
            }
            (Arch::Arm64, _) => {
                return Err(usage(
                    "--vendor-audio (64-bit android.hardware.audio.service) is required for arm64",
                ));
            }
        };
        let cache = self.out.join(".vendor");
        let (cached, source) = (cache.join("vendor.vhdx"), cache.join("source"));
        if cached.is_file() && fs::read_to_string(&source).is_ok_and(|s| s.trim_end_matches('\n') == key) {
            log(&format!("vendor: cleaned image from {}", cache.display()));
            return Ok(cached);
        }
        if let Some(missing) = PROGRAMS.iter().find(|p| !self.tools.have(p)) {
            if audio.is_none() && self.as_is {
                log(&format!("vendor: {missing} missing, vendor image used as unpacked"));
                return Ok(self.image.to_owned());
            }
            return Err(fail(format!(
                "vendor: {missing} is missing: the vendor image cannot be cleaned (qemu-img and e2fsprogs; \
                 on Windows, those of a WSL distribution with --wsl <name>{})",
                if audio.is_none() { ", or --vendor-as-is" } else { "" }
            )));
        }

        let raw = self.work.join("vendor.img");
        let image = Image {
            tools: self.tools,
            path: self.tools.path(&raw)?,
            work: self.work,
        };
        let vhdx = self.tools.path(self.image)?;
        self.tools
            .run("qemu-img", &["convert", "-f", "vhdx", "-O", "raw", &vhdx, &image.path])?;
        let mut changed = false;
        let rc = match self.arch {
            Arch::X64 => "/etc/init/init.windows_x86_64.rc",
            Arch::Arm64 => "/etc/init/init.windows_arm64.rc",
        };
        if image.exists(&format!("{rc}.backup"))? {
            image.edit(&format!("rm {rc}.backup\nsif {rc} uid 0\nsif {rc} gid 0\n"))?;
            changed = true;
            log(&format!("vendor: removed {rc}.backup"));
        }
        if let Some(audio) = audio {
            self.arm64(&image, &raw, audio)?;
            changed = true;
            log("vendor: 64-bit audio HAL service, no 32-bit omx and cas (arm64)");
        }
        let result = if changed {
            self.tools
                .run("e2fsck", &["-fn", &image.path])
                .map_err(|e| fail(format!("vendor image check failed after cleaning: {e}")))?;
            fs::create_dir_all(&cache).at(&cache)?;
            // The key goes last: an image without it is made again.
            let _ = fs::remove_file(&source);
            let to = self.tools.path(&cached)?;
            let options = ["convert", "-f", "raw", "-O", "vhdx", "-o", "subformat=dynamic"];
            self.tools
                .run("qemu-img", &[options.as_slice(), &[&image.path, &to]].concat())?;
            fs::write(&source, format!("{key}\n")).at(&source)?;
            cached
        } else {
            self.image.to_owned()
        };
        fs::remove_file(&raw).at(&raw)?;
        Ok(result)
    }

    /// The services that only exist in 32 bits: replaced (audio) or taken out (omx, cas).
    fn arm64(&self, image: &Image<'_>, raw: &Path, audio: &Path) -> Result<()> {
        let blocks = block_count(&self.tools.run("dumpe2fs", &["-h", &image.path])?)
            .ok_or_else(|| fail("vendor: no block count"))?;
        let grown = fs::metadata(raw).at(raw)?.len() + GROWTH;
        set_len(raw, grown)?;
        self.tools.run("resize2fs", &[&image.path])?;
        // 1: errors were corrected.
        let unshared = self
            .tools
            .output("e2fsck", &["-fy", "-E", "unshare_blocks", &image.path], b"")?;
        if !unshared.status.code().is_some_and(|code| code <= 1) {
            return Err(fail("vendor: unsharing blocks failed"));
        }
        image.replace("/bin/hw/android.hardware.audio.service", audio)?;

        const MANIFEST: &str = "/etc/vintf/manifest.xml";
        let manifest = image.read(MANIFEST)?;
        let without = without_hal(&manifest, "android.hardware.media.omx");
        if without.is_empty() || without.contains("android.hardware.media.omx") {
            return Err(fail("vendor: omx still in manifest.xml"));
        }
        let file = self.work.join("manifest.xml");
        fs::write(&file, without).at(&file)?;
        image.replace(MANIFEST, &file)?;
        image.edit(
            "rm /etc/init/android.hardware.media.omx@1.0-service.rc\n\
             rm /etc/init/android.hardware.cas@1.2-service.rc\n\
             rm /etc/vintf/manifest/android.hardware.cas@1.2-service.xml\n",
        )?;

        const PROPERTIES: &str = "/build.prop";
        let properties = codec2_enabled(&image.read(PROPERTIES)?)?;
        let file = self.work.join("vendor-codec2.prop");
        fs::write(&file, &properties).at(&file)?;
        image.replace(PROPERTIES, &file)?;
        if image.read(PROPERTIES)? != properties {
            return Err(fail("vendor: build.prop verification failed"));
        }

        let blocks = blocks + EXTRA_BLOCKS;
        self.tools
            .run("resize2fs", &[&image.path, &blocks.to_string()])
            .map_err(|e| fail(format!("vendor: shrinking failed: {e}")))?;
        set_len(raw, blocks * BLOCK_SIZE)
    }
}

fn set_len(path: &Path, size: u64) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|f| f.set_len(size))
        .at(path)
}

/// The raw ext4 image, through debugfs.
struct Image<'a> {
    tools: &'a Tools,
    /// As the tools see it.
    path: String,
    work: &'a Path,
}

impl Image<'_> {
    fn stat(&self, path: &str) -> Result<String> {
        self.tools.run("debugfs", &["-R", &format!("stat {path}"), &self.path])
    }

    fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.stat(path)?.lines().any(|line| line.starts_with("Inode:")))
    }

    /// The text of a file, which must not be empty.
    fn read(&self, path: &str) -> Result<String> {
        let text = self.tools.run("debugfs", &["-R", &format!("cat {path}"), &self.path])?;
        if text.is_empty() {
            return Err(fail(format!("vendor: cannot read {path}")));
        }
        Ok(text)
    }

    /// debugfs commands, one a line. debugfs does not say when one fails: the callers (and e2fsck at
    /// the end) look at the result.
    fn edit(&self, commands: &str) -> Result<()> {
        let output = self
            .tools
            .output("debugfs", &["-w", "-f", "-", &self.path], commands.as_bytes())?;
        if !output.status.success() {
            return Err(fail("vendor: debugfs failed"));
        }
        Ok(())
    }

    /// Replaces a file and keeps the original's mode, owner and SELinux label.
    fn replace(&self, path: &str, source: &Path) -> Result<()> {
        let label = self.work.join("label.bin");
        let label_path = self.tools.path(&label)?;
        let request = format!("ea_get -f \"{label_path}\" {path} security.selinux");
        self.tools.run("debugfs", &["-R", &request, &self.path])?;
        let labeled = fs::metadata(&label).is_ok_and(|m| m.len() > 0);
        let (Some((mode, uid, gid)), true) = (owner(&self.stat(path)?), labeled) else {
            return Err(fail(format!("vendor: no label or mode for {path}")));
        };
        let source_path = self.tools.path(source)?;
        self.edit(&format!(
            "rm {path}\n\
             write \"{source_path}\" {path}\n\
             sif {path} mode 0100{mode}\n\
             sif {path} uid {uid}\n\
             sif {path} gid {gid}\n\
             ea_set -f \"{label_path}\" {path} security.selinux\n"
        ))?;
        fs::remove_file(&label).at(&label)?;
        if !self.exists(path)? {
            return Err(fail(format!("vendor: {path} could not be replaced")));
        }
        Ok(())
    }
}

/// Mode (octal, without leading zeros), user and group in debugfs' `stat`.
fn owner(stat: &str) -> Option<(String, String, String)> {
    let words: Vec<&str> = stat.split_whitespace().collect();
    let after = |name: &str| words.windows(2).find(|w| w[0] == name).map(|w| w[1].to_owned());
    let mode = after("Mode:")?.trim_start_matches('0').to_owned();
    (!mode.is_empty()).then_some(())?;
    Some((mode, after("User:")?, after("Group:")?))
}

/// `Block count:` of `dumpe2fs -h`.
fn block_count(text: &str) -> Option<u64> {
    let line = text.lines().find_map(|line| line.strip_prefix("Block count:"))?;
    line.trim().parse().ok()
}

/// A VINTF manifest without the `<hal>` elements of `name` (one tag a line, as Microsoft's).
fn without_hal(manifest: &str, name: &str) -> String {
    let name = format!("<name>{name}</name>");
    let mut out = String::new();
    let mut held: Option<String> = None;
    for line in manifest.lines() {
        if line.contains("<hal ") {
            held = Some(format!("{line}\n"));
        } else if let Some(mut hal) = held.take() {
            hal.push_str(&format!("{line}\n"));
            if !line.contains("</hal>") {
                held = Some(hal);
            } else if !hal.contains(&name) {
                out.push_str(&hal);
            }
        } else {
            out.push_str(&format!("{line}\n"));
        }
    }
    out
}

/// `build.prop` with Codec2 as the software codec path (Microsoft's setting hides every Codec2
/// component from MediaCodecList).
fn codec2_enabled(properties: &str) -> Result<String> {
    const KEY: &str = "debug.stagefright.ccodec";
    let setting = |line: &str| {
        line.trim_start()
            .strip_prefix(KEY)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    if properties.lines().filter(|line| setting(line)).count() > 1 {
        return Err(fail(format!("vendor: duplicate {KEY} setting")));
    }
    let mut out: String = properties
        .lines()
        .filter(|line| !setting(line))
        .map(|line| format!("{line}\n"))
        .collect();
    out.push_str(&format!("{KEY}=4\n"));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_debugfs_and_dumpe2fs() {
        let stat = "Inode: 12   Type: regular    Mode:  0755   Flags: 0x80000\n\
                    Generation: 0    Version: 0x00000000:00000000\n\
                    User:     0   Group:  2000   Project:     0   Size: 5\n";
        let expected = ("755".to_owned(), "0".to_owned(), "2000".to_owned());
        assert_eq!(owner(stat), Some(expected));
        assert_eq!(owner("File not found by ext2_lookup"), None);
        assert_eq!(
            block_count("Inode count: 5\nBlock count:              30720\n"),
            Some(30720)
        );
        assert_eq!(block_count(""), None);
    }

    #[test]
    fn takes_one_hal_out() {
        let hal = |name: &str| format!("    <hal format=\"hidl\">\n        <name>{name}</name>\n    </hal>\n");
        let (omx, cas) = (hal("android.hardware.media.omx"), hal("android.hardware.cas"));
        let all = format!("<manifest version=\"1.0\">\n{omx}{cas}</manifest>\n");
        let expected = format!("<manifest version=\"1.0\">\n{cas}</manifest>\n");
        assert_eq!(without_hal(&all, "android.hardware.media.omx"), expected);
    }

    #[test]
    fn enables_codec2_once() {
        let out = codec2_enabled("a=1\n debug.stagefright.ccodec = 0\nb=2\n").unwrap();
        assert_eq!(out, "a=1\nb=2\ndebug.stagefright.ccodec=4\n");
        assert_eq!(
            codec2_enabled("debug.stagefright.ccodec.x=1\n").unwrap(),
            "debug.stagefright.ccodec.x=1\ndebug.stagefright.ccodec=4\n"
        );
        assert!(codec2_enabled("debug.stagefright.ccodec=0\ndebug.stagefright.ccodec=1\n").is_err());
    }
}
