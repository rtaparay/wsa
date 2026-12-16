// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask gms`: prepares `vendor/gapps` for the `wsa_x86_64_gapps` product (port of
//! `fetch_gms.sh`).
//!
//! MindTheGapps (branch "vic", Android 15) provides the makefiles and the common GMS packages, but its
//! x86_64 Play services (22.21) predate Android 15: Android 15's Google Services Framework expects Play
//! services to own the gservices provider, so the old GmsCore crash-loops. This command replaces Play
//! services, the Play Store and the Google Services Framework with the matching x86_64 builds from
//! Google's official Android 15 emulator image (google_apis_playstore), together with their privileged
//! permission allowlists. It also prepares `vendor/ndk_translation`, Google's ARM64 translator, from the
//! Android 16 emulator image (see `translator`), and `vendor/google_apps`, the Google apps preinstalled
//! on a stock phone (see `google_apps`). Nothing downloaded here is redistributed by this repository.
//!
//! With `arm64` it prepares the `wsa_arm64_gapps` product instead: only the Google apps, from Google's
//! arm64-v8a images, into `vendor/google_apps_arm64`. MindTheGapps' arm64 Play services are newer than
//! the Android 15 image's and run on Android 15, so they stay; the translator is x86 only.

use crate::error::{At, Result, fail, usage};
use crate::google::emulator::{Emulator, stock_apk};
use crate::google::files::{self, inside, make_dirs, read_mark, remove, write};
use crate::google::xml::{self, Element};
use crate::google::{badging, run};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MTG_URL: &str = "https://gitlab.com/MindTheGapps/vendor_gapps.git";
const NDK_ZIP: &str = "x86_64-36_r07.zip";
/// Bump when `google_apps` changes, so it runs again.
const APPS_SET: u32 = 4;
/// The apps must run on Android 15.
const ANDROID_SDK: u32 = 35;

const APPS: [&str; 3] = ["app/PrebuiltGmail", "app/YouTube", "priv-app/Velvet"];
const BROWSER: [&str; 3] = ["app/Chrome", "app/TrichromeLibrary", "app/WebViewGoogle"];

/// Files of the emulator image (from, under `x/`) and what they replace in MindTheGapps (to).
const PLAY_SERVICES: [(&str, &str); 8] = [
    (
        "product/priv-app/PrebuiltGmsCore/PrebuiltGmsCore.apk",
        "x86_64/proprietary/product/priv-app/GmsCore/GmsCore.apk",
    ),
    (
        "product/priv-app/Phonesky/Phonesky.apk",
        "x86_64/proprietary/product/priv-app/Phonesky/Phonesky.apk",
    ),
    (
        "system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk",
        "common/proprietary/system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk",
    ),
    (
        "product/etc/permissions/privapp-permissions-google-p.xml",
        "common/proprietary/product/etc/permissions/privapp-permissions-google-product.xml",
    ),
    (
        "system_ext/etc/permissions/privapp-permissions-google-se.xml",
        "common/proprietary/system_ext/etc/permissions/privapp-permissions-google-system-ext.xml",
    ),
    (
        "product/etc/sysconfig/google-hiddenapi-package-whitelist.xml",
        "common/proprietary/product/etc/sysconfig/google-hiddenapi-package-allowlist.xml",
    ),
    (
        "product/etc/sysconfig/google.xml",
        "common/proprietary/product/etc/sysconfig/google.xml",
    ),
    (
        "product/etc/sysconfig/google_build.xml",
        "common/proprietary/product/etc/sysconfig/google_build.xml",
    ),
];

/// The translator's files besides `lib64/libndk_translation*.so`, under the image's `system`.
const TRANSLATOR: [&str; 8] = [
    "lib64/libberberis_exec_region.so",
    "lib64/arm64",
    "etc/cpuinfo.arm64.txt",
    "etc/ld.config.arm64.txt",
    "bin/arm64",
    "bin/ndk_translation_program_runner_binfmt_misc_arm64",
    "etc/binfmt_misc/arm64_exe",
    "etc/binfmt_misc/arm64_dyn",
];

