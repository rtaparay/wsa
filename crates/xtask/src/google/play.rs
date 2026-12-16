// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask integrate-play`: integrates the Google apps collected from Google Play into the Google
//! Play variant's images, so a new installation starts with this month's versions instead of downloading
//! them in its first minutes (port of `integrate-play-apps.sh`).
//!
//! The collected folder holds `play-apps.json` and one folder per app with its APKs (base and splits) and
//! extracted native libraries, exactly as Android installed them from Google Play. They are installed
//! unchanged (prebuilt_root: copied, never re-signed or re-aligned) to the folder the image's version used
//! (e.g. /product/priv-app/GmsCore), and the image's version is left out (overrides). Google Play keeps
//! updating them, since the signature is Google's own.
//!
//! Checked here: the size and SHA-256 of every file, the signing certificate (the same as the image's
//! version), exactly one base APK per app, and that Chrome and WebView load the Trichrome library the
//! image carries. Privileged permissions the new versions hold and the image's allowlist does not name
//! (found on the device when the apps were collected) are allowlisted, since Android 15 stops the system
//! server at boot for any that are missing.
//!
//! Output: `vendor/google_apps/play` (Android.bp, play.mk, the files), included by wsa_x86_64_gapps.mk
//! when present. An unchanged input leaves it untouched.

use crate::error::{At, Result, fail};
use crate::google::files::{self, Temporary, is_executable, make_dirs, read_mark, remove, write};
use crate::google::xml::Element;
use crate::google::{badging, run};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wsa_apk::{Method, ZipArchive};
use wsa_manifest::json::{self, Value};

const ANDROID_SDK: u32 = 35; // Android 15
const TRICHROME: &str = "com.google.android.trichromelibrary";

fn log(text: &str) {
    eprintln!("[play] {text}");
}

pub fn command(args: &[String]) -> Result<()> {
    let args = crate::google::positional(args, 2, 2, "integrate-play <aosp_dir> <collected_dir>")?;
    crate::google::only_on_linux("integrate-play")?;
    let path = |text: &str| fs::canonicalize(text).at(Path::new(text));
    integrate(&path(args[0])?, &path(args[1])?)
}

fn integrate(aosp: &Path, collected: &Path) -> Result<()> {
    let target = aosp.join("vendor/google_apps/play");
    let host = aosp.join("out/host/linux-x86/bin");
    let list = collected.join("play-apps.json");
    if !list.is_file() {
        return Err(fail(format!("no play-apps.json in {}", collected.display())));
    }
    let (aapt2, zipalign) = (host.join("aapt2"), host.join("zipalign"));
    if !is_executable(&aapt2) || !is_executable(&zipalign) {
        return Err(fail("build the host tools first: m aapt2 zipalign"));
    }
    let stamp = crate::hash::file(&list)?.1.to_hex();
    let name = collected.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mark = target.join("source.txt");
    if read_mark(&mark) == stamp && target.join("expected.txt").is_file() {
        log(&format!("unchanged ({name})"));
        return clean_staging(aosp, &target);
    }
    // Generated next to the output and synchronised by content: files that come out the same keep
    // their time, so an unchanged Android.bp does not make Soong regenerate (about 20 minutes).
    let new = Temporary(aosp.join("vendor/google_apps/play.new"));
    remove(&new.0)?;
    make_dirs(&new.0)?;

    let text = fs::read(&list).at(&list)?;
    let apps = json::parse(&text).map_err(|e| fail(format!("{}: {e}", list.display())))?;
    let mut tools = Tools {
        aapt2,
        zipalign,
        apksigner: apksigner(aosp, &host)?,
        signers: HashMap::new(),
    };
    let play = Play::collect(&apps, collected, aosp, &new.0, &mut tools)?;
    play.write(&new.0, &name)?;
    log(&format!("{} apps integrated", play.modules.len()));

    // The stamp goes away first and comes back last: an output that was only half written must not
    // pass for a finished one.
    make_dirs(&target)?;
    remove(&mark)?;
    files::synchronise(&new.0, &target)?;
    write(&mark, &format!("{stamp}\n"))?;
    drop(new);
    clean_staging(aosp, &target)
}

