// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask build`: WSA-Rust.exe (GUI, command line and background host in one executable), for x64
//! (`bin\`) or for Windows on ARM with `--platform ARM64` (`bin\arm64\`).
//!
//! cargo alone builds a working executable: `.cargo\config.toml` holds the hardening (static CRT,
//! Control Flow Guard, CET on x64, /Brepro). This command adds what a release needs:
//!
//! - `--locked`: exactly the crates of Cargo.lock;
//! - reproducible output without this PC's paths: the paths of the repository, of cargo's registry, of
//!   the target folder and of the Rust library sources are remapped (release builds; a debug build keeps
//!   them, so that a debugger finds the sources);
//! - WSA-Rust.exe and `language\*.lng` side by side in `bin\`, as the Setup packages them;
//! - a check of the result: hardening flags in the executable, no CRT DLLs, no local paths;
//! - `build-receipt.json` (`build-receipt_debug.json`): toolchain, hashes of every input and of every
//!   output. The build is thrown away when a source changes while it runs.
//!
//! The toolchain is the one of rust-toolchain.toml (rustup), with the MSVC linker it finds.
//! `CARGO_TARGET_DIR` is respected; by default cargo works in `target\`.
//!
//! This program is itself started by cargo, which is done with its locks by then and leaves its own
//! variables behind: the cargo started here must not see them ([`classify`]). The inner build names only
//! the app, so it never writes over the running `xtask.exe`.

use super::pe::{Hardening, Pe};
use super::receipt::Json;
use super::{Platform, files_with_extension, repository, sha256, shown};
use crate::args::Args;
use crate::error::{At, Result, fail, usage};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wsa_manifest::json::{self, Value};

pub fn command(args: &[String]) -> Result<()> {
    let options = ["--configuration", "--platform", "--out"];
    let args = Args::parse(args, &options, &["--test-publisher", "--rebuild", "--clean"])?;
    let release = match args.get("--configuration").map(str::to_ascii_lowercase).as_deref() {
        None | Some("release") => true,
        Some("debug") => false,
        Some(_) => return Err(usage("--configuration is Release or Debug")),
    };
    let platform = Platform::of(args.get("--platform"))?;
    let root = repository()?;
    let build = Build {
        bin: platform.bin(&root, args.path("--out"))?,
        cargo: Cargo::find(&root)?,
        root,
        platform,
        release,
        test_publisher: args.has("--test-publisher"),
    };
    if args.has("--clean") {
        return build.clean();
    }
    if args.has("--rebuild") {
        build.remove_output(release)?;
    }
    build.run()
}

// --- cargo -------------------------------------------------------------------------------------------

/// What to do with a variable of the environment for the cargo started here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variable {
    /// Has no say in the result (or only where things are: CARGO_HOME, the network).
    Keep,
    /// Left by the cargo that started this program, not by a person.
    Drop,
    /// Would change the executable; a person set it.
    Ignore,
}

/// RUSTFLAGS and its relatives replace the flags of .cargo\config.toml (the hardening), CARGO_PROFILE_*
/// the profiles of Cargo.toml, other CARGO_* the rest of the configuration: none counts here. The
/// toolchain is rust-toolchain.toml's: rustup hands the one this program was built with down in
/// RUSTUP_TOOLCHAIN. CARGO_TARGET_DIR is read here and passed on as an option.
pub fn classify(name: &str) -> Variable {
    let name = name.to_ascii_uppercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
    if name == "CARGO"
        || name == "OUT_DIR"
        || starts(&[
            "CARGO_PKG_",
            "CARGO_MANIFEST_",
            "CARGO_BIN_",
            "CARGO_CRATE_",
            "CARGO_PRIMARY_",
        ])
        || starts(&[
            "RUSTUP_TOOLCHAIN",
            "RUST_RECURSION_COUNT",
            "CARGO_TARGET_DIR",
            "CARGO_MAKEFLAGS",
        ])
    {
        Variable::Drop
    } else if starts(&[
        "CARGO_HOME",
        "CARGO_HTTP_",
        "CARGO_NET_",
        "CARGO_REGISTR",
        "CARGO_TERM_",
        "CARGO_LOG",
    ]) || name == "CARGO_BUILD_JOBS"
    {
        Variable::Keep
    } else if starts(&["CARGO_", "RUSTFLAGS", "RUSTC"]) {
        Variable::Ignore
    } else {
        Variable::Keep
    }
}

