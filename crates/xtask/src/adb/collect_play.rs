// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `collect-play`: the Google apps that Google Play has updated on a running WSA-Rust, to integrate
//! them into the next image (port of `scripts/android/collect-play-apps.ps1`).
//!
//! Every WSA-Rust installation is the same device for Google Play (x86_64 with x86, the same density
//! and Android version), so the updates Play delivers to one of them are the ones every user would
//! download in their first minutes. This takes them from a reference installation, bit for bit, the
//! way uupdump takes Windows from Microsoft's servers:
//!
//! 1. every system app whose current code is an update in /data/app (Play services, the Play Store,
//!    Chrome, WebView, YouTube, ...), with all of its APKs (base and splits) and, when the app
//!    extracts its native libraries, the extracted lib/ folders;
//! 2. every newer version of a static shared library the image carries (TrichromeLibrary).
//!
//! Nothing is changed or re-signed. Android verified each update against the signature of the app in
//! the image when Play installed it; play-apps.json records versions, the place in the image and the
//! SHA-256 of every file, and the integration step checks them again.
//!
//! Google Play delivers an app's language splits only for the languages on the device's list, so the
//! reference installation lists every language first (`android/tools/locales/SetLocales.java`, the
//! first language stays the UI's); Play then adds the missing language splits to every app by itself.
//! With fewer than `--min-languages` languages this stops: the image would greet the users of the
//! missing languages with Play's "switching to your language" screen.
//!
//! Needs adb (Google's Platform-Tools) and WSA's developer mode on. Run it after Google Play has
//! finished "Update all" on a clean installation that is signed in.

use super::host::{Android, Host, Machine};
use super::json::Json;
use super::privapp::{self, Listed};
use super::{NEWLINE, SERIAL, is_package_name, number, write};
use crate::args::Args;
use crate::error::{At, Result, fail};
use crate::hash;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Options {
    pub serial: String,
    /// A dated folder is created in it.
    pub out: PathBuf,
    /// Only list what would be collected.
    pub dry_run: bool,
    /// Fewest languages the device must list.
    pub min_languages: usize,
}

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--serial", "--out", "--min-languages"], &["--dry-run"])?;
    let options = Options {
        serial: args.get("--serial").unwrap_or(SERIAL).to_owned(),
        out: args
            .path("--out")
            .unwrap_or_else(|| r"F:\WSA\android-15\inputs\play-apps".into()),
        dry_run: args.has("--dry-run"),
        min_languages: number("--min-languages", args.get("--min-languages"), 70)?,
    };
    collect(&Machine::new()?, &options)
}

/// What Android knows about a package.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Package {
    name: String,
    code_path: String,
    version_code: u64,
    version_name: String,
    flags: String,
}

/// An updated app, and the place of its older version in the image.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    package: String,
    current: Package,
    image_dir: String,
    image_version: u64,
    /// Privileged permissions the image's allowlist does not name.
    privapp_missing: Vec<String>,
}

/// The packages of "dumpsys package packages".
fn read_packages<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Package> {
    let mut list: Vec<Package> = Vec::new();
    for line in lines {
        if let Some((name, _)) = line.strip_prefix("  Package [").and_then(|l| l.split_once("] (")) {
            list.push(Package {
                name: name.to_owned(),
                ..Package::default()
            });
            continue;
        }
        let (Some(current), Some(field)) = (list.last_mut(), line.strip_prefix("    ")) else {
            continue;
        };
        if let Some(path) = field.strip_prefix("codePath=") {
            path.trim().clone_into(&mut current.code_path);
        } else if let Some(code) = field.strip_prefix("versionCode=") {
            let digits = code.find(|c: char| !c.is_ascii_digit()).unwrap_or(code.len());
            current.version_code = code[..digits].parse().unwrap_or(0);
        } else if let Some(name) = field.strip_prefix("versionName=") {
            name.trim().clone_into(&mut current.version_name);
        } else if let Some(flags) = field.strip_prefix("flags=[") {
            let end = flags.rfind(']').unwrap_or(flags.len());
            flags[..end].clone_into(&mut current.flags);
        }
    }
    list
}

/// Whether `word` stands in `text` as a word of its own.
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// Partition and kind of an app's folder in the image, `/product/priv-app/GmsCore`.
fn image_place(dir: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = dir.strip_prefix('/')?.split('/').collect();
    match parts[..] {
        [
            partition @ ("system" | "system_ext" | "product" | "vendor"),
            kind @ ("app" | "priv-app"),
            name,
        ] if !name.is_empty() => Some((partition, kind)),
        _ => None,
    }
}

