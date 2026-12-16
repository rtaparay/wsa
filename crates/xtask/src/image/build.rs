// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Builds the Android system images for WSA and converts them to VHDX (port of `scripts/android/build.sh`).

use super::files::{self, copy, make_dir, repository};
use super::{crates, guest, patches, process};
use crate::error::{At, Result, fail, usage};
use crate::{dex, hash};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// envsetup, lunch and m only exist as functions of bash. Everything comes as an argument: the AOSP
/// folder, the product of `lunch`, the file that gets PRODUCT_OUT, the targets.
const BUILD: &str = r#"
set -eo pipefail
cd "$1"
wsa_lunch=$2 wsa_out=$3
shift 3
wsa_targets=("$@")
set --
source build/envsetup.sh >/dev/null
lunch "$wsa_lunch"
printf '[build] build number %s\n' "$BUILD_NUMBER" >&2
wsa_start=$(date +%s)
m "${wsa_targets[@]}"
printf '[build] build finished in %d min\n' $(( ($(date +%s) - wsa_start) / 60 )) >&2
get_build_var PRODUCT_OUT > "$wsa_out"
"#;

const DEVICE: &str = "device/wsa/wsa_x86_64";

#[derive(Debug)]
struct Options {
    /// The folders as they were given: the programs get them like that.
    aosp: String,
    vendor: Option<String>,
    variant: String,
    targets: Vec<String>,
    product: String,
    build_number: String,
    kernelsu: Option<PathBuf>,
    rust_daemons: bool,
}

impl Options {
    fn new(args: &[String], variable: &dyn Fn(&str) -> Option<String>) -> Result<Self> {
        let arg = |i: usize| args.get(i).filter(|a| !a.is_empty()).cloned();
        let targets = match args.get(3..) {
            Some(targets) if !targets.is_empty() => targets.to_vec(),
            _ => ["systemimage", "systemextimage", "productimage"]
                .map(str::to_owned)
                .to_vec(),
        };
        Ok(Self {
            aosp: arg(0).ok_or_else(|| usage("image <aosp_dir> [vendor_wsa_dir] [variant] [targets...]"))?,
            vendor: arg(1),
            variant: arg(2).unwrap_or_else(|| "userdebug".to_owned()),
            targets,
            product: variable("WSA_PRODUCT").unwrap_or_else(|| "wsa_x86_64".to_owned()),
            // A new fingerprint for every build. Android treats an installation over a different
            // fingerprint as a system update (OTA): default permissions and roles are granted again and
            // packages are scanned again. AOSP's default, "eng.<user>", is the same for every build, so
            // an update of the images kept the permissions of the first installation.
            build_number: variable("BUILD_NUMBER").unwrap_or_else(|| minute(SystemTime::now())),
            kernelsu: variable("KERNELSU_KO").map(PathBuf::from),
            rust_daemons: variable("WSA_RUST_DAEMONS").as_deref() == Some("true"),
        })
    }
}

/// `date -u +%Y%m%d%H%M`.
fn minute(time: SystemTime) -> String {
    let minutes = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 60);
    // Days to a date of the Gregorian calendar, with years that start in March.
    let day = minutes / (24 * 60) + 719_468;
    let era = day / 146_097;
    let of_era = day % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let (hour, minute) = (minutes / 60 % 24, minutes % 60);
    format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}")
}

fn log(text: &str) {
    eprintln!("[build] {text}");
}