/// Cargo's and rustup's programs and folders on this PC.
struct Cargo {
    root: PathBuf,
    program: PathBuf,
    home: PathBuf,
    rustup: PathBuf,
    user: PathBuf,
    target: PathBuf,
    /// Variables the programs started here do not see.
    hidden: Vec<String>,
}

impl Cargo {
    fn find(root: &Path) -> Result<Self> {
        let folder = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let user = folder("USERPROFILE").ok_or_else(|| fail("USERPROFILE is not set"))?;
        let home = folder("CARGO_HOME").unwrap_or_else(|| user.join(".cargo"));
        let target = folder("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |dir| root.join(dir));
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program = std::iter::once(home.join("bin"))
            .chain(std::env::split_paths(&path))
            .map(|dir| dir.join("cargo.exe"))
            .find(|program| program.is_file())
            .ok_or_else(|| fail("cargo was not found: install Rust with rustup (docs\\instalar-rust.md)."))?;
        let mut hidden = Vec::new();
        for (name, _) in std::env::vars_os() {
            let Ok(name) = name.into_string() else { continue };
            match classify(&name) {
                Variable::Keep => continue,
                Variable::Drop => {}
                Variable::Ignore => eprintln!("Ignored: the environment variable {name}."),
            }
            hidden.push(name);
        }
        Ok(Self {
            root: root.to_path_buf(),
            program,
            rustup: folder("RUSTUP_HOME").unwrap_or_else(|| user.join(".rustup")),
            home,
            user,
            target: std::path::absolute(&target).at(&target)?,
            hidden,
        })
    }

    /// A program that reads .cargo\config.toml and rust-toolchain.toml from the repository.
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.root);
        for name in &self.hidden {
            command.env_remove(name);
        }
        command
    }

    /// What a program writes; its own errors go to the console.
    fn output<S: AsRef<OsStr>>(&self, what: &str, program: &Path, args: &[S]) -> Result<String> {
        let output = self
            .command(program)
            .args(args)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| fail(format!("{}: {e}", program.display())))?;
        if !output.status.success() {
            return Err(fail(format!("{what} failed ({}).", output.status)));
        }
        String::from_utf8(output.stdout).map_err(|_| fail(format!("{what}: its answer is not UTF-8")))
    }

    fn rustc(&self, args: &[&str]) -> Result<String> {
        self.output("rustc", &self.program.with_file_name("rustc.exe"), args)
    }
}

// --- The build ---------------------------------------------------------------------------------------

struct Build {
    root: PathBuf,
    bin: PathBuf,
    cargo: Cargo,
    platform: Platform,
    release: bool,
    test_publisher: bool,
}

/// A file of the build: its path as the receipt has it, and its SHA-256.
type Input = (String, String);

impl Build {
    /// Where cargo puts this platform's executable.
    fn built(&self, release: bool) -> PathBuf {
        let profile = if release { "release" } else { "debug" };
        self.cargo.target.join(self.platform.target()).join(profile)
    }

    /// Removes cargo's output of a profile for the platform. Not with `cargo clean`: for a --profile it
    /// empties target\<profile> whatever --target says, so the app would stay, and the running
    /// xtask.exe would go.
    fn remove_output(&self, release: bool) -> Result<()> {
        let folder = self.built(release);
        if folder.is_dir() {
            fs::remove_dir_all(&folder).at(&folder)?;
        }
        Ok(())
    }