/// `<name>_<version>`: how Android names the package of a static shared library.
fn library_name(package: &str) -> Option<&str> {
    let (name, version) = package.rsplit_once('_')?;
    let versioned = !name.is_empty() && !version.is_empty() && version.bytes().all(|c| c.is_ascii_digit());
    versioned.then_some(name)
}

/// The order of the script's `Sort-Object`: `_`, then `.`, digits and letters of either case.
fn order(name: &str) -> Vec<(u8, char)> {
    name.chars()
        .map(|c| match c {
            '_' => (0, c),
            '.' => (1, c),
            c => (2, c.to_ascii_lowercase()),
        })
        .collect()
}

/// The updated system apps in "dumpsys package packages", sorted by name. It lists the current
/// packages, then "Hidden system packages:" - the image's versions of the apps that have an update.
fn targets(dump: &str) -> Result<Vec<Target>> {
    let hidden_at = dump
        .lines()
        .position(|line| line.starts_with("Hidden system packages:"))
        .unwrap_or(usize::MAX);
    let packages = read_packages(dump.lines().take(hidden_at));
    let hidden: HashMap<String, Package> = read_packages(dump.lines().skip(hidden_at))
        .into_iter()
        .map(|p| (p.name.clone(), p))
        .collect();

    let mut targets: Vec<Target> = Vec::new();
    for p in packages.iter().filter(|p| p.code_path.starts_with("/data/app/")) {
        let mut target = |package: &str, image: &Package| {
            let target = Target {
                package: package.to_owned(),
                current: p.clone(),
                image_dir: image.code_path.clone(),
                image_version: image.version_code,
                privapp_missing: Vec::new(),
            };
            // Android can hold two newer versions of one library. They would go to the same folder;
            // the newest is the one the updated apps load.
            match targets.iter_mut().find(|t| t.package == package) {
                Some(known) if known.current.version_code >= p.version_code => {}
                Some(known) => *known = target,
                None => targets.push(target),
            }
        };
        if has_word(&p.flags, "UPDATED_SYSTEM_APP")
            && let Some(image) = hidden.get(&p.name)
        {
            target(&p.name, image);
            continue;
        }
        // A static shared library is a package per version ("<name>_<version>"): a newer one from
        // Play replaces the one in the image.
        if let Some(library) = library_name(&p.name) {
            let image = packages
                .iter()
                .find(|i| library_name(&i.name) == Some(library) && image_place(&i.code_path).is_some());
            if let Some(image) = image.filter(|i| p.version_code > i.version_code) {
                target(library, image);
            }
        }
    }
    if targets.is_empty() {
        return Err(fail(
            "No updated system apps: let Google Play finish \"Update all\" first.",
        ));
    }
    for t in &targets {
        if image_place(&t.image_dir).is_none() {
            let (package, dir) = (&t.package, &t.image_dir);
            return Err(fail(format!("{package}: unexpected place in the image: {dir}")));
        }
        // Both go into command lines of Android's shell, and the name into a path here.
        if !is_package_name(&t.package) || t.package.starts_with('.') || t.current.code_path.contains('\'') {
            return Err(fail(format!("{}: unexpected name or folder", t.package)));
        }
    }
    targets.sort_by_key(|t| order(&t.package));
    Ok(targets)
}

/// The privileged permissions of the platform ("android"), in "pm list permissions -f".
fn privileged_permissions(list: &str) -> HashSet<String> {
    let mut privileged = HashSet::new();
    let (mut name, mut owner) = ("", "");
    for line in list.lines() {
        let field = line.trim_start();
        if let Some(permission) = line.strip_prefix("+ permission:") {
            (name, owner) = (permission.trim(), "");
        } else if field.len() == line.len() {
        } else if let Some(package) = field.strip_prefix("package:") {
            owner = package.trim();
        } else if let Some(level) = field.strip_prefix("protectionLevel:")
            && owner == "android"
            && has_word(level, "privileged")
        {
            privileged.insert(name.to_owned());
        }
    }
    privileged
}