/// `image <aosp_dir> [vendor_wsa_dir] [variant] [targets...]`.
pub fn command(args: &[String]) -> Result<()> {
    let o = Options::new(args, &|name| env::var(name).ok().filter(|v| !v.is_empty()))?;
    let android = repository()?.join("android");
    let aosp = Path::new(&o.aosp);
    // The script made the folders of a mistyped name, and stopped only at the first patch.
    if !aosp.join("build/envsetup.sh").is_file() {
        return Err(usage(format!(
            "{} is not an AOSP checkout (no build/envsetup.sh)",
            o.aosp
        )));
    }

    let modules = trees(&o, &android, aosp)?;
    patches::apply(&android.join("patches"), aosp, &log)?;
    translator(&android, aosp)?;
    if o.product.ends_with("_gapps") && !aosp.join("vendor/gapps").is_dir() {
        return Err(fail("[build] vendor/gapps is missing (MindTheGapps, branch vic)"));
    }

    let answer = files::Temporary::new()?;
    let product_out = answer.join("product_out");
    process::run(
        process::command("bash")
            .args(["-c", BUILD, "image", &o.aosp])
            .arg(format!("{}-bp1a-{}", o.product, o.variant))
            .arg(&product_out)
            .args(&o.targets)
            .env("BUILD_NUMBER", &o.build_number),
    )?;
    let out = fs::read_to_string(&product_out).at(&product_out)?;
    disks(aosp, Path::new(out.trim_end_matches('\n')), modules.as_deref())
}

/// Device tree (public) and integration layer (private) into the AOSP tree. The folder of the kernel's
/// USB/IP modules, if the kernel build has them.
fn trees(o: &Options, android: &Path, aosp: &Path) -> Result<Option<PathBuf>> {
    let device = aosp.join(DEVICE);
    make_dir(&aosp.join("device/wsa"))?;
    process::run(
        process::command("rsync")
            .args(["-a", "--delete"])
            .args([
                "--exclude=/common/rust/wsa-proto/src/",
                "--exclude=/wsa_x86_64/nfc/rust/wsa-nci/src/",
            ])
            .arg(format!("{}/device/wsa/", android.display()))
            .arg(format!("{}/device/wsa/", o.aosp)),
    )?;
    // The daemons in Rust take the wire formats from the crate the Windows app uses: Soong builds a copy.
    // And the NFC HAL its controller (the C++ HAL: nfc/NciController.cpp).
    let portable = android.parent().unwrap_or(android).join("crates");
    crates::sync(
        &portable.join("wsa-proto"),
        &aosp.join("device/wsa/common/rust/wsa-proto/src"),
    )?;
    crates::sync(&portable.join("wsa-nci"), &device.join("nfc/rust/wsa-nci/src"))?;
    if o.rust_daemons {
        let makefile = device.join("wsa_common.mk");
        let text = fs::read_to_string(&makefile).at(&makefile)?;
        let text = rust_daemons(&text).ok_or_else(|| usage("[build] WSA_RUST_DAEMONS not found in wsa_common.mk"))?;
        fs::write(&makefile, text).at(&makefile)?;
        log("daemons: Rust");
    }

    // KernelSU-Next mode's kernel module, never kept in git (device/wsa/wsa_x86_64/kernelsu/Android.bp).
    let module = o.kernelsu.as_deref().filter(|m| m.is_file());
    let module =
        module.ok_or_else(|| usage("[build] KERNELSU_KO: kernelsu.ko of the release's kernel build is required"))?;
    copy(module, &device.join("kernelsu/kernelsu.ko"))?;
    log(&format!("kernelsu.ko: {}", files::vermagic(module)?));
    let modules = usb_modules(module)?;
    if let Some(from) = &modules {
        // Soong checks prebuilt sources even when their package is not selected.
        let to = device.join("usbip-modules");
        for name in ["usbip-core.ko", "vhci-hcd.ko"] {
            copy(&from.join(name), &to.join(name))?;
        }
        copy(&to.join("Android.bp.in"), &to.join("Android.bp"))?;
    }

    let vendor = aosp.join("vendor/wsa");
    if let Some(from) = &o.vendor {
        make_dir(&vendor)?;
        process::run(
            process::command("rsync")
                .args(["-a", "--delete"])
                .arg(format!("{from}/"))
                .arg(format!("{}/vendor/wsa/", o.aosp)),
        )?;
        log(&format!("vendor/wsa synced from {from}"));
    } else {
        files::remove(&vendor)?;
        log("no vendor/wsa: plain Android 15 build");
    }
    Ok(modules)
}