/// The build's staging folders (out/target/product/<device>/<partition>) keep the files of every module
/// ever installed: Make does not remove what an overridden module installed in an earlier build. Left
/// there, the image's old APK sits next to the new base.apk - two base APKs in one folder, which the
/// package manager rejects, so the app would be missing. Every folder an integrated app owns is therefore
/// reduced to exactly its files, and the folder of a module left out (dropped.txt) is removed, on every
/// run.
fn clean_staging(aosp: &Path, target: &Path) -> Result<()> {
    let lines = |name: &str| -> Result<Vec<String>> {
        let path = target.join(name);
        let text = fs::read_to_string(&path).at(&path)?;
        let lines: Vec<String> = text.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
        // Folders are removed by these names: only those this command writes.
        match lines.iter().find(|line| !line.split('/').all(is_component)) {
            Some(line) => Err(fail(format!("{}: not a path: {line}", path.display()))),
            None => Ok(lines),
        }
    };
    let expected: HashSet<String> = lines("expected.txt")?.into_iter().collect();
    let (dropped, owned) = (lines("dropped.txt")?, lines("folders.txt")?);
    for product in files::matching(&aosp.join("out/target/product"), "", "")? {
        for folder in &dropped {
            let path = product.join(folder);
            if path.is_dir() {
                remove(&path)?;
                log(&format!("removed {folder} (left out)"));
            }
        }
        for folder in &owned {
            let path = product.join(folder);
            if !path.is_dir() {
                continue;
            }
            for file in files::regular_files(&path)? {
                let inside = file.strip_prefix(&product).unwrap_or(&file);
                let parts: Vec<_> = inside.iter().map(|part| part.to_string_lossy()).collect();
                let name = parts.join("/");
                if !expected.contains(&name) {
                    remove(&file)?;
                    log(&format!("removed {name} (not part of the integrated app)"));
                }
            }
        }
    }
    Ok(())
}

/// A name that is one component of a path, and can stand between quotes in Android.bp.
fn is_component(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(|c: char| c.is_control() || "/\\\"".contains(c))
}

/// GNU `sort -V` for the paths of one program: runs of digits compare as numbers.
fn by_version(a: &str, b: &str) -> Ordering {
    let split = |text: &str| {
        let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        let (number, rest) = text.split_at(digits);
        let number = number.trim_start_matches('0');
        let end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let (word, rest) = rest.split_at(end);
        ((number.len(), number.to_owned()), word.to_owned(), rest.to_owned())
    };
    let (mut x, mut y) = (a.to_owned(), b.to_owned());
    while !x.is_empty() || !y.is_empty() {
        let ((n, word, rest), (m, other, remaining)) = (split(&x), split(&y));
        let order = n.cmp(&m).then(word.cmp(&other));
        if order != Ordering::Equal {
            return order;
        }
        (x, y) = (rest, remaining);
    }
    a.cmp(b)
}

/// The newest of the paths, by the version in them.
fn newest(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths
        .into_iter()
        .max_by(|a, b| by_version(&a.to_string_lossy(), &b.to_string_lossy()))
}