/// The permissions a package's current version requests, in "dumpsys package <name>".
fn requested_permissions(dump: &str) -> Vec<String> {
    dump.lines()
        .take_while(|line| !line.starts_with("Hidden system packages:")) // only the current version
        .skip_while(|line| !line.starts_with("    requested permissions:"))
        .skip(1)
        .map_while(|line| {
            let name = line.strip_prefix("      ")?;
            let end = name
                .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                .unwrap_or(name.len());
            (end > 0).then(|| name[..end].to_owned())
        })
        .collect()
}

/// Finds the permissions to allowlist. Android 15 stops the system server at boot when a privileged
/// app in the image requests a privileged permission of the platform ("android") that the allowlist
/// of its partition does not name. Updated apps are exempt, so a newer version may hold permissions
/// the image's allowlist lacks. They are found here, on the device that granted them: requested by
/// the update, privileged, defined by "android", and neither allowed nor denied in
/// `<partition>/etc/permissions`.
fn find_missing_permissions(android: &Android<'_>, targets: &mut [Target]) -> Result<()> {
    let privileged = privileged_permissions(&android.shell("pm list permissions -f")?);
    let mut partitions: BTreeMap<String, Listed> = BTreeMap::new();
    for t in targets {
        let Some((partition, "priv-app")) = image_place(&t.image_dir) else {
            continue;
        };
        if !partitions.contains_key(partition) {
            partitions.insert(partition.to_owned(), allowlists(android, partition)?);
        }
        let listed = partitions[partition].get(&t.package);
        let mut missing = requested_permissions(&android.shell(&format!("dumpsys package {}", t.package))?);
        missing.retain(|p| privileged.contains(p) && !listed.is_some_and(|l| l.contains(p)));
        missing.sort_by_key(|p| order(p));
        missing.dedup();
        t.privapp_missing = missing;
    }
    Ok(())
}

fn allowlists(android: &Android<'_>, partition: &str) -> Result<Listed> {
    let mut listed = Listed::new();
    let files = android.shell(&format!("ls /{partition}/etc/permissions/*.xml 2>/dev/null"))?;
    for file in files.lines().filter(|f| !f.is_empty()) {
        if file.contains('\'') {
            return Err(fail(format!("{file}: unexpected name")));
        }
        let xml = android.shell(&format!("cat '{file}'"))?;
        privapp::read(&xml, &mut listed).map_err(|why| fail(format!("{file}: {why}")))?;
    }
    Ok(listed)
}

/// Where a file of an app goes: `lib/x86_64/libx.so` below `folder`, and never anywhere else.
fn local_path(folder: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = folder.to_owned();
    for part in relative.split('/') {
        if matches!(part, "" | "." | "..") || part.contains(['\\', ':', '\'']) {
            return Err(fail(format!("unexpected file name: {relative}")));
        }
        path.push(part);
    }
    Ok(path)
}

/// Pulls every file of an app; what play-apps.json says about each.
fn pull(android: &Android<'_>, target: &Target, folder: &Path) -> Result<Vec<Json>> {
    fs::create_dir_all(folder).at(folder)?;
    let dir = &target.current.code_path;
    let apks = android.shell(&format!("cd '{dir}' && ls -1 *.apk"))?;
    let libraries = android.shell(&format!(
        "cd '{dir}' && if [ -d lib ]; then find lib -type f -name '*.so'; fi"
    ))?;
    let mut files = Vec::new();
    for relative in apks.lines().chain(libraries.lines()).filter(|f| !f.is_empty()) {
        let local = local_path(folder, relative)?;
        if let Some(parent) = local.parent() {
            fs::create_dir_all(parent).at(parent)?;
        }
        let to = local
            .to_str()
            .ok_or_else(|| fail(format!("{}: not a Unicode path", local.display())))?;
        android.run(&["pull", &format!("{dir}/{relative}"), to])?;
        let (size, sha256) = hash::file(&local)?;
        files.push(Json::Object(vec![
            ("name", Json::text(relative)),
            ("size", Json::Number(size)),
            ("sha256", Json::text(sha256.to_string())),
        ]));
    }
    Ok(files)
}

/// The output of a command that answers with one line.
fn line(text: &str) -> &str {
    text.trim_end_matches(['\r', '\n'])
}

