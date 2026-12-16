// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `--install`: the apps the host on Windows sends, and the other requests of vsock port `WSAP`
//! (`wsa_proto::apk`).

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{chown, DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use wsa_guest::errno;
use wsa_proto::apk::{self, FileKind, InstallFile, InstallHeader, RequestKind, Status};

use super::{booted, play, said, System, OUTPUT_LIMIT};
use crate::text;

/// `AID_EXT_OBB_RW`, the group of `Android/obb/<package>`.
const EXT_OBB_GROUP: u32 = 1079;
/// How long a request waits for the end of the boot.
const BOOT: Duration = Duration::from_secs(5 * 60);
/// How long a query does: the dialog on Windows waits for it.
const QUERY_BOOT: Duration = Duration::from_secs(2);
/// How long a check-in of Play services may take.
const CHECK_IN: Duration = Duration::from_secs(60);

/// The folders an installation writes to.
pub struct Paths {
    /// Where `adb install` puts its files too.
    pub staging: PathBuf,
    /// The expansion files of every app.
    pub obb: PathBuf,
    /// Where Android's apps keep their data.
    pub data: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            staging: "/data/local/tmp".into(),
            obb: "/data/media/0/Android/obb".into(),
            data: "/data/data".into(),
        }
    }
}

type Answer = (Status, Vec<u8>);

fn failed(message: impl Into<Vec<u8>>) -> Answer {
    (Status::Failed, message.into())
}

fn invalid(message: impl Into<Vec<u8>>) -> Answer {
    (Status::Invalid, message.into())
}

/// Serves the one request of a connection; the exit code.
pub fn serve(from: &mut impl Read, mut to: impl Write, system: &dyn System, paths: &Paths) -> i32 {
    let mut header = [0u8; InstallHeader::SIZE];
    if from.read_exact(&mut header).is_err() {
        return 1; // the host went away
    }
    let (status, message) = match InstallHeader::decode(&header) {
        Ok(header) => answer(&header, from, &mut to, system, paths),
        Err(_) => invalid("Unsupported request"),
    };
    let _ = to.write_all(&text::answer(status, &message));
    i32::from(matches!(status, Status::Failed | Status::Invalid))
}

fn answer(
    header: &InstallHeader,
    from: &mut impl Read,
    to: &mut impl Write,
    system: &dyn System,
    paths: &Paths,
) -> Answer {
    // The name's length was checked with the header (0 for the requests without a package).
    let mut package = vec![0u8; header.package_length as usize];
    if !package.is_empty() && (from.read_exact(&mut package).is_err() || !text::is_package(&package)) {
        return invalid("Invalid package name");
    }
    let Ok(kind) = header.kind() else {
        return invalid("Unsupported request");
    };
    match kind {
        RequestKind::RefreshGooglePlay => play::refresh(
            system,
            &play::Paths {
                data: paths.data.clone(),
            },
            CHECK_IN,
        ),
        RequestKind::InstalledPackages => installed_packages(system),
        RequestKind::Developer => developer(system, header.count == 1),
        RequestKind::Query => query(system, &package),
        RequestKind::List | RequestKind::Uninstall | RequestKind::Clear if !booted(system, BOOT) => {
            failed("Android did not finish starting")
        }
        RequestKind::List => list(system),
        RequestKind::Uninstall => manage(system, b"uninstall", &package),
        RequestKind::Clear => manage(system, b"clear", &package),
        RequestKind::Install => {
            install(header.count, &package, from, to, system, paths).unwrap_or_else(|answer| answer)
        }
    }
}

/// All installed packages for user 0, including system apps, as `pm`'s `package:` lines.
fn installed_packages(system: &dyn System) -> Answer {
    if !booted(system, QUERY_BOOT) {
        return (Status::NotReady, Vec::new());
    }
    let mut packages = Vec::new();
    let args: [&[u8]; 6] = [b"/system/bin/cmd", b"package", b"list", b"packages", b"--user", b"0"];
    let code = system.run(&args, &mut packages, 1 << 20);
    if code != 0 || packages.is_empty() || packages.len() > apk::MAX_MESSAGE {
        return failed("Could not read the complete Android package list");
    }
    (Status::Done, packages)
}