/// apksigner: the AOSP host build's, or the SDK's jar with AOSP's JDK.
fn apksigner(aosp: &Path, host: &Path) -> Result<Vec<OsString>> {
    let built = host.join("apksigner");
    if is_executable(&built) {
        return Ok(vec![built.into()]);
    }
    let mut jars = vec![aosp.join("prebuilts/sdk/tools/lib/apksigner.jar")];
    // A Windows user's folder may not be readable: its SDK is left out then.
    for user in files::matching(Path::new("/mnt/c/Users"), "", "").unwrap_or_default() {
        let sdk = user.join("AppData/Local/Android/Sdk/build-tools");
        let versions = files::matching(&sdk, "", "").unwrap_or_default();
        jars.extend(versions.into_iter().map(|version| version.join("lib/apksigner.jar")));
    }
    jars.retain(|jar| jar.is_file());
    let mut javas: Vec<PathBuf> = files::matching(&aosp.join("prebuilts/jdk"), "jdk", "")?
        .into_iter()
        .map(|jdk| jdk.join("linux-x86/bin/java"))
        .collect();
    javas.retain(|java| java.is_file());
    match (newest(jars), newest(javas)) {
        (Some(jar), Some(java)) => Ok(vec![java.into(), "-jar".into(), jar.into()]),
        _ => Err(fail("no apksigner (m apksigner, or Google's SDK build-tools)")),
    }
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

const DIGEST: &str = "certificate SHA-256 digest: ";

/// The certificate of `apksigner verify --print-certs` that counts on Android 15.
///
/// apksigner names a signer "Signer #1" (v1/v2/v3), or "Signer (minSdkVersion=a, maxSdkVersion=b)" when
/// the signers differ by platform version (v3.1 key rotation, apps signed with v3 only); then the one
/// whose range holds Android 15 counts.
fn signer_of(certs: &str) -> Option<&str> {
    let digest = |text: &'_ str| text.get(..64).is_some_and(is_digest);
    let ranged = certs.lines().find_map(|line| {
        let rest = line.strip_prefix("Signer (minSdkVersion=")?;
        let (low, rest) = rest.split_once(", maxSdkVersion=")?;
        let (high, rest) = rest.split_once(") ")?;
        let sum = rest.strip_prefix(DIGEST).filter(|sum| digest(sum))?;
        let range = low.parse::<u32>().ok()?..=high.parse::<u32>().ok()?;
        range.contains(&ANDROID_SDK).then(|| &sum[..64])
    });
    ranged.or_else(|| {
        certs.lines().find_map(|line| {
            let sum = line.strip_prefix("Signer #1 ")?.strip_prefix(DIGEST)?;
            digest(sum).then(|| &sum[..64])
        })
    })
}

/// Every certificate a text of apksigner names.
fn digests(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices(DIGEST)
        .filter_map(|(at, label)| text[at + label.len()..].get(..64))
        .filter(|sum| is_digest(sum))
}

#[derive(Debug)]
struct Tools {
    aapt2: PathBuf,
    zipalign: PathBuf,
    /// The program with its first arguments.
    apksigner: Vec<OsString>,
    /// One apksigner run (a JVM) per APK.
    signers: HashMap<PathBuf, String>,
}

impl Tools {
    fn badging(&self, apk: &Path) -> Result<String> {
        run::badging(&self.aapt2, apk)
    }

    /// The signing certificate (SHA-256) Android 15 uses for the app, after checking the APK.
    fn signer(&mut self, apk: &Path) -> Result<String> {
        if let Some(known) = self.signers.get(apk) {
            return Ok(known.clone());
        }
        let output = run::output(run::command(&self.apksigner).args(["verify", "--print-certs"]).arg(apk))?;
        let (certs, errors) = (
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        let apk_name = apk.display();
        if !output.status.success() {
            let why = if errors.is_empty() { certs } else { errors };
            return Err(fail(format!("{apk_name}: signature does not verify: {}", why.trim())));
        }
        let signer = signer_of(&certs)
            .ok_or_else(|| fail(format!("{apk_name}: no signer certificate for Android {ANDROID_SDK}")))?
            .to_owned();
        self.signers.insert(apk.to_owned(), signer.clone());
        Ok(signer)
    }

    /// Android accepts an update signed by the same key or by a successor in its lineage: every
    /// certificate the app was ever signed with (APK Signature Scheme v3 key rotation).
    fn same_app_signer(&mut self, old: &Path, new: &Path) -> Result<bool> {
        let old = self.signer(old)?;
        if self.signer(new)? == old {
            return Ok(true);
        }
        let mut command = run::command(&self.apksigner);
        let output = run::output(command.args(["lineage", "--in"]).arg(new).arg("--print-certs"))?;
        let lineage = String::from_utf8_lossy(&output.stdout);
        Ok(output.status.success() && digests(&lineage).any(|digest| digest == old))
    }

    /// What Soong's check_prebuilt_presigned_apk.py finds in an unchanged ("preprocessed") APK: zip
    /// alignment, compressed JNI libraries, compressed dex in a privileged app (Android uncompresses
    /// privileged apps' dex). Soong refuses skip_preprocessed_apk_checks on an APK without issues, so the
    /// property is set exactly when there are some.
    fn preprocessed_issues(&self, apk: &Path, privileged: bool) -> Result<bool> {
        let aligned = Command::new(&self.zipalign)
            .args(["-c", "-p", "4"])
            .arg(apk)
            .stdout(Stdio::null())
            .status()
            .at(&self.zipalign)?;
        if !aligned.success() {
            return Ok(true);
        }
        let zip = ZipArchive::new(fs::File::open(apk).at(apk)?).map_err(|e| fail(format!("{}: {e}", apk.display())))?;
        Ok(zip
            .entries()
            .iter()
            .any(|e| e.method != Method::Stored && must_be_stored(&e.name, privileged)))
    }
}

fn must_be_stored(name: &str, privileged: bool) -> bool {
    (name.starts_with("lib/") && name.ends_with(".so")) || (privileged && name.ends_with(".dex"))
}

/// The image's version of the app: our vendor/google_apps or MindTheGapps' vendor/gapps.
fn image_apk(aosp: &Path, kind: &str, module: &str) -> Result<Option<PathBuf>> {
    let apk = format!("{kind}/{module}/{module}.apk");
    let ours = aosp.join("vendor/google_apps").join(&apk);
    if ours.exists() {
        return Ok(Some(ours));
    }
    let mut left = vec![aosp.join("vendor/gapps")];
    while let Some(folder) = left.pop() {
        if folder.join(&apk).exists() {
            return Ok(Some(folder.join(&apk)));
        }
        let mut inner = files::matching(&folder, "", "")?;
        inner.retain(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()));
        left.extend(inner.into_iter().rev());
    }
    Ok(None)
}

/// The property of a module that puts it in a partition; none for `system`.
fn partition_flag(partition: &str) -> Option<&'static str> {
    match partition {
        "system_ext" => Some("system_ext_specific"),
        "product" => Some("product_specific"),
        "vendor" => Some("vendor"),
        _ => None,
    }
}

