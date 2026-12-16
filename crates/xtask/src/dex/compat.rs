// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Static API compatibility scan: Microsoft WSA code (built for Android 13) vs a newer Android (port of
//! `scripts/android/dexcompat.py`).
//!
//! For every target APK/JAR it reports what resolved against the Android 13 platform but no longer
//! resolves against the newer one:
//!
//! - `missing-class`: the referenced class is gone;
//! - `missing-method`: the referenced method (name + exact signature) is gone;
//! - `missing-field`: the referenced field (name + type) is gone;
//! - `became-private`: the member still exists but is now private (IllegalAccessError);
//! - `unresolvable`: a superclass on the way to the member is not in the newer tree, so nobody can tell
//!   (only counted in the summary);
//! - `unimplemented`: a concrete class lacks a new abstract method (AbstractMethodError);
//! - `orphan-override`: a method overrode a platform method in 13 and overrides nothing in the newer
//!   one (a callback that is silently never called); same-name candidates are listed;
//! - `res-moved`: an inlined framework resource id (const 0x01xxxxxx) now names another resource;
//! - `res-missing`: an inlined framework resource no longer exists.
//!
//! It also lists "hooks": places inside the Android 13 framework that call into Microsoft code. Those
//! hooks are absent from a stock AOSP framework.

use super::model::{
    ACC_ABSTRACT, ACC_CONSTRUCTOR, ACC_PRIVATE, ACC_STATIC, Class, Classes, Dex, Ref, dex_blobs, file_name,
    load_classes, method_name,
};
use crate::error::{At, Result, fail};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

// enum Classpath from packages/modules/SdkExtensions/proto/classpaths.proto
// (0 = UNKNOWN; values verified against WSA's systemserverclasspath.pb: services.jar -> 2)
const BOOT: u64 = 1;
const SYSTEMSERVER: u64 = 2;
const STANDALONE_SYSTEMSERVER: u64 = 4;

const MS_PREFIX: &str = "Lcom/microsoft/";
/// Classes whose methods take any arguments: a call names the arguments it gives.
const POLYMORPHIC: [&str; 2] = ["Ljava/lang/invoke/MethodHandle;", "Ljava/lang/invoke/VarHandle;"];
const OBJECT: &str = "Ljava/lang/Object;";

/// Where a target's code runs, which decides the platform classes it sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
    App,
    Server,
}

impl Runs {
    fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Server => "server",
        }
    }
}

const NOTIFICATIONS: &str = "pdk.notifications";
pub(super) const NOTIFICATIONS_JAR: &str = "system_ext/framework/com.microsoft.windows.pdk.notifications.jar";

/// Microsoft code shipped with WSA 2407 (relative to the A13 tree).
const TARGETS: [(&str, Runs, &str); 7] = [
    ("Settings", Runs::App, "system_ext/priv-app/Settings/Settings.apk"),
    ("SystemApp", Runs::App, "system_ext/priv-app/SystemApp/SystemApp.apk"),
    (
        "SystemUIApp",
        Runs::App,
        "system_ext/priv-app/SystemUIApp/SystemUIApp.apk",
    ),
    ("UserApp", Runs::App, "system_ext/priv-app/UserApp/UserApp.apk"),
    ("HomeApp", Runs::App, "product/app/HomeApp/HomeApp.apk"),
    (NOTIFICATIONS, Runs::App, NOTIFICATIONS_JAR),
    (
        "windows-system_server",
        Runs::Server,
        "system/system/framework/windows-system_server.jar",
    ),
];

// --- classpath discovery -------------------------------------------------------------------------

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(b & 0x7F) << shift;
        if b < 0x80 {
            return Some(value);
        }
    }
    None
}

fn delimited<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = usize::try_from(varint(data)?).ok()?;
    let (bytes, rest) = data.split_at_checked(size)?;
    *data = rest;
    Some(bytes)
}