/// WSA's developer mode as its own switch applies it.
fn developer(system: &dyn System, enabled: bool) -> Answer {
    if !booted(system, QUERY_BOOT) {
        return (Status::NotReady, Vec::new());
    }
    let value: &[u8] = if enabled { b"1" } else { b"0" };
    let mut output = Vec::new();
    for setting in ["development_settings_enabled", "adb_enabled"] {
        let args: [&[u8]; 6] = [
            b"/system/bin/cmd",
            b"settings",
            b"put",
            b"global",
            setting.as_bytes(),
            value,
        ];
        if system.run(&args, &mut output, OUTPUT_LIMIT) != 0 {
            return failed(said(&output, &format!("Cannot set {setting}")));
        }
    }
    let wifi: [&[u8]; 6] = [
        b"/system/bin/cmd",
        b"settings",
        b"put",
        b"global",
        b"adb_wifi_enabled",
        b"0",
    ];
    system.run(&wifi, &mut output, OUTPUT_LIMIT);
    let switch: &[u8] = if enabled { b"enable" } else { b"disable" };
    let activity = b"com.android.settings/com.android.settings.Settings$DevelopmentSettingsActivity";
    system.run(
        &[b"/system/bin/cmd", b"package", switch, activity],
        &mut output,
        OUTPUT_LIMIT,
    );
    (Status::Done, Vec::new())
}

/// The installed version of `package`. It never waits for the end of the boot.
fn query(system: &dyn System, package: &[u8]) -> Answer {
    if !booted(system, QUERY_BOOT) {
        return (Status::NotReady, Vec::new());
    }
    let mut dump = Vec::new();
    let code = system.run(&[b"/system/bin/dumpsys", b"package", package], &mut dump, 8 << 20);
    match text::installed_version(&dump, package) {
        Some(version) if code == 0 => (Status::Done, version),
        _ => (Status::NotInstalled, Vec::new()),
    }
}

/// The user's apps (installed by them, not with the image) with their version codes and names.
fn list(system: &dyn System) -> Answer {
    let mut output = Vec::new();
    let args: [&[u8]; 7] = [
        b"/system/bin/cmd",
        b"package",
        b"list",
        b"packages",
        b"-3",
        b"--show-versioncode",
        b"--show-label",
    ];
    if system.run(&args, &mut output, 1 << 20) != 0 {
        return failed(text::trimmed(&output));
    }
    (Status::Done, text::app_list(&output))
}

/// The answer to a command of the package manager, which says "Success" when it did it.
fn package_manager(code: i32, output: &[u8]) -> Answer {
    let done = code == 0 && text::contains(output, "Success");
    let message = said(output, "The package manager did not run").to_vec();
    (if done { Status::Done } else { Status::Failed }, message)
}

/// An app removed, or its data cleared, by the package manager.
fn manage(system: &dyn System, what: &[u8], package: &[u8]) -> Answer {
    let mut output = Vec::new();
    let code = system.run(
        &[b"/system/bin/cmd", b"package", what, package],
        &mut output,
        OUTPUT_LIMIT,
    );
    package_manager(code, &output)
}

/// A folder of its own, only for root, removed whatever happens.
struct Staging(PathBuf);