fn quoted(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
    format!("[{}]", items.join(", "))
}

#[derive(Debug)]
struct Module {
    name: String,
    partition: String,
    kind: String,
    folder: String,
    /// The splits and libraries: where they are, and where they go in the partition.
    srcs: Vec<String>,
    dsts: Vec<String>,
    overrides: Vec<String>,
    skip_checks: bool,
}

impl Module {
    fn privileged(&self) -> bool {
        self.kind == "priv-app"
    }

    fn flag(&self) -> String {
        partition_flag(&self.partition).map_or(String::new(), |flag| format!("    {flag}: true,\n"))
    }
}

/// The libraries an app loads and the version it needs of each.
type Needs = Vec<(String, String)>;

fn needs(badging: &str) -> Needs {
    let owned = |(name, version): (&str, &str)| (name.to_owned(), version.to_owned());
    badging::uses_static_libraries(badging).into_iter().map(owned).collect()
}

#[derive(Debug, Default)]
struct Play {
    modules: Vec<Module>,
    /// Partition, package, the privileged permissions its allowlist lacks.
    allowlists: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Versions of the packages and static libraries integrated.
    versions: HashMap<String, String>,
    uses: Vec<(String, Needs)>,
}

/// A member of an app in play-apps.json that must be text.
fn text<'a>(app: &'a Value, name: &str) -> Result<&'a str> {
    app.get(name)
        .string()
        .ok_or_else(|| fail(format!("play-apps.json: an app or file without \"{name}\"")))
}

/// `/<partition>/<app|priv-app>/<folder>`.
fn image_place(image_dir: &str) -> Option<(&str, &str, &str)> {
    let mut parts = image_dir.strip_prefix('/')?.split('/');
    let (partition, kind, folder) = (parts.next()?, parts.next()?, parts.next()?);
    let known = matches!(partition, "system" | "system_ext" | "product" | "vendor")
        && matches!(kind, "app" | "priv-app")
        && is_component(folder)
        && parts.next().is_none();
    known.then_some((partition, kind, folder))
}

fn is_base(name: &str) -> bool {
    name.ends_with(".apk") && !name.contains('/') && !name.starts_with("split_")
}