    fn clean(&self) -> Result<()> {
        self.remove_output(true)?;
        self.remove_output(false)?;
        for entry in fs::read_dir(&self.bin).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let ours = name.starts_with("wsa-rust")
                || name == "wsa_rust.pdb"
                || (name.starts_with("build-receipt") && name.ends_with(".json"));
            if ours && entry.path().is_file() {
                fs::remove_file(entry.path()).at(&entry.path())?;
            }
        }
        let language = self.bin.join("language");
        if language.is_dir() {
            fs::remove_dir_all(&language).at(&language)?;
        }
        println!(
            "Cleaned {} and the build output in {}\\.",
            self.platform.target(),
            shown(&self.root, &self.bin)
        );
        Ok(())
    }

    fn run(&self) -> Result<()> {
        let target = self.platform.target();
        let configuration = if self.release { "Release" } else { "Debug" };
        let rustc: Vec<String> = self.cargo.rustc(&["-vV"])?.lines().map(str::to_owned).collect();
        let version = self.cargo.output("cargo", &self.cargo.program, &["-V"])?;
        println!(
            "{}  |  {configuration} {} ({target})",
            rustc.first().map_or("rustc", String::as_str),
            self.platform.name()
        );

        let mut arguments: Vec<String> = [
            "build",
            "--locked",
            "-p",
            "wsa-platform",
            "--target",
            target,
            "--target-dir",
        ]
        .map(str::to_owned)
        .to_vec();
        arguments.push(unicode(&self.cargo.target)?);
        if self.test_publisher {
            arguments.extend(["--features", "test-publisher"].map(str::to_owned));
        }
        let remap = if self.release {
            self.remapped(&rustc)?
        } else {
            Vec::new()
        };
        if self.release {
            let flags: Vec<String> = remap
                .iter()
                .map(|(from, to)| format!("'--remap-path-prefix={from}={to}'"))
                .collect();
            arguments.extend(["--release", "--config"].map(str::to_owned));
            arguments.push(format!("target.{target}.rustflags=[{}]", flags.join(",")));
        }

        let mut folders = self.input_folders()?;
        folders.push(self.root.join("resources"));
        let inputs = self.inputs(&folders)?;
        let status = self
            .cargo
            .command(&self.cargo.program)
            .args(&arguments)
            .status()
            .map_err(|e| fail(format!("{}: {e}", self.cargo.program.display())))?;
        if !status.success() {
            return Err(fail(format!("cargo build failed ({status}).")));
        }
        if self.inputs(&folders)? != inputs {
            return Err(fail("Sources changed while compiling - build again."));
        }
        self.check_dependencies(&inputs)?;

        let exe = self.built(self.release).join("WSA-Rust.exe");
        let bytes = fs::read(&exe).at(&exe)?;
        let hardening = Pe::new(&bytes)
            .and_then(|pe| pe.hardening())
            .map_err(|e| fail(format!("{}: {e}", exe.display())))?;
        let wanted = self.check_hardening(&exe, &hardening)?;
        if self.release {
            self.check_paths(&exe, &bytes)?;
        }
        let outputs = self.publish(&exe)?;

        let receipt = if self.release {
            "build-receipt.json"
        } else {
            "build-receipt_debug.json"
        };
        let text = |t: &str| Json::Text(t.to_owned());
        let document = Json::Object(vec![
            ("testPublisher", Json::Bool(self.test_publisher)),
            ("configuration", text(configuration)),
            ("platform", text(self.platform.name())),
            ("target", text(target)),
            ("rustc", Json::texts(&rustc)),
            ("cargo", text(version.trim_end())),
            ("remapped", Json::texts(remap.iter().map(|(_, to)| to))),
            ("hardening", hardening_json(&hardening)),
            (
                "inputs",
                Json::List(
                    inputs
                        .iter()
                        .map(|(path, sha256)| Json::Object(vec![("path", text(path)), ("sha256", text(sha256))]))
                        .collect(),
                ),
            ),
            (
                "outputs",
                Json::List(
                    outputs
                        .iter()
                        .map(|(path, length, sha256)| {
                            Json::Object(vec![
                                ("path", text(path)),
                                ("length", Json::Number(*length)),
                                ("sha256", text(sha256)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]);
        let path = self.bin.join(receipt);
        fs::write(&path, document.document()).at(&path)?;

        println!("\n{:<18} {:>9} sha256", "path", "length");
        for (path, length, sha256) in &outputs {
            println!("{path:<18} {length:>9} {sha256}");
        }
        println!(
            "\nBuild succeeded ({}, {}{}). Receipt: {}",
            self.platform.name(),
            wanted.join(", "),
            if self.release { ", no local paths" } else { "" },
            shown(&self.root, &path)
        );
        if self.test_publisher {
            let exe = shown(&self.root, &self.bin.join(self.exe_name()));
            println!(
                "TEST BUILD: it trusts the test certificate. Sign it with cargo xtask sign-test --file {exe}; do not \
                 distribute it."
            );
        }
        Ok(())
    }

    fn exe_name(&self) -> &'static str {
        if self.release {
            "WSA-Rust.exe"
        } else {
            "WSA-Rust_debug.exe"
        }
    }

    /// The folders a release must not name, and what it says instead. rustc uses the last prefix that
    /// fits, so the folders inside others come later. cargo adds target.<triple>.rustflags from --config to
    /// those of .cargo\config.toml; RUSTFLAGS would replace them.
    fn remapped(&self, rustc: &[String]) -> Result<Vec<(String, String)>> {
        let sysroot = PathBuf::from(self.cargo.rustc(&["--print", "sysroot"])?.trim_end());
        let commit = rustc
            .iter()
            .find_map(|line| line.strip_prefix("commit-hash: "))
            .ok_or_else(|| fail("rustc -vV does not name its commit."))?;
        let folders = [
            (self.root.clone(), ".".to_owned()),
            (self.cargo.target.clone(), ".\\target".to_owned()),
            (self.cargo.home.clone(), ".cargo".to_owned()),
            (sysroot.clone(), ".rust".to_owned()),
            (sysroot.join("lib\\rustlib\\src\\rust"), format!("/rustc/{commit}")),
        ];
        folders
            .into_iter()
            .map(|(from, to)| {
                let from = unicode(&from)?;
                if from.contains('\'') {
                    return Err(fail(format!(
                        "A folder of the build has an apostrophe in its name: {from}."
                    )));
                }
                Ok((from, to))
            })
            .collect()
    }

    /// The crates of this workspace that WSA-Rust.exe is built from (other crates may change freely).
    fn input_folders(&self) -> Result<Vec<PathBuf>> {
        let args = [
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            self.platform.target(),
        ];
        // --locked refuses a Cargo.lock older than the Cargo.toml files: say what to do about it.
        let text = self
            .cargo
            .output("cargo metadata", &self.cargo.program, &args)
            .map_err(|_| {
                fail(
                    "cargo refused the workspace (above). If Cargo.lock is out of date - a Cargo.toml changed - run \
                 \"cargo metadata --offline --format-version 1 > $null\", look at what changed in Cargo.lock, and \
                 build again.",
                )
            })?;
        let metadata = json::parse(text.as_bytes()).map_err(|e| fail(format!("cargo metadata: {e}")))?;
        own_crates(&metadata)
    }

    fn inputs(&self, folders: &[PathBuf]) -> Result<Vec<Input>> {
        // This command's own sources stand where the script stood: they decide how the app is built.
        let mut folders = folders.to_vec();
        folders.push(self.root.join("crates\\xtask\\src\\windows"));
        let mut files = BTreeMap::new();
        let mut add = |path: PathBuf| files.insert(path.to_string_lossy().to_lowercase(), path);
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).at(&folder)? {
                let path = entry.at(&folder)?.path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    add(path);
                }
            }
        }
        for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo\\config.toml"] {
            add(self.root.join(name));
        }
        files
            .into_values()
            .map(|path| Ok((shown(&self.root, &path), sha256(&path)?.1)))
            .collect()
    }

    /// cargo's own list of the files it read: each one of this repository must be among the inputs.
    fn check_dependencies(&self, inputs: &[Input]) -> Result<()> {
        let list = self.built(self.release).join("WSA-Rust.d");
        let text = fs::read_to_string(&list).at(&list)?;
        let known: HashSet<String> = inputs.iter().map(|(path, _)| path.to_lowercase()).collect();
        let mut unknown = BTreeSet::new();
        for file in dependencies(text.lines().next().unwrap_or_default()) {
            let path = std::path::absolute(self.root.join(&file)).at(Path::new(&file))?;
            let inside = |folder: &Path| {
                let folder = format!("{}\\", folder.display()).to_lowercase();
                path.to_string_lossy().to_lowercase().starts_with(&folder)
            };
            if inside(&self.root) && !inside(&self.cargo.target) && path.is_file() {
                let relative: String = path
                    .to_string_lossy()
                    .chars()
                    .skip(self.root.to_string_lossy().chars().count() + 1)
                    .collect();
                if !known.contains(&relative.to_lowercase()) {
                    unknown.insert(relative);
                }
            }
        }
        if !unknown.is_empty() {
            let names: Vec<_> = unknown.into_iter().collect();
            return Err(fail(format!(
                "Files in the build that the receipt would miss: {}.",
                names.join(", ")
            )));
        }
        Ok(())
    }

    /// The properties the executable must have; an error names those it lacks.
    fn check_hardening(&self, exe: &Path, hardening: &Hardening) -> Result<Vec<&'static str>> {
        let mut wanted = vec![
            ("aslr", hardening.aslr),
            ("dep", hardening.dep),
            ("controlFlowGuard", hardening.control_flow_guard),
            ("reproducible", hardening.reproducible),
            ("systemDllsOnly", hardening.system_dlls_only),
            ("staticCrt", hardening.static_crt),
            ("noWritableCode", hardening.no_writable_code),
        ];
        if self.platform == Platform::X64 {
            wanted.push(("cet", hardening.cet));
        }
        let mut missing: Vec<String> = wanted.iter().filter(|w| !w.1).map(|w| w.0.to_owned()).collect();
        if hardening.machine != self.platform.machine() {
            missing.push(format!("machine {}", self.platform.name()));
        }
        if !missing.is_empty() {
            return Err(fail(format!("{} lacks: {}.", exe.display(), missing.join(", "))));
        }
        Ok(wanted.iter().map(|w| w.0).collect())
    }

    fn check_paths(&self, exe: &Path, bytes: &[u8]) -> Result<()> {
        let cargo = &self.cargo;
        let folders = [&self.root, &cargo.target, &cargo.home, &cargo.rustup, &cargo.user];
        let mut leaks = BTreeSet::new();
        for folder in folders {
            let folder = unicode(folder)?;
            if names_path(bytes, &folder) {
                leaks.insert(folder);
            }
        }
        if !leaks.is_empty() {
            let names: Vec<_> = leaks.into_iter().collect();
            return Err(fail(format!(
                "{} contains paths of this PC: {}.",
                exe.display(),
                names.join(", ")
            )));
        }
        Ok(())
    }

    /// The executable and the language files in the result folder; their paths, sizes and hashes.
    fn publish(&self, exe: &Path) -> Result<Vec<(String, u64, String)>> {
        let language = self.bin.join("language");
        fs::create_dir_all(&language).at(&language)?;
        let copy = |from: &Path, to: &Path| fs::copy(from, to).at(to).map(drop);
        let mut files = vec![self.bin.join(self.exe_name())];
        copy(exe, &files[0])?;
        if !self.release {
            copy(&exe.with_file_name("WSA_Rust.pdb"), &self.bin.join("WSA_Rust.pdb"))?;
        }
        for old in files_with_extension(&language, "lng").at(&language)? {
            fs::remove_file(&old).at(&old)?;
        }
        let source = self.root.join("resources\\language");
        for file in files_with_extension(&source, "lng").at(&source)? {
            let to = language.join(file.file_name().unwrap_or_default());
            copy(&file, &to)?;
            files.push(to);
        }
        files
            .iter()
            .map(|file| {
                let (size, sha256) = sha256(file)?;
                Ok((shown(&self.bin, file), size, sha256))
            })
            .collect()
    }
}