pub fn collect(host: &dyn Host, options: &Options) -> Result<()> {
    let android = Android {
        host,
        serial: &options.serial,
    };
    android.connect()?;
    if line(&android.shell("getprop sys.boot_completed")?) != "1" {
        return Err(fail(format!(
            "Android at {} has not finished starting.",
            options.serial
        )));
    }
    android.run(&["root"])?;
    android.run(&["wait-for-device"])?;
    let languages: Vec<String> = line(&android.shell("settings get system system_locales")?)
        .split(',')
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if languages.len() < options.min_languages {
        return Err(fail(format!(
            "The device lists {} languages; Google Play delivers language splits only for listed ones. \
             List them all first (tools/locales/SetLocales.java), let Play add the splits, then collect.",
            languages.len()
        )));
    }
    let mut targets = targets(&android.shell("dumpsys package packages")?)?;
    find_missing_permissions(&android, &mut targets)?;

    if options.dry_run {
        for t in &targets {
            println!(
                "{:<45} {} -> {} (image {})",
                t.package, t.current.version_name, t.image_dir, t.image_version
            );
            if !t.privapp_missing.is_empty() {
                println!("    not in the allowlist: {}", t.privapp_missing.join(", "));
            }
        }
        return Ok(());
    }
    let folder = options.out.join(host.local_time()?.short_stamp());
    fs::create_dir_all(&folder).at(&folder)?;
    let mut apps = Vec::new();
    for t in &targets {
        let files = pull(&android, t, &folder.join(&t.package))?;
        let extra = match t.privapp_missing.len() {
            0 => String::new(),
            n => format!("  (+{n} privileged permissions)"),
        };
        println!(
            "{:<45} {:<28} {:>3} files  -> {}{extra}",
            t.package,
            t.current.version_name,
            files.len(),
            t.image_dir
        );
        apps.push(Json::Object(vec![
            ("package", Json::text(&t.package)),
            ("versionCode", Json::Number(t.current.version_code)),
            ("versionName", Json::text(&t.current.version_name)),
            ("imageDir", Json::text(&t.image_dir)),
            ("imageVersion", Json::Number(t.image_version)),
            ("privappMissing", Json::texts(&t.privapp_missing)),
            ("files", Json::List(files)),
        ]));
    }

    let property = |name: &str| -> Result<Json> {
        let value = android.shell(&format!("getprop {name}"))?;
        Ok(Json::text(line(&value)))
    };
    let device = Json::Object(vec![
        ("fingerprint", property("ro.build.fingerprint")?),
        ("abis", property("ro.product.cpu.abilist")?),
        ("density", property("ro.sf.lcd_density")?),
        ("languages", Json::texts(&languages)),
    ]);
    let count = apps.len();
    let report = Json::Object(vec![
        ("collected", Json::text(host.local_time()?.iso())),
        ("device", device),
        ("apps", Json::List(apps)),
    ]);
    write(&folder.join("play-apps.json"), &format!("{}{NEWLINE}", report.write()))?;
    println!("Collected {count} apps in {}", folder.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_as_powershell() {
        // The order PowerShell 7.7 gives.
        let sorted = [
            "a_b", "a.b", "a.b.c", "a1b", "aab", "com.b", "com.b_c", "com.b.c", "com.b1", "com.bc", "x.gm_x", "x.gm.x",
            "x.gms",
        ];
        let mut names = sorted;
        names.reverse();
        names.sort_by_key(|n| order(n));
        assert_eq!(names, sorted);
    }

    #[test]
    fn knows_places_and_libraries() {
        assert_eq!(image_place("/product/priv-app/GmsCore"), Some(("product", "priv-app")));
        for dir in [
            "/data/app/x",
            "/product/app",
            "/product/app/",
            "/product/app/x/y",
            "product/app/x",
        ] {
            assert_eq!(image_place(dir), None, "{dir}");
        }
        assert_eq!(
            library_name("com.g.trichromelibrary_677826033"),
            Some("com.g.trichromelibrary")
        );
        for name in ["com.g.x", "com.g_", "_12", "com.g_1a"] {
            assert_eq!(library_name(name), None, "{name}");
        }
    }

    #[test]
    fn files_stay_in_their_folder() {
        let folder = Path::new("x");
        assert_eq!(
            local_path(folder, "lib/a/b.so").unwrap(),
            folder.join("lib").join("a").join("b.so")
        );
        for name in ["../a.apk", "/a", "a//b", "a\\b", "c:a"] {
            assert!(local_path(folder, name).is_err(), "{name}");
        }
    }
}