/// `ExportedClasspathsJars { repeated Jar jars = 1; }  Jar { string path = 1; int classpath = 2; }`
pub(super) fn parse_classpaths(mut data: &[u8]) -> Option<Vec<(String, u64)>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        if varint(&mut data)? != (1 << 3 | 2) {
            break;
        }
        let mut jar = delimited(&mut data)?;
        let (mut path, mut classpath) = (String::new(), 0);
        while !jar.is_empty() {
            let key = varint(&mut jar)?;
            match key & 7 {
                2 => {
                    let value = delimited(&mut jar)?;
                    if key >> 3 == 1 {
                        path = std::str::from_utf8(value).ok()?.to_owned();
                    }
                }
                0 => {
                    let value = varint(&mut jar)?;
                    if key >> 3 == 2 {
                        classpath = value;
                    }
                }
                _ => break,
            }
        }
        out.push((path, classpath));
    }
    Some(out)
}

/// What is in a folder, sorted by name; nothing if there is no such folder.
fn list(folder: &Path) -> Result<Vec<PathBuf>> {
    if !folder.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).at(folder)? {
        out.push(entry.at(folder)?.path());
    }
    out.sort();
    Ok(out)
}

fn list_with(folder: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let mut out = list(folder)?;
    out.retain(|p| file_name(p).ends_with(extension));
    Ok(out)
}

/// One Android: `<root>/<version>/{system,system_ext,product}/...` and `<root>/<version>/apex/<name>/`.
struct Tree {
    root: PathBuf,
    version: String,
    /// The tree whose `system_ext` it uses: an Android 14 build keeps WSA's system_ext partition.
    system_ext: PathBuf,
    system: PathBuf,
}

impl Tree {
    fn new(root: &Path, version: &str) -> Self {
        let tree = root.join(version);
        let system = tree.join("system");
        let nested = system.join("system");
        Self {
            system: if nested.is_dir() { nested } else { system },
            system_ext: root.join("a13").join("system_ext"),
            root: tree,
            version: version.to_owned(),
        }
    }

    fn device_to_host(&self, device: &str) -> Result<Option<PathBuf>> {
        if let Some(path) = device.strip_prefix("/apex/") {
            let (name, rest) = path.split_once('/').unwrap_or((path, ""));
            let base = self.root.join("apex");
            let mut module = base.join(name);
            if !module.is_dir() {
                // A folder named after the module's file, as in com.android.art@341411300.
                let named = |p: &PathBuf| p.is_dir() && file_name(p).starts_with(name);
                match list(&base)?.into_iter().find(named) {
                    Some(found) => module = found,
                    None => return Ok(None),
                }
            }
            return Ok(Some(module.join(rest.trim_start_matches('/'))));
        }
        Ok(if let Some(path) = device.strip_prefix("/system/") {
            Some(self.system.join(path.trim_start_matches('/')))
        } else {
            device
                .strip_prefix("/system_ext/")
                .map(|path| self.system_ext.join(path.trim_start_matches('/')))
        })
    }

    /// The jars of each classpath, in its order.
    fn classpaths(&self) -> Result<HashMap<u64, Vec<PathBuf>>> {
        let folder = Path::new("etc").join("classpaths");
        let mut files = list_with(&self.system.join(&folder), ".pb")?;
        for module in list(&self.root.join("apex"))? {
            files.extend(list_with(&module.join(&folder), ".pb")?);
        }
        let mut out: HashMap<u64, Vec<PathBuf>> = HashMap::new();
        for file in files {
            let jars = parse_classpaths(&std::fs::read(&file).at(&file)?)
                .ok_or_else(|| fail(format!("{}: damaged classpath file", file.display())))?;
            for (device, classpath) in jars {
                let Some(host) = self.device_to_host(&device)?.filter(|p| p.is_file()) else {
                    continue;
                };
                let jars = out.entry(classpath).or_default();
                if !jars.contains(&host) {
                    jars.push(host);
                }
            }
        }
        Ok(out)
    }