/// The folders of this repository's crates that the app needs, from `cargo metadata`: everything but
/// what only tests use.
pub fn own_crates(metadata: &Value) -> Result<Vec<PathBuf>> {
    let id = |value: &Value| value.string().unwrap_or_default().to_owned();
    let packages: HashMap<String, &Value> = metadata
        .get("packages")
        .items()
        .iter()
        .map(|p| (id(p.get("id")), p))
        .collect();
    let nodes: HashMap<String, &Value> = metadata
        .get("resolve")
        .get("nodes")
        .items()
        .iter()
        .map(|n| (id(n.get("id")), n))
        .collect();
    let local = |package: &Value| package.get("source").string().is_none();
    let app = packages
        .iter()
        .find(|(_, p)| p.get("name").string() == Some("wsa-platform") && local(p))
        .ok_or_else(|| fail("cargo metadata does not list wsa-platform"))?;
    let mut queue = VecDeque::from([app.0.clone()]);
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    while let Some(next) = queue.pop_front() {
        if !seen.insert(next.clone()) {
            continue;
        }
        let (Some(package), Some(node)) = (packages.get(&next), nodes.get(&next)) else {
            return Err(fail(format!("cargo metadata does not describe {next}")));
        };
        if local(package) {
            let manifest = PathBuf::from(id(package.get("manifest_path")));
            folders.extend(manifest.parent().map(Path::to_path_buf));
        }
        for dependency in node.get("deps").items() {
            let kinds = dependency.get("dep_kinds").items();
            if kinds.iter().any(|k| k.get("kind").string() != Some("dev")) {
                queue.push_back(id(dependency.get("pkg")));
            }
        }
    }
    Ok(folders)
}