/// `wsa_common.mk` with the daemons in Rust; nothing if the variable is not there.
fn rust_daemons(text: &str) -> Option<String> {
    const ON: &str = "WSA_RUST_DAEMONS := true";
    let lines = text.split('\n').map(|line| match line {
        "WSA_RUST_DAEMONS ?= false" => ON,
        other => other,
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    text.split('\n').any(|line| line == ON).then_some(text)
}

/// The folder of the USB/IP modules built with this `kernelsu.ko`, checked against its `SHA256SUMS`.
///
/// Older, standalone kernelsu.ko inputs still build without USB. Never take just one USB module or
/// combine a module from one build with a different kernel from the same release.
fn usb_modules(module: &Path) -> Result<Option<PathBuf>> {
    let real = module.canonicalize().at(module)?;
    let pair = real.parent().unwrap_or(&real).to_owned();
    let sums = fs::read(pair.join("SHA256SUMS")).unwrap_or_default();
    let named = sums
        .split(|b| *b == b'\n')
        .any(|line| line.ends_with(b"  usbip-core.ko") || line.ends_with(b"  vhci-hcd.ko"));
    if !named && !pair.join("usbip-core.ko").exists() && !pair.join("vhci-hcd.ko").exists() {
        return Ok(None);
    }
    if pair.join("kernelsu.ko").canonicalize().ok().as_ref() != Some(&real) {
        return Err(usage("[build] wrong KernelSU module for USB pair"));
    }
    let found = files::sha256sum(&pair, &super::KERNEL_FILES);
    if found.is_ok_and(|found| found.as_bytes() == sums) {
        Ok(Some(pair))
    } else {
        Err(usage("[build] incomplete or mixed kernel and USB/IP modules"))
    }
}

/// Google's ARM64 translator (vendor/ndk_translation, which the Google step puts there), if the tree
/// has it.
fn translator(android: &Path, aosp: &Path) -> Result<()> {
    // Translated code that opens the host linker gets the ARM64 linker (#67); zero-argument JNI calls and
    // CheckMachineIR failures no longer abort (#29); JavaVM calls with a null JNIEnv** get JNI_ERR, as in
    // ART; ARM64 signal handlers get an fpsimd_context (#88); the guest's /proc/self/maps shows only the
    // ARM64 linker (#94); a guest call that changes sp goes on (#99); the guest's /proc/self/auxv gives
    // the ARM64 values (/system/etc/auxv.arm64), so Go libraries do not read MIDR_EL1 (D#117); ARM64 code
    // that calls libnativebridge's state queries gets the host's answer instead of SIGSEGV (#147). A
    // patched file is left as it is; a translator the patches were not made for stops the build.
    let library = aosp.join("vendor/ndk_translation/system/lib64/libndk_translation.so");
    if library.is_file() {
        log(dex::ndk_translation::patch_file(&library)?.trim_end());
    }
    let app_process = aosp.join("vendor/ndk_translation/system/bin/arm64/app_process64");
    if app_process.is_file() {
        guest::app_process64(android, aosp, &app_process, &log)?;
    }
    Ok(())
}

/// The images to VHDX, beside them. `out` is PRODUCT_OUT, relative to the AOSP folder.
fn disks(aosp: &Path, out: &Path, modules: Option<&Path>) -> Result<()> {
    let folder = aosp.join(out);
    for name in ["system", "system_ext", "product"] {
        let (image, disk) = (format!("{name}.img"), format!("{name}.vhdx"));
        if !folder.join(&image).is_file() {
            continue;
        }
        let modules = modules.filter(|_| name == "system_ext");
        for module in modules
            .iter()
            .flat_map(|m| ["usbip-core.ko", "vhci-hcd.ko"].map(|ko| m.join(ko)))
        {
            let built = folder.join("system_ext/etc/usbip");
            let built = built.join(module.file_name().unwrap_or_default());
            if !files::same(&module, &built) {
                return Err(fail(format!("{} and {} differ", module.display(), built.display())));
            }
        }
        // Dynamic VHDX: the file holds only the written blocks, so it is the size of the image.
        // qemu-img's fixed VHDX is twice that size (with block_state_zero=on every payload block
        // starts in the "zero" state and each write appends another one), and with
        // block_state_zero=off Windows refuses to attach it. Hyper-V reads both subformats alike;
        // WSA's own user data disk is dynamic too.
        process::run(
            process::command("qemu-img")
                .args(["convert", "-f", "raw", "-O", "vhdx", "-o", "subformat=dynamic"])
                .args([out.join(&image), out.join(&disk)])
                .current_dir(aosp),
        )?;
        if name == "system_ext" {
            let record = folder.join("system_ext.vhdx.pair");
            if let Some(modules) = modules {
                // `package` checks both sides before producing the catalog inputs.
                let sums = modules.join("SHA256SUMS");
                let sums = fs::read_to_string(&sums).at(&sums)?;
                let kernel = sums.lines().next().unwrap_or_default();
                let text = format!("{}{kernel}\n", files::sha256sum(&folder, &[&disk])?);
                fs::write(&record, text).at(&record)?;
            } else {
                files::remove(&record)?;
            }
        }
        let size = |name: &str| {
            let path = folder.join(name);
            fs::metadata(&path).map(|m| hash::iec(m.len())).at(&path)
        };
        log(&format!("{disk} {} (from {} raw)", size(&disk)?, size(&image)?));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn build_number_is_the_utc_minute() {
        for (seconds, text) in [
            (0, "197001010000"),
            (951_782_399, "200002282359"),
            (951_868_799, "200002292359"),
            (1_797_350_399, "202612151559"),
        ] {
            assert_eq!(minute(UNIX_EPOCH + Duration::from_secs(seconds)), text);
        }
    }

    #[test]
    fn options_and_environment() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let none = |_: &str| None;
        assert_eq!(Options::new(&[], &none).unwrap_err().code, 2);
        let o = Options::new(&args(&["aosp"]), &none).unwrap();
        assert_eq!(
            (o.product.as_str(), o.variant.as_str(), o.vendor),
            ("wsa_x86_64", "userdebug", None)
        );
        assert_eq!(o.targets, ["systemimage", "systemextimage", "productimage"]);
        assert!(!o.rust_daemons && o.kernelsu.is_none() && o.build_number.len() == 12);
        let o = Options::new(&args(&["aosp", "", "user", "a b", "c"]), &|name| {
            Some(format!("{name}!"))
        })
        .unwrap();
        assert_eq!(
            (o.vendor, o.variant.as_str(), o.targets),
            (None, "user", args(&["a b", "c"]))
        );
        assert_eq!(o.product, "WSA_PRODUCT!");
        assert_eq!(o.build_number, "BUILD_NUMBER!");
    }

    #[test]
    fn the_switch_of_the_daemons() {
        let on = rust_daemons("# x\nWSA_RUST_DAEMONS ?= false\nifeq ($(WSA_RUST_DAEMONS),true)\n").unwrap();
        assert_eq!(on, "# x\nWSA_RUST_DAEMONS := true\nifeq ($(WSA_RUST_DAEMONS),true)\n");
        assert_eq!(rust_daemons(&on).as_ref(), Some(&on));
        assert_eq!(rust_daemons("WSA_RUST_DAEMONS ?= false # no\n"), None);
    }

    #[test]
    fn usb_modules_come_whole_or_not_at_all() {
        let folder = files::Temporary::new().unwrap();
        let write = |name: &str, text: &str| fs::write(folder.join(name), text).unwrap();
        let module = folder.join("kernelsu.ko");
        write("kernelsu.ko", "k");
        assert_eq!(usb_modules(&module).unwrap(), None);
        write("usbip-core.ko", "u");
        assert_eq!(usb_modules(&module).unwrap_err().code, 2);
        write("vhci-hcd.ko", "v");
        write("kernel", "K");
        write(
            "SHA256SUMS",
            &files::sha256sum(&folder, &super::super::KERNEL_FILES).unwrap(),
        );
        assert_eq!(usb_modules(&module).unwrap(), Some(folder.canonicalize().unwrap()));
        write("other.ko", "k");
        assert!(usb_modules(&folder.join("other.ko")).is_err());
        write("kernel", "another");
        assert!(usb_modules(&module).is_err());
        // A list that names them asks for them.
        for name in ["usbip-core.ko", "vhci-hcd.ko"] {
            files::remove(&folder.join(name)).unwrap();
        }
        assert!(usb_modules(&module).is_err());
    }
}