    /// The jars of the framework folder that are on no classpath: an app asks for them by name.
    fn optional_libraries(&self, classpaths: &HashMap<u64, Vec<PathBuf>>) -> Result<Vec<PathBuf>> {
        let used: HashSet<&PathBuf> = classpaths.values().flatten().collect();
        let mut out = list_with(&self.system.join("framework"), ".jar")?;
        out.retain(|p| !used.contains(p));
        Ok(out)
    }
}

/// The platform's classes, as an app and as the system server sees them.
struct Platform {
    boot_jars: Vec<PathBuf>,
    server_jars: Vec<PathBuf>,
    app_view: Classes,
    server_view: Classes,
}

/// Both sets; a class of `first` hides one of the same name in `second`.
fn merge(first: &Classes, second: &Classes) -> Classes {
    let mut out = second.clone();
    out.extend(first.iter().map(|(name, class)| (name.clone(), class.clone())));
    out
}

impl Platform {
    fn new(tree: &Tree) -> Result<Self> {
        let classpaths = tree.classpaths()?;
        let jars = |classpath| classpaths.get(&classpath).cloned().unwrap_or_default();
        let keep = |mut jars: Vec<PathBuf>| {
            jars.retain(|jar| !TARGETS.iter().any(|t| jar.file_name() == Path::new(t.2).file_name()));
            jars
        };
        let boot_jars = keep(jars(BOOT));
        let server_jars = keep([jars(SYSTEMSERVER), jars(STANDALONE_SYSTEMSERVER)].concat());
        let library_jars = keep(tree.optional_libraries(&classpaths)?);
        let boot = load_classes(&boot_jars, false)?;
        let libraries = load_classes(&library_jars, false)?;
        let server = load_classes(&server_jars, false)?;
        eprintln!(
            "[{}] boot={} jars/{} classes, server={}/{}, libs={}/{}",
            tree.version,
            boot_jars.len(),
            boot.len(),
            server_jars.len(),
            server.len(),
            library_jars.len(),
            libraries.len()
        );
        Ok(Self {
            app_view: merge(&boot, &libraries),
            server_view: merge(&boot, &server),
            boot_jars,
            server_jars,
        })
    }

    fn view(&self, runs: Runs) -> &Classes {
        match runs {
            Runs::App => &self.app_view,
            Runs::Server => &self.server_view,
        }
    }
}

// --- resolution ----------------------------------------------------------------------------------

/// What became of a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found<'a> {
    Yes,
    Private,
    /// This class is gone.
    NoClass(&'a str),
    /// A class it inherits from is gone.
    Unresolvable,
    NoMember,
}

/// The classes a target sees: its own ones hide the platform's.
struct Resolver<'a> {
    own: &'a Classes,
    platform: &'a Classes,
}