fn log(text: &str) {
    eprintln!("[gms] {text}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arch {
    X64,
    Arm64,
}

#[derive(Debug)]
struct Gms {
    aosp: PathBuf,
    work: PathBuf,
    arch: Arch,
}

pub fn command(args: &[String]) -> Result<()> {
    let args = crate::google::positional(args, 1, 3, "gms <aosp_dir> [work_dir] [x86_64|arm64]")?;
    let arch = match args.get(2).copied().unwrap_or_default() {
        "" | "x86_64" => Arch::X64,
        "arm64" => Arch::Arm64,
        other => return Err(usage(format!("unknown architecture {other} (x86_64 or arm64)"))),
    };
    let work = match args.get(1) {
        Some(work) if !work.is_empty() => PathBuf::from(work),
        _ => std::env::home_dir()
            .ok_or_else(|| usage("no home folder: give the work folder"))?
            .join("gapps"),
    };
    crate::google::only_on_linux("gms")?;
    let aosp = Path::new(args[0]);
    let gms = Gms {
        aosp: fs::canonicalize(aosp).at(aosp)?,
        work: std::path::absolute(&work).at(&work)?,
        arch,
    };
    gms.prepare()
}

impl Gms {
    fn host(&self) -> PathBuf {
        self.aosp.join("out/host/linux-x86/bin")
    }

    fn gapps(&self) -> PathBuf {
        self.aosp.join("vendor/gapps")
    }

    /// As MindTheGapps calls it.
    fn arch(&self) -> &'static str {
        match self.arch {
            Arch::X64 => "x86_64",
            Arch::Arm64 => "arm64",
        }
    }

    /// As Google's images call it.
    fn abi(&self) -> &'static str {
        match self.arch {
            Arch::X64 => "x86_64",
            Arch::Arm64 => "arm64-v8a",
        }
    }

    /// The folder of the Google apps under `vendor/`.
    fn set(&self) -> &'static str {
        match self.arch {
            Arch::X64 => "google_apps",
            Arch::Arm64 => "google_apps_arm64",
        }
    }

    /// The folder of an image in the work folder.
    fn unpacked(&self, name: &str) -> PathBuf {
        self.work.join(match self.arch {
            Arch::X64 => name.to_owned(),
            Arch::Arm64 => format!("{name}-arm64"),
        })
    }

    fn android15_zip(&self) -> String {
        format!("{}-35-ext15_r01.zip", self.abi())
    }

    fn apps_zip(&self) -> String {
        format!("{}-37.0_r08.zip", self.abi())
    }

    /// The browser set (Chrome, its Trichrome library and WebView, one version) comes from the newest
    /// image whose WebView still carries 32-bit x86 libraries next to x86_64.
    fn browser_zip(&self) -> String {
        format!("{}-36.1_r04.zip", self.abi())
    }

    fn extract(&self, zip: &str, dir: &Path, partitions: &[&str]) -> Result<()> {
        let emulator = Emulator {
            host: &self.host(),
            abi: self.abi(),
            log,
        };
        emulator.extract(zip, dir, partitions)
    }

    fn badging(&self, apk: &Path) -> Result<String> {
        run::badging(&self.host().join("aapt2"), apk)
    }

    fn prepare(&self) -> Result<()> {
        make_dirs(&self.work)?;
        match self.arch {
            Arch::X64 => {
                self.mind_the_gapps()?;
                self.play_services()?;
                self.translator()?;
            }
            Arch::Arm64 => {
                // MindTheGapps' arm64 tree (sparse checkout with /arm64/, its APKs in git-lfs) is in
                // place; the Google app there is only an LFS pointer and is replaced at the end.
                let tree = self.gapps().join("arm64");
                let play_services = tree.join("proprietary/product/priv-app/GmsCore/GmsCore.apk");
                let size = fs::metadata(play_services).map_or(0, |m| m.len());
                if !tree.join("arm64-vendor.mk").is_file() || size <= 1_000_000 {
                    return Err(fail(
                        "vendor/gapps has no arm64 tree with its Play services (sparse checkout /arm64/, git lfs pull)",
                    ));
                }
            }
        }
        self.google_apps()
    }

    /// 1. MindTheGapps without the arm/arm64 trees.
    fn mind_the_gapps(&self) -> Result<()> {
        let gapps = self.gapps();
        if gapps.join("x86_64/x86_64-vendor.mk").is_file() {
            return Ok(());
        }
        log("cloning MindTheGapps (vic, x86_64 and common only)");
        let clone = self.work.join("vendor_gapps");
        remove(&clone)?;
        let options = "clone -q --depth 1 --filter=blob:none --no-checkout -b vic".split(' ');
        run::run(Command::new("git").args(options).arg(MTG_URL).arg(&clone), true)?;
        let git = |args: &[&str]| run::run(Command::new("git").arg("-C").arg(&clone).args(args), true);
        git(&["sparse-checkout", "init", "--no-cone"])?;
        write(&clone.join(".git/info/sparse-checkout"), "/*\n!/arm/\n!/arm64/\n")?;
        git(&["checkout", "-q", "vic"])?;
        remove(&gapps)?;
        make_dirs(&self.aosp.join("vendor"))?;
        files::move_tree(&clone, &gapps)
    }

    /// 2 and 3. Play services, the Play Store and GSF of the official Android 15 emulator image
    /// (product and system_ext), and their allowlists.
    fn play_services(&self) -> Result<()> {
        let emulator = self.unpacked("emu");
        let image = emulator.join("x");
        if !image.join(PLAY_SERVICES[0].0).is_file() {
            self.extract(&self.android15_zip(), &emulator, &["product", "system_ext"])?;
        }
        let gapps = self.gapps();
        for (from, to) in PLAY_SERVICES {
            files::copy(&inside(&image, &image.join(from))?, &gapps.join(to))?;
        }
        log("vendor/gapps ready (Play services, Play Store and GSF from the Android 15 emulator image)");
        Ok(())
    }

    /// 4. Google's ARM64 translator (ndk_translation), for `vendor/ndk_translation`.
    ///
    /// WSA's Houdini (2023) cannot load many current ARM64 apps (BTI/PAC code, 16 KB pages, packed
    /// libraries). The translator comes from the Android 16 image: the Android 15 images carry
    /// ndk_translation 0.2.3, which hands translated code the host JNIEnv, so apps that replace JNI
    /// functions in it (Microsoft Edge replaces FindClass) crash the runtime; the Android 16 build gives
    /// translated code its own JNIEnv. Its host-side dependencies are all present in Android 15. The
    /// images carry only the 64-bit translator, so 32-bit ARM apps keep using Houdini.
    fn translator(&self) -> Result<()> {
        let target = self.aosp.join("vendor/ndk_translation");
        let source = target.join("source.txt");
        if read_mark(&source) != NDK_ZIP {
            let work = self.work.join("ndk");
            let tree = work.join("x/system");
            let system = tree.join("system");
            if !system.join("lib64/libndk_translation.so").is_file() {
                self.extract(NDK_ZIP, &work, &["system"])?;
            }
            remove(&target)?;
            let into = target.join("system");
            for folder in ["lib64", "bin", "etc/binfmt_misc"] {
                make_dirs(&into.join(folder))?;
            }
            let libraries = files::matching(&system.join("lib64"), "libndk_translation", ".so")?;
            if libraries.is_empty() {
                return Err(fail(format!("no libndk_translation*.so in {NDK_ZIP}")));
            }
            let rest = TRANSLATOR.iter().map(|name| system.join(name));
            for from in libraries.into_iter().chain(rest) {
                let to = into.join(from.strip_prefix(&system).unwrap_or(&from));
                inside(&tree, from.parent().unwrap_or(&tree))?;
                // Not the times: the image files carry 2009 timestamps, and make must see a translator
                // change as newer than the files already installed in out/.
                files::copy_tree(&from, &to, false)?;
            }
            write(&target.join("version.prop"), &translator_version(&system)?)?;
            write(&source, &format!("{NDK_ZIP}\n"))?;
            remove(&work)?;
        }
        let count = files::regular_files(&target.join("system"))?.len();
        log(&format!("vendor/ndk_translation ready (from {NDK_ZIP}, {count} files)"));
        Ok(())
    }

    /// 5. Google apps of a stock Android 15 phone that make sense on a PC, for `vendor/google_apps`.
    ///
    /// Google ships them compressed behind stub APKs, which the package manager unpacks to /data on first
    /// boot; on a PC disk the plain APK is smaller in total, so they are unpacked here. Google Play
    /// updates them all.
    ///
    /// Gmail, YouTube and the Google app come from the newest Google Play emulator image whose build
    /// still runs on Android 15 (minSdkVersion <= 35), otherwise from the Android 15 image.
    ///
    /// The browser set - Chrome, Google WebView and the Trichrome library both are built on - is one
    /// version from one image (`browser_zip`): WebView and Chrome load the Trichrome library of exactly
    /// their own version. WSA runs 32-bit apps too (x86, and 32-bit ARM through Houdini), which load
    /// WebView in their own process, so WebView needs x86 next to x86_64 libraries; from API 37 on, the
    /// images carry a stand-alone 64-bit-only WebView. Google WebView replaces AOSP's (overrides):
    /// AOSP's is never updated, Google's is kept current by Google Play.
    ///
    /// arm64 (`vendor/google_apps_arm64`): the same images for arm64-v8a. WSA on ARM runs 64-bit apps
    /// only (Snapdragon X has no 32-bit ARM), so the set needs arm64-v8a libraries.
    fn google_apps(&self) -> Result<()> {
        let target = self.aosp.join("vendor").join(self.set());
        let (apps_zip, browser_zip) = (self.apps_zip(), self.browser_zip());
        let mark = format!("{apps_zip} {browser_zip} {APPS_SET}");
        if read_mark(&target.join("source.txt")) != mark {
            let (apps, browser) = (self.unpacked("apps"), self.unpacked("browser"));
            let (apps_root, browser_root) = (apps.join("x/product"), browser.join("x/product"));
            if !apps_root.join("app").is_dir() {
                self.extract(&apps_zip, &apps, &["product"])?;
            }
            if !browser_root.join("app").is_dir() {
                self.extract(&browser_zip, &browser, &["product"])?;
            }
            remove(&target)?;
            make_dirs(&target)?;
            // The browser set: from its image only, checked before anything else is taken.
            self.take_browser(&target, &browser_root, &browser_zip)?;
            let privileged = self.take_apps(&target, &apps_root)?;
            let permissions = target.join("etc/permissions");
            make_dirs(&permissions)?;
            let list = permissions.join("privapp-permissions-google-apps.xml");
            write(&list, &allowlist(&privileged)?)?;
            write(&target.join("Android.bp"), &blueprint())?;
            write(&target.join("source.txt"), &format!("{mark}\n"))?;
            remove(&apps)?;
            remove(&browser)?;
        }
        let gapps = self.gapps().join(self.arch());
        files::copy(
            &target.join("priv-app/Velvet/Velvet.apk"),
            &gapps.join("proprietary/product/priv-app/Velvet/Velvet.apk"),
        )?;
        let names = [BROWSER, APPS].concat().join(" ");
        log(&format!("vendor/{} ready ({names})", self.set()));
        Ok(())
    }

    fn take_browser(&self, target: &Path, root: &Path, zip: &str) -> Result<()> {
        let mut infos = Vec::new();
        for entry in BROWSER {
            let (name, apk) = place(target, entry)?;
            if !stock_apk(root, entry, name, &apk)? {
                return Err(fail(format!("{name} is not in {zip}")));
            }
            let info = self.badging(&apk)?;
            let sdk = badging::min_sdk(&info);
            if sdk.is_none_or(|sdk| sdk > ANDROID_SDK) {
                return Err(fail(format!("{name} from {zip} needs API {}", shown(sdk))));
            }
            let (libraries, what) = match self.arch {
                Arch::X64 => (badging::has_alternative_x86(&info), "32-bit x86"),
                Arch::Arm64 => (badging::has_native_code(&info, "arm64-v8a"), "arm64-v8a"),
            };
            if !libraries && name != "Chrome" {
                return Err(fail(format!("{name} from {zip} has no {what} libraries")));
            }
            log(&format!("{name} {}", badging::version_name(&info).unwrap_or_default()));
            infos.push(info);
        }
        let [chrome, trichrome, webview] = infos.as_slice() else {
            return Err(fail("the browser set is three apps"));
        };
        let has = badging::static_library(trichrome).map_or("", |(_, version)| version);
        for (user, info) in [("Chrome", chrome), ("WebViewGoogle", webview)] {
            let wants = badging::uses_static_libraries(info)
                .into_iter()
                .find(|(name, _)| *name == "com.google.android.trichromelibrary")
                .map_or("", |(_, version)| version);
            if wants != has {
                return Err(fail(format!("{user} wants Trichrome {wants}, the set has {has}")));
            }
        }
        Ok(())
    }

    /// The apps that are not the browser. Returns the package of each privileged one and the root of the
    /// image it came from.
    fn take_apps(&self, target: &Path, newest: &Path) -> Result<Vec<(String, PathBuf)>> {
        let mut privileged = Vec::new();
        for entry in APPS {
            let (name, apk) = place(target, entry)?;
            let mut found = None;
            for android15 in [false, true] {
                let mut root = newest.to_owned();
                if android15 {
                    // The Android 15 image, unpacked when first needed.
                    let emulator = self.unpacked("emu");
                    root = emulator.join("x/product");
                    if !root.join("app").is_dir() {
                        self.extract(&self.android15_zip(), &emulator, &["product"])?;
                    }
                }
                if !stock_apk(&root, entry, name, &apk)? {
                    continue;
                }
                let info = self.badging(&apk)?;
                let sdk = badging::min_sdk(&info);
                if sdk.is_some_and(|sdk| sdk <= ANDROID_SDK) {
                    found = Some((root, info));
                    break;
                }
                let root = root.display();
                let sdk = shown(sdk);
                log(&format!("{name} from {root} needs API {sdk}, trying the next image"));
                remove(&apk)?;
            }
            let (root, info) = found.ok_or_else(|| fail(format!("no Android 15 build of {name} found")))?;
            log(&format!("{name} {}", badging::version_name(&info).unwrap_or_default()));
            if entry.starts_with("priv-app/") {
                let package = badging::package(&info).ok_or_else(|| fail(format!("{name}: no package name")))?;
                privileged.push((package.to_owned(), root));
            }
        }
        Ok(privileged)
    }
}