impl Staging {
    fn new(root: &Path) -> Result<Self, Answer> {
        let dir = root.join(format!("wsa-rust-install-{}", std::process::id()));
        remove_tree(&dir);
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => Ok(Self(dir)),
            Err(e) => Err(failed(format!("Cannot create {}: {}", dir.display(), errno::text(&e)))),
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

/// Removes a folder and the files in it; links are removed, never followed.
fn remove_tree(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let _ = fs::remove_dir(dir);
}

struct Staged {
    kind: FileKind,
    name: String,
    path: PathBuf,
}

/// Stores the files, installs the APKs with the package manager (as `adb install-multiple` does)
/// and moves the expansion files to `Android/obb/<package>`.
fn install(
    count: u32,
    package: &[u8],
    from: &mut impl Read,
    to: &mut impl Write,
    system: &dyn System,
    paths: &Paths,
) -> Result<Answer, Answer> {
    let staging = Staging::new(&paths.staging)?;
    let files = receive(count, from, &staging.0)?;
    let _ = to.write_all(&[Status::Received.raw()]);

    // wsa-elevated listens from early in the boot, the package manager comes with system_server:
    // the host may have started Android for this very installation.
    if !booted(system, BOOT) {
        return Err(failed("Android did not finish starting"));
    }
    // The package manager reads the files from this root process (as from `adb install-multiple`).
    let mut args: Vec<&[u8]> = vec![b"/system/bin/cmd", b"package", b"install", b"-r"];
    let apks = files.iter().filter(|file| file.kind == FileKind::Apk);
    args.extend(apks.map(|file| file.path.as_os_str().as_encoded_bytes()));
    if args.len() == 4 {
        return Err(invalid("No APK to install"));
    }
    let mut output = Vec::new();
    let code = system.run(&args, &mut output, OUTPUT_LIMIT);
    let answer = package_manager(code, &output);
    if answer.0 == Status::Done {
        let package = String::from_utf8_lossy(package);
        for file in files.iter().filter(|file| file.kind == FileKind::Obb) {
            place_obb(system, paths, &package, file).map_err(failed)?;
        }
    }
    Ok(answer)
}

/// Stores the files of an installation in `staging`.
fn receive(count: u32, from: &mut impl Read, staging: &Path) -> Result<Vec<Staged>, Answer> {
    let mut files: Vec<Staged> = Vec::new();
    let mut total = 0;
    let mut buffer = vec![0u8; 1 << 20];
    for _ in 0..count {
        let mut record = [0u8; InstallFile::SIZE];
        let record = from
            .read_exact(&mut record)
            .ok()
            .and_then(|()| InstallFile::decode(&record, total).ok());
        let Some(record) = record else {
            return Err(invalid("Invalid file entry"));
        };
        let Ok(kind) = FileKind::try_from(record.kind) else {
            return Err(invalid("Invalid file entry"));
        };
        let mut name = vec![0u8; record.name_length as usize];
        let good = from.read_exact(&mut name).is_ok() && apk::is_valid_file_name(&name);
        let Some(name) = String::from_utf8(name).ok().filter(|_| good) else {
            return Err(invalid("Invalid file name"));
        };
        if files.iter().any(|file| file.name == name) {
            return Err(invalid(format!("A file name repeats: {name}")));
        }
        let path = staging.join(&name);
        store(from, &path, record.size, &mut buffer)
            .map_err(|e| failed(format!("Receiving {name} failed: {}", errno::text(&e))))?;
        total += record.size; // at most apk::MAX_BYTES, checked with the record
        files.push(Staged { kind, name, path });
    }
    Ok(files)
}

fn store(from: &mut impl Read, path: &Path, size: u64, buffer: &mut [u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(path)?;
    let mut left = size;
    while left > 0 {
        let chunk = usize::try_from(left).unwrap_or(usize::MAX).min(buffer.len());
        let chunk = &mut buffer[..chunk];
        from.read_exact(chunk)?;
        file.write_all(chunk)?;
        left -= chunk.len() as u64;
    }
    Ok(())
}

/// An expansion file goes where the app looks for it: `Android/obb/<package>`, owned by the app and
/// the `ext_obb` group as Android's own storage gives it to an app, labelled for external storage.
fn place_obb(system: &dyn System, paths: &Paths, package: &str, file: &Staged) -> Result<(), String> {
    let app = fs::metadata(paths.data.join(package))
        .map_err(|_| "The app's data folder is missing after its installation".to_owned())?;
    let dir = paths.obb.join(package);
    let made = match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => fs::set_permissions(&dir, Permissions::from_mode(0o2770)),
    };
    made.map_err(|e| format!("Cannot create {}: {}", dir.display(), errno::text(&e)))?;
    let to = dir.join(&file.name);
    if let Err(e) = move_file(&file.path, &to) {
        let _ = fs::remove_file(&to);
        return Err(format!(
            "Cannot place the expansion file {}: {}",
            file.name,
            errno::text(&e)
        ));
    }
    chown(&dir, Some(app.uid()), Some(EXT_OBB_GROUP))
        .and_then(|()| chown(&to, Some(app.uid()), Some(EXT_OBB_GROUP)))
        .and_then(|()| fs::set_permissions(&to, Permissions::from_mode(0o660)))
        .map_err(|e| format!("Cannot give the expansion file to the app: {}", errno::text(&e)))?;
    let label: [&[u8]; 3] = [b"/system/bin/restorecon", b"-R", dir.as_os_str().as_encoded_bytes()];
    system.run(&label, &mut Vec::new(), OUTPUT_LIMIT);
    Ok(())
}

/// Moved when it can be; WSA mounts the shared storage on its own (rename: EXDEV), so mostly
/// copied, and then on the disk before this returns.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {}
        moved => return moved,
    }
    copy_file(from, to)?;
    let _ = fs::remove_file(from);
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut target = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(to)?;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match source.read(&mut buffer) {
            Ok(0) => return target.sync_all(),
            Ok(n) => target.write_all(&buffer[..n])?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests;