impl<'a> Resolver<'a> {
    fn get(&self, name: &str) -> Option<&'a Class> {
        self.own.get(name).or_else(|| self.platform.get(name)).map(|c| &**c)
    }

    fn is_platform(&self, class: &Class) -> bool {
        !self.own.contains_key(&class.name)
    }

    /// The class, its superclasses, then all the interfaces (breadth first) and `Object`, each with its
    /// name. A class that is gone ends the superclasses.
    fn ancestry(&self, name: &'a str) -> Vec<(Option<&'a Class>, &'a str)> {
        let mut out: Vec<(Option<&Class>, &str)> = Vec::new();
        // At most a few dozen: a search through the list is cheaper than a set.
        let seen = |out: &[(Option<&Class>, &str)], name: &str| out.iter().any(|(_, n)| *n == name);
        let mut interfaces = VecDeque::new();
        let mut next = Some(name);
        while let Some(name) = next.filter(|n| !n.is_empty() && !seen(&out, n)) {
            let class = self.get(name);
            out.push((class, name));
            let Some(class) = class else { break };
            interfaces.extend(class.interfaces.iter());
            next = class.superclass.as_deref();
        }
        while let Some(name) = interfaces.pop_front() {
            if seen(&out, name) {
                continue;
            }
            let class = self.get(name);
            out.push((class, name));
            if let Some(class) = class {
                interfaces.extend(class.interfaces.iter());
            }
        }
        if !seen(&out, OBJECT) {
            out.push((self.get(OBJECT), OBJECT));
        }
        out
    }

    /// The ancestry without the class itself.
    fn parents(&self, class: &'a Class) -> impl Iterator<Item = (&'a Class, &'a str)> {
        let all = self.ancestry(&class.name).into_iter().skip(1);
        all.filter_map(|(class, name)| Some((class?, name)))
    }

    fn method(&self, class: &'a str, signature: &str) -> Found<'a> {
        if class.starts_with('[') {
            return Found::Yes;
        }
        if self.get(class).is_none() {
            return Found::NoClass(class);
        }
        let name = method_name(signature);
        for (ancestor, ancestor_name) in self.ancestry(class) {
            let Some(ancestor) = ancestor else {
                return Found::Unresolvable;
            };
            if let Some(method) = ancestor.methods.get(signature) {
                return if method.access & ACC_PRIVATE != 0 {
                    Found::Private
                } else {
                    Found::Yes
                };
            }
            if POLYMORPHIC.contains(&ancestor_name) && ancestor.methods.keys().any(|s| method_name(s) == name) {
                return Found::Yes;
            }
        }
        Found::NoMember
    }

    fn field(&self, class: &'a str, signature: &str) -> Found<'a> {
        if self.get(class).is_none() {
            return Found::NoClass(class);
        }
        for (ancestor, _) in self.ancestry(class) {
            let Some(ancestor) = ancestor else {
                return Found::Unresolvable;
            };
            if let Some(access) = ancestor.fields.get(signature) {
                return if access & ACC_PRIVATE != 0 {
                    Found::Private
                } else {
                    Found::Yes
                };
            }
        }
        Found::NoMember
    }

    fn has_type(&self, descriptor: &str) -> bool {
        let base = descriptor.trim_start_matches('[');
        !base.starts_with('L') || self.get(base).is_some()
    }

    /// Abstract instance methods the concrete class `class` inherits without an implementation.
    fn unimplemented(&self, class: &'a Class) -> BTreeSet<&'a str> {
        let (mut concrete, mut missing) = (HashSet::new(), BTreeSet::new());
        for (ancestor, _) in self.ancestry(&class.name) {
            let Some(ancestor) = ancestor else {
                return BTreeSet::new(); // incomplete hierarchy, cannot judge
            };
            for (signature, method) in &ancestor.methods {
                if method.access & ACC_STATIC != 0 || signature.starts_with('<') {
                    continue;
                }
                if method.access & ACC_ABSTRACT != 0 {
                    missing.insert(&**signature);
                } else {
                    concrete.insert(&**signature);
                }
            }
        }
        missing.retain(|signature| !concrete.contains(signature));
        missing
    }

    fn overrides_platform(&self, class: &'a Class, signature: &str) -> bool {
        self.parents(class).any(|(parent, _)| {
            self.is_platform(parent)
                && parent
                    .methods
                    .get(signature)
                    .is_some_and(|m| m.access & (ACC_PRIVATE | ACC_STATIC) == 0)
        })
    }

    fn same_name_candidates(&self, class: &'a Class, name: &str) -> Vec<String> {
        let mut out = BTreeSet::new();
        for (parent, parent_name) in self.parents(class).filter(|(p, _)| self.is_platform(p)) {
            let same = parent.methods.keys().filter(|s| method_name(s) == name);
            out.extend(same.map(|s| format!("{parent_name}->{s}")));
        }
        out.into_iter().collect()
    }
}

// --- scan ----------------------------------------------------------------------------------------

/// `Landroid/app/Activity;` as `android.app.Activity`.
fn short(class: &str) -> String {
    match class.strip_prefix('L').and_then(|c| c.strip_suffix(';')) {
        Some(name) => name.replace('/', "."),
        None => class.to_owned(),
    }
}

#[derive(Default)]
struct Issue {
    sites: BTreeSet<String>,
    /// Only for `orphan-override`: what the newer Android has by that name.
    candidates: Option<Vec<String>>,
}

/// By kind, then by what it is about.
type Issues = BTreeMap<&'static str, BTreeMap<Vec<String>, Issue>>;

/// Framework resources: names by id, and ids by name.
#[derive(Default)]
struct Resources {
    names: HashMap<u32, String>,
    ids: HashMap<String, u32>,
}

/// The two platforms a target is resolved against.
struct Scan<'a> {
    old: &'a Platform,
    new: &'a Platform,
    libraries: &'a Classes,
    old_resources: &'a Resources,
    new_resources: &'a Resources,
}

impl Scan<'_> {
    /// The issues of one target, and how many classes it has.
    fn target(&self, label: &str, runs: Runs, path: &Path) -> Result<(usize, Issues)> {
        let mut own = load_classes(&[path], true)?;
        if runs == Runs::Server {
            // copies of platform classes inside the jar are shadowed by the platform at runtime
            own.retain(|name, _| !self.old.view(runs).contains_key(name));
        }
        let all = if label == NOTIFICATIONS {
            own.clone()
        } else {
            merge(&own, self.libraries)
        };
        let old = Resolver {
            own: &all,
            platform: self.old.view(runs),
        };
        let new = Resolver {
            own: &all,
            platform: self.new.view(runs),
        };
        let mut issues = Issues::new();
        for class in own.values() {
            let class_name = short(&class.name);
            for (signature, method) in &class.methods {
                for reference in &method.refs {
                    if let Some((kind, about)) = self.reference(&old, &new, reference) {
                        let issue = issues.entry(kind).or_default().entry(about).or_default();
                        issue.sites.insert(format!("{class_name}.{}", method_name(signature)));
                    }
                }
            }
            inheritance(&old, &new, class, &mut issues);
        }
        Ok((own.len(), issues))
    }

    /// The issue a reference has, if it has one.
    fn reference(&self, old: &Resolver, new: &Resolver, reference: &Ref) -> Option<(&'static str, Vec<String>)> {
        let member = |missing, before, after, class: &str, signature: &str| {
            if before != Found::Yes {
                return None;
            }
            let about = || vec![short(class), signature.to_owned()];
            match after {
                Found::Yes => None,
                Found::NoClass(gone) => Some(("missing-class", vec![short(gone)])),
                Found::Private => Some(("became-private", about())),
                Found::Unresolvable => Some(("unresolvable", about())),
                Found::NoMember => Some((missing, about())),
            }
        };
        match reference {
            Ref::Method(class, signature) => {
                // A class of the target may still inherit the method from the platform.
                if old.own.get(class).is_some_and(|c| c.methods.contains_key(signature)) {
                    return None;
                }
                let (before, after) = (old.method(class, signature), new.method(class, signature));
                member("missing-method", before, after, class, signature)
            }
            Ref::Field(class, signature) => {
                if old.own.get(class).is_some_and(|c| c.fields.contains_key(signature)) {
                    return None;
                }
                let (before, after) = (old.field(class, signature), new.field(class, signature));
                member("missing-field", before, after, class, signature)
            }
            Ref::Type(class) => {
                let gone = old.has_type(class) && !new.has_type(class);
                gone.then(|| ("missing-class", vec![short(class.trim_start_matches('['))]))
            }
            Ref::Const(id) => {
                let name = self.old_resources.names.get(id)?; // else it is not a framework resource id
                let about = vec![format!("0x{id:08x}"), name.clone()];
                match self.new_resources.ids.get(name) {
                    None => Some(("res-missing", about)),
                    Some(new) if new != id => Some(("res-moved", [about, vec![format!("0x{new:08x}")]].concat())),
                    Some(_) => None,
                }
            }
        }
    }
}