fn shown(sdk: Option<u32>) -> String {
    sdk.map_or("?".to_owned(), |sdk| sdk.to_string())
}

/// The name of `<kind>/<name>` and where its APK goes.
fn place<'a>(target: &Path, entry: &'a str) -> Result<(&'a str, PathBuf)> {
    let name = entry.rsplit('/').next().unwrap_or(entry);
    let folder = target.join(entry);
    make_dirs(&folder)?;
    Ok((name, folder.join(format!("{name}.apk"))))
}

/// The line of the translator's version in the image's `build.prop`; an image without it has no version.
fn translator_version(system: &Path) -> Result<String> {
    let path = system.join("build.prop");
    let text = match fs::read(&path) {
        Ok(text) => text,
        Err(e) => {
            log(&format!("{}: {e}", path.display()));
            return Ok(String::new());
        }
    };
    let version = |line: &&str| line.starts_with("ro.ndk_translation.version=");
    Ok(String::from_utf8_lossy(&text)
        .split_terminator('\n')
        .filter(version)
        .map(|line| format!("{line}\n"))
        .collect())
}

/// A privileged app from a newer image may hold privileged permissions that the Android 15 allowlist
/// (privapp-permissions-google-p.xml) does not name, and Android 15 stops the system server at boot for
/// that. Its allowlist entries come from the image the app came from.
fn allowlist(privileged: &[(String, PathBuf)]) -> Result<String> {
    let mut root = Element::new("permissions");
    for (package, image) in privileged {
        let mut merged = Element::new("privapp-permissions").with("package", package);
        let mut seen = HashSet::new();
        for path in files::matching(&image.join("etc/permissions"), "", ".xml")? {
            let text = fs::read_to_string(inside(image, &path)?).at(&path)?;
            let document = xml::parse(&text).map_err(|e| fail(format!("{}: {e}", path.display())))?;
            let mine = |block: &&Element| block.get("package") == Some(package);
            for child in document.all("privapp-permissions").into_iter().filter(mine) {
                for child in &child.children {
                    let nameless = || fail(format!("{}: <{}> without a name", path.display(), child.tag));
                    let name = child.get("name").ok_or_else(nameless)?;
                    if seen.insert((child.tag.clone(), name.to_owned())) {
                        merged.children.push(Element::new(&child.tag).with("name", name));
                    }
                }
            }
        }
        log(&format!("{package}: {} allowlist entries", seen.len()));
        root.children.push(merged);
    }
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <!-- Generated by tools/fetch_gms.sh from the images the privileged Google apps come from. -->\n{}\n",
        root.text()
    ))
}