/// The files of a dep-info line (`<exe>: <file> <file>`), where a space in a name is written `\ `.
pub fn dependencies(line: &str) -> Vec<String> {
    let files = line.split_once(".exe: ").map_or(line, |(_, files)| files);
    let mut out = vec![String::new()];
    let mut chars = files.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.next_if_eq(&' ').is_some() => out.last_mut().expect("never empty").push(' '),
            ' ' => out.push(String::new()),
            c => out.last_mut().expect("never empty").push(c),
        }
    }
    out.retain(|file| !file.is_empty());
    out
}

/// Whether a file names the folder: in UTF-8 or UTF-16, with either slash, in any case.
pub fn names_path(bytes: &[u8], folder: &str) -> bool {
    [folder.to_owned(), folder.replace('\\', "/")].iter().any(|text| {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        [text.as_bytes(), &utf16].iter().any(|needle| {
            let first = needle.first().map_or(0, u8::to_ascii_lowercase);
            bytes
                .windows(needle.len().max(1))
                .any(|window| window[0].to_ascii_lowercase() == first && window.eq_ignore_ascii_case(needle))
        })
    })
}

fn hardening_json(h: &Hardening) -> Json {
    Json::Object(vec![
        ("machine", Json::Text(format!("0x{:04X}", h.machine))),
        ("linker", Json::Text(h.linker.clone())),
        ("aslr", Json::Bool(h.aslr)),
        ("dep", Json::Bool(h.dep)),
        ("controlFlowGuard", Json::Bool(h.control_flow_guard)),
        ("cet", Json::Bool(h.cet)),
        ("reproducible", Json::Bool(h.reproducible)),
        ("systemDllsOnly", Json::Bool(h.system_dlls_only)),
        ("staticCrt", Json::Bool(h.static_crt)),
        ("imports", Json::texts(&h.imports)),
    ])
}

fn unicode(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| fail(format!("{}: not a Unicode path", path.display())))
}