/// What a class no longer inherits, implements or overrides.
fn inheritance<'a>(old: &Resolver<'a>, new: &Resolver<'a>, class: &'a Class, issues: &mut Issues) {
    let name = short(&class.name);
    let mut add = |kind, about, site: &str, candidates| {
        let issue = issues.entry(kind).or_default().entry(about).or_insert_with(|| Issue {
            candidates,
            ..Issue::default()
        });
        issue.sites.insert(site.to_owned());
    };
    if !class.is_abstract() {
        let before = old.unimplemented(class);
        for signature in new.unimplemented(class).difference(&before) {
            add(
                "unimplemented",
                vec![name.clone(), (*signature).to_owned()],
                &name,
                None,
            );
        }
    }
    for (signature, method) in &class.methods {
        if method.access & (ACC_PRIVATE | ACC_STATIC | ACC_CONSTRUCTOR) != 0 || signature.starts_with('<') {
            continue;
        }
        if old.overrides_platform(class, signature) && !new.overrides_platform(class, signature) {
            let candidates = new.same_name_candidates(class, method_name(signature));
            let about = vec![name.clone(), signature.to_string()];
            add("orphan-override", about, &name, Some(candidates));
        }
    }
    // superclasses/interfaces that disappeared
    for parent in class.superclass.iter().chain(&class.interfaces) {
        if old.get(parent).is_some() && new.get(parent).is_none() {
            let site = format!("{name} (extends/implements)");
            add("missing-class", vec![short(parent)], &site, None);
        }
    }
}