/// The generated text, its first line included, stays as the script wrote it: another one would make
/// Soong read the whole tree again for nothing.
fn blueprint() -> String {
    let mut out = "// Generated by tools/fetch_gms.sh. Do not edit.\n\nsoong_namespace {}\n".to_owned();
    for entry in BROWSER.into_iter().chain(APPS) {
        // The Google app is a module of vendor/gapps; only its APK is replaced.
        if entry == "priv-app/Velvet" {
            continue;
        }
        let name = entry.rsplit('/').next().unwrap_or(entry);
        // Google's WebView instead of AOSP's, which Google Play cannot update.
        let overrides = match name {
            "WebViewGoogle" => "    overrides: [\"webview\"],\n",
            _ => "",
        };
        out.push_str(&format!(
            "\nandroid_app_import {{\n    name: \"{name}\",\n    apk: \"{entry}/{name}.apk\",\n    \
             presigned: true,\n    preprocessed: true,\n    dex_preopt: {{\n        enabled: false,\n    }},\n\
             {overrides}    product_specific: true,\n}}\n"
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::tests::Folder;

    #[test]
    fn merges_the_allowlist_of_one_package() {
        let image = Folder::new("gms-allowlist");
        let block = |package: &str, names: &[&str]| {
            let entries: String = names.iter().map(|n| format!("<permission name='{n}'/>")).collect();
            format!("<privapp-permissions package='{package}'>{entries}</privapp-permissions>")
        };
        let first = format!(
            "<permissions>{}{}</permissions>",
            block("a", &["P1", "P2"]),
            block("b", &["P3"])
        );
        image.write("etc/permissions/1.xml", first);
        image.write(
            "etc/permissions/2.xml",
            "<permissions><privapp-permissions package='a'><permission name='P2'/>\
             <deny-permission name='P2'/></privapp-permissions></permissions>",
        );
        image.write("etc/permissions/.hidden.xml", "not XML");
        let text = allowlist(&[("a".to_owned(), image.0.clone())]).unwrap();
        let expected = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
            <!-- Generated by tools/fetch_gms.sh from the images the privileged Google apps come from. -->\n\
            <permissions>\n  <privapp-permissions package=\"a\">\n    <permission name=\"P1\" />\n    \
            <permission name=\"P2\" />\n    <deny-permission name=\"P2\" />\n  </privapp-permissions>\n</permissions>\n";
        assert_eq!(text, expected);
    }

    #[test]
    fn refuses_a_wrong_command_line() {
        let run = |args: &[&str]| command(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        for wrong in [&[][..], &["a", "b", "x86"], &["a", "b", "arm64", "c"], &["--help"]] {
            assert_eq!(run(wrong).unwrap_err().code, 2);
        }
    }
}