impl Play {
    /// Checks every app and puts its files in `out`.
    fn collect(json: &Value, collected: &Path, aosp: &Path, out: &Path, tools: &mut Tools) -> Result<Self> {
        let Value::Array(apps) = json.get("apps") else {
            return Err(fail("play-apps.json: no apps"));
        };
        let mut play = Self::default();
        for app in apps {
            play.app(app, collected, aosp, out, tools)?;
        }
        play.trichrome(aosp, tools)?;
        Ok(play)
    }

    fn app(&mut self, app: &Value, collected: &Path, aosp: &Path, out: &Path, tools: &mut Tools) -> Result<()> {
        let (package, image_dir) = (text(app, "package")?, text(app, "imageDir")?);
        if !is_component(package) {
            return Err(fail(format!("play-apps.json: not a package name: {package}")));
        }
        let (partition, kind, folder) = image_place(image_dir)
            .ok_or_else(|| fail(format!("{package}: unexpected place in the image: {image_dir}")))?;
        // The base APK goes through android_app_import: Make honours "overrides" only for app modules
        // (PACKAGES.<name>.OVERRIDES), and an overridden module installed anyway would put its own base
        // APK next to this one. It installs <kind>/<name>/<name>.apk; the splits and libraries go to the
        // same folder through prebuilt_root.
        let name = format!("{folder}Play");
        let files = app.get("files").items();
        let names = files.iter().map(|f| text(f, "name")).collect::<Result<Vec<_>>>()?;
        // Before anything is linked: the second base APK would be written over the first one.
        let bases: Vec<String> = names.iter().filter(|n| is_base(n)).map(|n| format!("'{n}'")).collect();
        if bases.len() != 1 {
            let found = match bases.as_slice() {
                [] => "none".to_owned(),
                bases => format!("[{}]", bases.join(", ")),
            };
            return Err(fail(format!("{package}: expected one base APK, found {found}")));
        }
        let copies = out.join(folder);
        fs::create_dir(&copies).at(&copies)?;
        let (mut srcs, mut dsts) = (Vec::new(), Vec::new());
        for (file, rel) in files.iter().zip(&names) {
            if !rel.split('/').all(is_component) {
                return Err(fail(format!("{package}: not a file name: {rel}")));
            }
            let path = collected.join(package).join(rel);
            let size = path.is_file().then(|| fs::metadata(&path).map(|m| m.len()));
            let same = match size {
                Some(Ok(size)) if file.get("size").uint() == Some(size) => {
                    file.get("sha256").string() == Some(&crate::hash::file(&path)?.1.to_hex())
                }
                _ => false,
            };
            if !same {
                return Err(fail(format!("{package}: {rel} differs from play-apps.json")));
            }
            let installed = if is_base(rel) { "base.apk" } else { rel };
            let to = copies.join(installed);
            make_dirs(to.parent().unwrap_or(&copies))?;
            if to.exists() {
                return Err(fail(format!("{package}: {rel} is in play-apps.json twice")));
            }
            // Same disk: no second copy of the APKs.
            if fs::hard_link(&path, &to).is_err() {
                files::copy(&path, &to)?;
            }
            if !is_base(rel) {
                srcs.push(format!("{folder}/{installed}"));
                dsts.push(format!("{kind}/{name}/{installed}"));
            }
        }
        let base = copies.join("base.apk");
        let signer = tools.signer(&base)?;
        for apk in files::matching(&copies, "", ".apk")? {
            if tools.signer(&apk)? != signer {
                let rel = apk.file_name().unwrap_or_default().display();
                return Err(fail(format!(
                    "{package}: {rel} is signed by another certificate than its base APK"
                )));
            }
        }
        let old = image_apk(aosp, kind, folder)?.ok_or_else(|| {
            fail(format!(
                "{package}: the image's version ({image_dir}) was not found under vendor/"
            ))
        })?;
        if !tools.same_app_signer(&old, &base)? {
            return Err(fail(format!(
                "{package}: not signed by the image's version's key or a successor of it"
            )));
        }
        let info = tools.badging(&base)?;
        let code = badging::version_code(&info).ok_or_else(|| fail(format!("{package}: aapt2 finds no version")))?;
        self.versions.insert(package.to_owned(), code.to_owned());
        if let Some((library, version)) = badging::static_library(&info) {
            self.versions.insert(library.to_owned(), version.to_owned());
        }
        self.uses.push((package.to_owned(), needs(&info)));
        let mut overrides = vec![folder.to_owned()];
        if package == "com.google.android.webview" {
            overrides.push("webview".to_owned());
        }
        let missing = self.missing_permissions(app, package)?;
        if !missing.is_empty() {
            let packages = self.allowlists.entry(partition.to_owned()).or_default();
            packages.insert(package.to_owned(), missing);
        }
        log(&format!(
            "{package:<40} {:<28} {:>3} files -> /{partition}/{kind}/{name}",
            text(app, "versionName")?,
            srcs.len() + 1
        ));
        self.modules.push(Module {
            skip_checks: tools.preprocessed_issues(&base, kind == "priv-app")?,
            name,
            partition: partition.to_owned(),
            kind: kind.to_owned(),
            folder: folder.to_owned(),
            srcs,
            dsts,
            overrides,
        });
        Ok(())
    }