/// Calls from Android 13 framework code into com.microsoft.* (Microsoft's framework patches).
fn scan_hooks(platform: &Platform) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut hooks: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in platform.boot_jars.iter().chain(&platform.server_jars) {
        let jar = file_name(path);
        dex_blobs(path, |origin, blob| {
            for class in Dex::new(blob, origin, true)?.classes() {
                let class = class?;
                if class.name.starts_with(MS_PREFIX) {
                    let embedded = format!("{jar}: Microsoft class embedded in framework");
                    hooks.entry(embedded).or_default().insert(short(&class.name));
                    continue;
                }
                for (signature, method) in &class.methods {
                    for reference in &method.refs {
                        let (callee, member) = match reference {
                            Ref::Method(class, member) | Ref::Field(class, member) => (class, Some(member)),
                            Ref::Type(class) => (class, None),
                            Ref::Const(_) => continue,
                        };
                        let callee = callee.trim_start_matches('[');
                        if !callee.starts_with(MS_PREFIX) {
                            continue;
                        }
                        let site = format!("{jar}: {}.{}", short(&class.name), method_name(signature));
                        let callee = match member {
                            Some(member) => format!("{}.{member}", short(callee)),
                            None => short(callee),
                        };
                        hooks.entry(site).or_default().insert(callee);
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(hooks)
}

// --- framework resources -------------------------------------------------------------------------

/// `fw_res_<version>.txt`, made with `aapt2 dump resources` when AAPT2 is set and it is missing.
fn resource_dump(tree: &Tree, out: &Path) -> Result<PathBuf> {
    let dump = out.join(format!("fw_res_{}.txt", tree.version));
    let apk = tree.system.join("framework").join("framework-res.apk");
    let Some(aapt2) = std::env::var_os("AAPT2").filter(|v| !v.is_empty()) else {
        return Ok(dump);
    };
    if dump.is_file() || !apk.is_file() {
        return Ok(dump);
    }
    let run = |program: &std::ffi::OsStr, args: &[&std::ffi::OsStr]| {
        let name = program.to_string_lossy();
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| fail(format!("{name}: {e}")))?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(fail(format!("{name} failed ({}): {}", output.status, why.trim())));
        }
        Ok(String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"))
    };
    let mut argument = apk.into_os_string();
    if cfg!(not(windows)) && aapt2.to_string_lossy().to_lowercase().ends_with(".exe") {
        // Windows aapt2 called from WSL
        argument = run("wslpath".as_ref(), &["-w".as_ref(), &argument])?.trim().into();
    }
    let text = run(&aapt2, &["dump".as_ref(), "resources".as_ref(), &argument])?;
    std::fs::write(&dump, text).at(&dump)?;
    Ok(dump)
}

/// One line of `aapt2 dump resources`: `    resource 0x01040000 string/foo [PUBLIC]`.
fn resource_line(line: &str) -> Option<(u32, &str)> {
    let rest = line.trim_start();
    if rest.len() == line.len() {
        return None;
    }
    let (id, rest) = rest.strip_prefix("resource 0x")?.split_at_checked(8)?;
    if !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let name = rest.strip_prefix(' ')?.split(char::is_whitespace).next()?;
    (!name.is_empty()).then_some((u32::from_str_radix(id, 16).ok()?, name))
}

pub(super) fn parse_resources(text: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    let mut places = HashMap::new();
    for (id, name) in text.trim_start_matches('\u{feff}').lines().filter_map(resource_line) {
        let place = *places.entry(id).or_insert(out.len());
        match out.get_mut(place) {
            Some(known) => known.1 = name.to_owned(),
            None => out.push((id, name.to_owned())),
        }
    }
    out
}

fn load_resources(dump: &Path) -> Result<Resources> {
    if !dump.is_file() {
        return Ok(Resources::default());
    }
    let list = parse_resources(&String::from_utf8_lossy(&std::fs::read(dump).at(dump)?));
    Ok(Resources {
        ids: list.iter().map(|(id, name)| (name.clone(), *id)).collect(),
        names: list.into_iter().collect(),
    })
}

// --- reports -------------------------------------------------------------------------------------

/// The kinds the reports list, worst first.
const REPORTED: [&str; 8] = [
    "unimplemented",
    "missing-class",
    "missing-method",
    "missing-field",
    "became-private",
    "orphan-override",
    "res-missing",
    "res-moved",
];

/// A value of the JSON report, which is written with an indent of one (`json.dumps(..., indent=1)`).
pub(super) enum Json {
    Null,
    Text(String),
    List(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    fn texts<'a>(texts: impl IntoIterator<Item = &'a String>) -> Self {
        Self::List(texts.into_iter().cloned().map(Self::Text).collect())
    }

    pub(super) fn write(&self, depth: usize, out: &mut String) {
        let line = |out: &mut String, depth| {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', depth));
        };
        match self {
            Self::Null => out.push_str("null"),
            Self::Text(text) => quote(text, out),
            Self::List(items) if items.is_empty() => out.push_str("[]"),
            Self::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    out.push(if i == 0 { '[' } else { ',' });
                    line(out, depth + 1);
                    item.write(depth + 1, out);
                }
                line(out, depth);
                out.push(']');
            }
            Self::Object(members) if members.is_empty() => out.push_str("{}"),
            Self::Object(members) => {
                for (i, (name, value)) in members.iter().enumerate() {
                    out.push(if i == 0 { '{' } else { ',' });
                    line(out, depth + 1);
                    quote(name, out);
                    out.push_str(": ");
                    value.write(depth + 1, out);
                }
                line(out, depth);
                out.push('}');
            }
        }
    }
}

/// A JSON string in ASCII.
fn quote(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// The issues of a target, for both reports.
fn report_target(issues: &Issues, lines: &mut Vec<String>) -> Json {
    let mut json = Vec::new();
    for kind in REPORTED {
        let Some(found) = issues.get(kind) else { continue };
        lines.push(format!("\n--- {kind} ({})", found.len()));
        for (about, issue) in found {
            lines.push(format!("  {}", about.join(" -> ")));
            let sites: Vec<&str> = issue.sites.iter().take(6).map(String::as_str).collect();
            let more = match issue.sites.len().saturating_sub(6) {
                0 => String::new(),
                n => format!(" (+{n})"),
            };
            lines.push(format!("      used in: {}{more}", sites.join(", ")));
            let candidates = issue.candidates.as_deref();
            if let Some(candidates) = candidates.filter(|c| !c.is_empty()) {
                let first = &candidates[..candidates.len().min(4)];
                lines.push(format!("      A14 has: {}", first.join("; ")));
            }
            json.push(Json::Object(vec![
                ("kind", Json::Text(kind.to_owned())),
                ("ref", Json::texts(about)),
                ("sites", Json::texts(&issue.sites)),
                ("a14_candidates", candidates.map_or(Json::Null, Json::texts)),
            ]));
        }
    }
    Json::List(json)
}

/// Compares `<root>/a13` with `<root>/<new>` and writes the reports to `out`; what it found, in short.
pub fn run(root: &Path, out: &Path, new: &str) -> Result<String> {
    std::fs::create_dir_all(out).at(out)?;
    let (old_tree, new_tree) = (Tree::new(root, "a13"), Tree::new(root, new));
    let (old, new_platform) = (Platform::new(&old_tree)?, Platform::new(&new_tree)?);
    let libraries = load_classes(&[old_tree.root.join(NOTIFICATIONS_JAR)], false)?;
    let old_resources = load_resources(&resource_dump(&old_tree, out)?)?;
    let new_resources = load_resources(&resource_dump(&new_tree, out)?)?;
    if old_resources.names.is_empty() {
        eprintln!(
            "resource dumps missing: run `aapt2 dump resources framework-res.apk` into \
             {}/fw_res_a13.txt and fw_res_{new}.txt (or set AAPT2) to enable the res-* checks",
            out.display()
        );
    }
    let scan = Scan {
        old: &old,
        new: &new_platform,
        libraries: &libraries,
        old_resources: &old_resources,
        new_resources: &new_resources,
    };

    let (mut summary, mut report, mut json) = (Vec::new(), Vec::new(), Vec::new());
    for (label, runs, relative) in TARGETS {
        let path = old_tree.root.join(relative);
        if !path.is_file() {
            summary.push(format!("{label:24} NOT FOUND ({relative})"));
            continue;
        }
        let (classes, issues) = scan.target(label, runs, &path)?;
        let counts: Vec<String> = issues.iter().map(|(k, v)| format!("{k}={}", v.len())).collect();
        summary.push(format!("{label:24} classes={classes:6}  {}", counts.join("  ")));
        let rule = "=".repeat(100);
        report.push(format!("\n{rule}\n{label}  ({relative}, {})\n{rule}", runs.name()));
        json.push((label, report_target(&issues, &mut report)));
    }

    let hooks = scan_hooks(&old)?;
    let hook_lines: Vec<String> = hooks
        .iter()
        .map(|(site, callees)| {
            let callees: Vec<&str> = callees.iter().map(String::as_str).collect();
            format!("{site}\n    -> {}", callees.join("\n    -> "))
        })
        .collect();

    let write = |name: String, text: String| {
        let path = out.join(name);
        std::fs::write(&path, text).at(&path)
    };
    let lines = [vec!["SUMMARY".to_owned()], summary.clone(), report].concat();
    write(format!("compat_report_{new}.txt"), lines.join("\n") + "\n")?;
    let mut text = String::new();
    Json::Object(json).write(0, &mut text);
    write(format!("compat_report_{new}.json"), text)?;
    write("framework_hooks_a13.txt".to_owned(), hook_lines.join("\n") + "\n")?;
    Ok(format!(
        "{}\nframework hooks into com.microsoft.*: {} sites",
        summary.join("\n"),
        hooks.len()
    ))
}