    fn missing_permissions(&self, app: &Value, package: &str) -> Result<Vec<String>> {
        let wrong = || fail(format!("{package}: privappMissing is not a list of permissions"));
        match app.get("privappMissing") {
            Value::Null => Ok(Vec::new()),
            Value::Array(names) => names
                .iter()
                .map(|name| name.string().map(str::to_owned).ok_or_else(wrong))
                .collect(),
            _ => Err(wrong()),
        }
    }

    /// Chrome and WebView load the Trichrome library of exactly their own version: either the one
    /// integrated here or the image's. The image's apps that stay (not collected) count as well.
    fn trichrome(&mut self, aosp: &Path, tools: &Tools) -> Result<()> {
        for (module, package) in [
            ("Chrome", "com.android.chrome"),
            ("WebViewGoogle", "com.google.android.webview"),
        ] {
            if self.uses.iter().all(|(user, _)| user != package)
                && let Some(old) = image_apk(aosp, "app", module)?
            {
                self.uses.push((package.to_owned(), needs(&tools.badging(&old)?)));
            }
        }
        // A library no app loads any more (Chrome and WebView from Google Play stand alone) leaves the
        // image instead of staying there unused.
        let needed = self
            .uses
            .iter()
            .flat_map(|(_, needs)| needs)
            .any(|(name, _)| name == TRICHROME);
        if !needed
            && !self.versions.contains_key(TRICHROME)
            && let Some(module) = self
                .modules
                .iter_mut()
                .find(|m| matches!(m.name.as_str(), "ChromePlay" | "WebViewGooglePlay"))
        {
            module.overrides.push("TrichromeLibrary".to_owned());
            log("TrichromeLibrary: no app uses it any more, left out");
        }
        for (package, needs) in &self.uses {
            for (library, version) in needs {
                let mut have = self.versions.get(library).cloned();
                let image = aosp.join("vendor/google_apps/app/TrichromeLibrary/TrichromeLibrary.apk");
                if have.is_none() && image.exists() {
                    let info = tools.badging(&image)?;
                    have = badging::static_library(&info).map(|(_, version)| version.to_owned());
                }
                if have.as_ref() != Some(version) {
                    let have = have.as_deref().unwrap_or("none");
                    return Err(fail(format!(
                        "{package} needs {library} {version}, the image would carry {have}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Writes the makefiles, the allowlists and the lists `clean_staging` works with. The generated
    /// comments stay as the script wrote them: another Android.bp makes Soong regenerate.
    fn write(&self, out: &Path, source: &str) -> Result<()> {
        let mut bp = format!("// Generated by tools/integrate-play-apps.sh from {source}. Do not edit.\n");
        let mut names = Vec::new();
        for m in &self.modules {
            let Module { name, folder, .. } = m;
            names.push(name.clone());
            bp.push_str(&format!(
                "\nandroid_app_import {{\n    name: \"{name}\",\n    apk: \"{folder}/base.apk\",\n    \
                 presigned: true,\n    preprocessed: true,\n{}    dex_preopt: {{\n        enabled: false,\n    }},\n\
                 {}    overrides: {},\n{}}}\n",
                if m.skip_checks {
                    "    skip_preprocessed_apk_checks: true,\n"
                } else {
                    ""
                },
                if m.privileged() { "    privileged: true,\n" } else { "" },
                quoted(&m.overrides),
                m.flag(),
            ));
            if !m.srcs.is_empty() {
                names.push(format!("{name}Splits"));
                bp.push_str(&format!(
                    "\nprebuilt_root {{\n    name: \"{name}Splits\",\n    srcs: {},\n    dsts: {},\n{}}}\n",
                    quoted(&m.srcs),
                    quoted(&m.dsts),
                    m.flag(),
                ));
            }
        }
        for (partition, packages) in &self.allowlists {
            let name = format!("privapp-permissions-wsa-rust-play-{}", partition.replace('_', "-"));
            write(&out.join(format!("{name}.xml")), &allowlist(packages))?;
            let flag = partition_flag(partition).map_or(String::new(), |flag| format!("    {flag}: true,\n"));
            bp.push_str(&format!(
                "\nprebuilt_etc {{\n    name: \"{name}\",\n    src: \"{name}.xml\",\n    \
                 filename_from_src: true,\n    sub_dir: \"permissions\",\n{flag}}}\n"
            ));
            names.push(name);
        }
        write(&out.join("Android.bp"), &bp)?;
        let names: Vec<String> = names.iter().map(|name| format!("    {name}")).collect();
        write(
            &out.join("play.mk"),
            &format!(
                "# Generated by tools/integrate-play-apps.sh. Do not edit.\nPRODUCT_PACKAGES += \\\n{}\n",
                names.join(" \\\n")
            ),
        )?;
        // What the staging folders may hold (see clean_staging): every installed file of the integrated
        // apps, their folders, and the folders of modules left out.
        let (mut expected, mut folders, mut dropped) = (String::new(), String::new(), String::new());
        for m in &self.modules {
            let Module {
                name,
                partition,
                kind,
                folder,
                ..
            } = m;
            expected.push_str(&format!("{partition}/{kind}/{name}/{name}.apk\n"));
            for file in &m.dsts {
                expected.push_str(&format!("{partition}/{file}\n"));
            }
            folders.push_str(&format!("{partition}/{kind}/{name}\n"));
            dropped.push_str(&format!("{partition}/{kind}/{folder}\n"));
        }
        if self
            .modules
            .iter()
            .any(|m| m.overrides.iter().any(|o| o == "TrichromeLibrary"))
        {
            dropped.push_str("product/app/TrichromeLibrary\n");
        }
        write(&out.join("expected.txt"), &expected)?;
        write(&out.join("folders.txt"), &folders)?;
        write(&out.join("dropped.txt"), &dropped)
    }
}

fn allowlist(packages: &BTreeMap<String, Vec<String>>) -> String {
    let mut root = Element::new("permissions");
    for (package, permissions) in packages {
        let mut block = Element::new("privapp-permissions").with("package", package);
        let entry = |name: &String| Element::new("permission").with("name", name);
        block.children.extend(permissions.iter().map(entry));
        root.children.push(block);
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <!-- Generated by tools/integrate-play-apps.sh: privileged permissions the Google Play\n     \
         versions hold that the image's allowlist does not name. -->\n{}\n",
        root.text()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::tests::Folder;

    #[test]
    fn picks_the_signer_of_android_15() {
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let numbered = format!(
            "Signer #1 certificate DN: CN=Android\nSigner #1 certificate SHA-256 digest: {a}\r\n\
             Signer #1 certificate SHA-1 digest: 1234\nSigner #2 certificate SHA-256 digest: {b}\n"
        );
        assert_eq!(signer_of(&numbered), Some(a.as_str()));
        let ranged = format!(
            "Signer (minSdkVersion=24, maxSdkVersion=32) certificate SHA-256 digest: {a}\n\
             Signer (minSdkVersion=33, maxSdkVersion=2147483647) certificate SHA-256 digest: {b}\n\
             Signer #1 certificate SHA-256 digest: {c}\n"
        );
        assert_eq!(signer_of(&ranged), Some(b.as_str()));
        assert_eq!(digests(&ranged).collect::<Vec<_>>(), [&a, &b, &c]);
        let past = format!("Signer (minSdkVersion=24, maxSdkVersion=32) certificate SHA-256 digest: {a}\n");
        assert_eq!(signer_of(&past), None);
        assert_eq!(signer_of("Signer #1 certificate SHA-256 digest: 12\n"), None);
    }

    #[test]
    fn sorts_versions() {
        let mut versions = ["b/9.0.0/x", "b/35.0.0/x", "b/35.0.0-rc1/x", "b/34.0.10/x", "b/34.0.9/x"];
        versions.sort_by(|a, b| by_version(a, b));
        assert_eq!(versions[0], "b/9.0.0/x");
        assert_eq!(versions[1..3], ["b/34.0.9/x", "b/34.0.10/x"]);
    }

    #[test]
    fn places_in_the_image() {
        assert_eq!(
            image_place("/product/priv-app/GmsCore"),
            Some(("product", "priv-app", "GmsCore"))
        );
        for wrong in [
            "/data/app/x",
            "product/app/x",
            "/product/app",
            "/product/app/",
            "/product/app/..",
            "/product/app/a/b",
            "/product/app/a\"b",
        ] {
            assert_eq!(image_place(wrong), None, "{wrong}");
        }
        assert!(is_base("base.apk") && is_base("com.google.android.gms.apk"));
        assert!(!is_base("split_config.x86_64.apk") && !is_base("lib/x/base.apk"));
    }

    #[test]
    fn only_expected_files_stay_in_staging() {
        let aosp = Folder::new("play-staging");
        let target = aosp.0.join("play");
        aosp.write(
            "play/expected.txt",
            "product/app/APlay/APlay.apk\nproduct/app/APlay/lib/x.so\n",
        );
        aosp.write("play/folders.txt", "product/app/APlay\nproduct/app/Absent\n");
        aosp.write("play/dropped.txt", "product/app/A\n");
        let staging = "out/target/product/wsa/product/app";
        for name in [
            "APlay/APlay.apk",
            "APlay/lib/x.so",
            "APlay/lib/y.so",
            "APlay/A.apk",
            "A/A.apk",
            "B/B.apk",
        ] {
            aosp.write(&format!("{staging}/{name}"), "x");
        }
        clean_staging(&aosp.0, &target).unwrap();
        let left = files::regular_files(&aosp.0.join(staging)).unwrap();
        let names = ["APlay/APlay.apk", "APlay/lib/x.so", "B/B.apk"].map(|name| aosp.0.join(staging).join(name));
        let set = |paths: &[PathBuf]| paths.iter().cloned().collect::<HashSet<_>>();
        assert_eq!(set(&left), set(&names));
        assert!(!aosp.0.join(staging).join("A").exists());

        aosp.write("play/dropped.txt", "product/app/..\n");
        assert!(clean_staging(&aosp.0, &target).is_err());
        assert!(aosp.0.join(staging).join("B/B.apk").exists());
    }

    #[test]
    fn unchanged_files_keep_their_time() {
        let folder = Folder::new("play-synchronise");
        for (name, text) in [
            ("a", "same"),
            ("b/c", "new"),
            ("d", "a file now"),
            ("e/f", "a folder now"),
        ] {
            folder.write(&format!("from/{name}"), text);
        }
        for (name, text) in [
            ("a", "same"),
            ("b/c", "old"),
            ("b/gone", "x"),
            ("gone/x", "x"),
            ("d/x", "x"),
            ("e", "x"),
        ] {
            folder.write(&format!("to/{name}"), text);
        }
        let (from, to) = (folder.0.join("from"), folder.0.join("to"));
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let file = fs::OpenOptions::new().write(true).open(to.join("a")).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        files::synchronise(&from, &to).unwrap();
        let tree = |root: &Path| -> Vec<(PathBuf, Vec<u8>)> {
            let files = files::regular_files(root).unwrap();
            let relative = |p: &PathBuf| p.strip_prefix(root).unwrap().to_owned();
            files.iter().map(|p| (relative(p), fs::read(p).unwrap())).collect()
        };
        assert_eq!(tree(&from), tree(&to));
        assert!(!to.join("gone").exists());
        assert_eq!(fs::metadata(to.join("a")).unwrap().modified().unwrap(), old);
    }
}
