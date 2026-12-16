// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A copy of Android's data and its return (port of `legacy/src/core/Backup.{h,cpp}`): the disks
//! WSA keeps per user in the package's LocalCache (`userdata.<n>.vhdx`, `metadata.<n>.vhdx`),
//! copied while WSA is stopped. Administrator (stopping WSA).
use crate::config::{PACKAGE_FAMILY, PRODUCT};
use crate::progress::Progress;
use crate::text::{Message, Result, msg, path_arg};
use std::path::{Path, PathBuf};
use wsa_hyperv::{StopToken, VmStop};
use wsa_lang::ids::{
    IDS_APK_NO_WSA, IDS_BACKUP_COPYING, IDS_BACKUP_NO_DATA, IDS_BACKUP_NO_SPACE, IDS_BACKUP_NOT_ONE, IDS_CANCELED,
    IDS_STATUS_WSA_STOP_FAILED,
};

/// The backup's description in its folder.
pub const INFO_FILE: &str = "backup.json";
const ERROR_REQUEST_ABORTED: u32 = 1235;
/// Room left over besides the disks when copying.
const SPARE: u64 = 256 << 20;

/// The data a restoration replaced, kept in LocalCache until the next restoration
/// ("WSA-Rust data before restore"; C++ "WSA-Next data before restore").
#[must_use]
pub fn previous_folder_name() -> String {
    format!("{PRODUCT} data before restore")
}

/// A new backup's folder name: "WSA-Rust data 2026-11-30 21.05" (C++ "WSA-Next data ...").
#[must_use]
pub fn backup_folder_name(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> String {
    format!("{PRODUCT} data {}", stamp(year, month, day, hour, minute, true))
}

/// Local time as text: "2026-11-30 21:05", or with a dot for a file name (no colon there).
#[must_use]
pub fn stamp(year: u16, month: u16, day: u16, hour: u16, minute: u16, for_file_name: bool) -> String {
    let sep = if for_file_name { '.' } else { ':' };
    format!("{year:04}-{month:02}-{day:02} {hour:02}{sep}{minute:02}")
}

fn now(for_file_name: bool) -> String {
    let (y, mo, d, h, mi) = crate::sys::local_time();
    stamp(y, mo, d, h, mi, for_file_name)
}

/// The package's LocalCache folder; empty when Windows does not know the local data folder.
#[must_use]
pub fn data_folder() -> PathBuf {
    crate::sys::known_folder(&crate::sys::FOLDERID_LocalAppData, 0)
        .map(|local| local.join("Packages").join(PACKAGE_FAMILY).join("LocalCache"))
        .unwrap_or_default()
}

/// The Android disks in LocalCache now.
#[must_use]
pub fn data_disks() -> Vec<PathBuf> {
    disks_in(&data_folder())
}

/// `userdata.*.vhdx` or `metadata.*.vhdx` (compared as the C++ did, with case).
#[must_use]
pub fn is_data_disk(name: &str) -> bool {
    name.ends_with(".vhdx") && (name.starts_with("userdata.") || name.starts_with("metadata."))
}

fn disks_in(folder: &Path) -> Vec<PathBuf> {
    let mut disks: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| is_data_disk(&n.to_string_lossy())))
        .collect();
    disks.sort();
    disks
}

fn size_of(files: &[PathBuf]) -> u64 {
    files.iter().map(|f| std::fs::metadata(f).map_or(0, |m| m.len())).sum()
}

/// A backup folder's `backup.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    /// Local time, "2026-11-30 21:05".
    pub created: String,
    /// The Android release installed when it was made.
    pub release: String,
    pub bytes: u64,
}

/// A backup folder's description; `None` when the folder holds no backup (`Read`).
#[must_use]
pub fn read(folder: &Path) -> Option<Info> {
    let text = std::fs::read(folder.join(INFO_FILE)).ok()?;
    let root = wsa_manifest::json::parse(&text).ok()?;
    if !root.is_object() {
        return None;
    }
    let info = Info {
        created: root.string_or("created", ""),
        release: root.string_or("release", ""),
        bytes: root.get("bytes").uint().unwrap_or(0),
    };
    if disks_in(folder).is_empty() {
        return None;
    }
    Some(info)
}

/// `backup.json` as the C++ wrote it (members in key order, two-space indent, a final newline).
#[must_use]
pub fn info_json(created: &str, release: &str, bytes: u64, files: &[String]) -> String {
    let value = serde_json::json!({
        "bytes": bytes,
        "created": created,
        "files": files,
        "release": release,
    });
    let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
    text.push('\n');
    text
}

/// Copies `files` into `to` with one progress for all of them (by bytes); a stop cancels (`CopyAll`).
fn copy_all(files: &[PathBuf], to: &Path, sink: &dyn Fn(&Progress), stop: &StopToken) -> Result<()> {
    let all = size_of(files);
    let mut progress = Progress {
        total: all,
        steps: files.len() as i32,
        ..Progress::default()
    };
    let mut before = 0u64;
    for file in files {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        progress.step += 1;
        progress.phase = msg!(IDS_BACKUP_COPYING, &name);
        progress.permille = -2; // the new phase shows at once
        let copied = crate::sys::copy_file_with_progress(file, &to.join(&name), &mut |transferred| {
            if stop.is_stopped() {
                return false;
            }
            progress.done = before + transferred;
            #[allow(clippy::cast_possible_truncation)]
            let permille = (progress.done * 1000).checked_div(all).map_or(-1, |p| p as i32);
            if permille != progress.permille {
                // A message per step of the bar, not per megabyte.
                progress.permille = permille;
                sink(&progress);
            }
            true
        });
        if let Err(code) = copied {
            if code == ERROR_REQUEST_ABORTED || stop.is_stopped() {
                return Err(Message::Id(IDS_CANCELED));
            }
            return Err(Message::error(msg!(IDS_BACKUP_COPYING, name), code));
        }
        before += std::fs::metadata(file).map_or(0, |m| m.len());
    }
    Ok(())
}

fn stop_wsa() -> Result<()> {
    if crate::processes::stop() == VmStop::Failed {
        return Err(Message::Id(IDS_STATUS_WSA_STOP_FAILED));
    }
    Ok(())
}

fn io_error(path: &Path, e: &std::io::Error) -> Message {
    Message::error(path_arg(path), e.raw_os_error().unwrap_or(0) as u32)
}

/// Stops WSA and copies its data disks into a new folder "WSA-Rust data <date>" inside `parent`;
/// that folder (`Save`). `release`: the installed Android release, recorded.
pub fn save(parent: &Path, release: &str, progress: &dyn Fn(&Progress), stop: &StopToken) -> Result<PathBuf> {
    let (y, mo, d, h, mi) = crate::sys::local_time();
    save_disks(
        &data_disks(),
        parent,
        &backup_folder_name(y, mo, d, h, mi),
        release,
        progress,
        stop,
        &stop_wsa,
    )
}

/// [`save`] with the disks, the folder name and the stop of WSA given (tests).
pub fn save_disks(
    disks: &[PathBuf],
    parent: &Path,
    name: &str,
    release: &str,
    progress: &dyn Fn(&Progress),
    stop: &StopToken,
    stop_wsa: &dyn Fn() -> Result<()>,
) -> Result<PathBuf> {
    if disks.is_empty() {
        return Err(Message::Id(IDS_BACKUP_NO_DATA));
    }
    let bytes = size_of(disks);
    if let Some(free) = crate::sys::free_bytes(parent)
        && free < bytes + SPARE
    {
        return Err(msg!(
            IDS_BACKUP_NO_SPACE,
            wsa_net::format_bytes(bytes),
            path_arg(parent)
        ));
    }
    let target = parent.join(name);
    std::fs::create_dir_all(&target).map_err(|e| io_error(&target, &e))?;
    if let Err(e) = stop_wsa() {
        let _ = std::fs::remove_dir_all(&target);
        return Err(e);
    }
    if let Err(e) = copy_all(disks, &target, progress, stop) {
        let _ = std::fs::remove_dir_all(&target); // half a backup is none
        return Err(e);
    }
    let files: Vec<String> = disks
        .iter()
        .map(|d| {
            d.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    let info = target.join(INFO_FILE);
    std::fs::write(&info, info_json(&now(false), release, bytes, &files)).map_err(|e| io_error(&info, &e))?;
    Ok(target)
}

/// Stops WSA and puts the backup in `folder` in place of the data disks; the current ones move to
/// LocalCache\"WSA-Rust data before restore" (replacing what an earlier restoration left there)
/// (`Restore`).
pub fn restore(folder: &Path, progress: &dyn Fn(&Progress), stop: &StopToken) -> Result<()> {
    restore_into(folder, &data_folder(), progress, stop, &stop_wsa)
}

/// [`restore`] into a given data folder with the stop of WSA given (tests).
pub fn restore_into(
    folder: &Path,
    data: &Path,
    progress: &dyn Fn(&Progress),
    stop: &StopToken,
    stop_wsa: &dyn Fn() -> Result<()>,
) -> Result<()> {
    if read(folder).is_none() {
        return Err(msg!(IDS_BACKUP_NOT_ONE, path_arg(folder)));
    }
    let sources = disks_in(folder);
    if data.as_os_str().is_empty() || !data.is_dir() {
        return Err(Message::Id(IDS_APK_NO_WSA));
    }
    let needed = size_of(&sources);
    if let Some(free) = crate::sys::free_bytes(data)
        && free < needed + SPARE
    {
        return Err(msg!(IDS_BACKUP_NO_SPACE, wsa_net::format_bytes(needed), path_arg(data)));
    }
    stop_wsa()?;
    // The current disks step aside (a rename: same folder, same volume) and come back on a failure.
    let previous = data.join(previous_folder_name());
    let _ = std::fs::remove_dir_all(&previous);
    std::fs::create_dir_all(&previous).map_err(|e| io_error(&previous, &e))?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    // `copied`: the backup's disks may already be in `data` and go first. Before any copy (a
    // rename failed) nothing is deleted: the C++ deleted every name of the backup there, also the
    // current disk that could not be moved aside (legacy/src/core/Backup.cpp 171-180).
    let undo = |moved: &[(PathBuf, PathBuf)], copied: bool| {
        for s in sources.iter().filter(|_| copied) {
            if let Some(name) = s.file_name() {
                let _ = std::fs::remove_file(data.join(name));
            }
        }
        for (from, to) in moved {
            let _ = std::fs::rename(to, from);
        }
    };
    for disk in disks_in(data) {
        let aside = previous.join(disk.file_name().unwrap_or_default());
        if let Err(e) = std::fs::rename(&disk, &aside) {
            undo(&moved, false);
            return Err(io_error(&disk, &e));
        }
        moved.push((disk, aside));
    }
    if let Err(e) = copy_all(&sources, data, progress, stop) {
        undo(&moved, true);
        return Err(e);
    }
    Ok(())
}

/// The size of the data a restoration replaced, 0 when there is none (`PreviousBytes`).
#[must_use]
pub fn previous_bytes() -> u64 {
    let previous = data_folder().join(previous_folder_name());
    if previous.is_dir() {
        size_of(&disks_in(&previous))
    } else {
        0
    }
}

/// Removes the data a restoration replaced (`DiscardPrevious`).
pub fn discard_previous() -> Result<()> {
    let previous = data_folder().join(previous_folder_name());
    match std::fs::remove_dir_all(&previous) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(&previous, &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::tests::scratch;

    #[test]
    fn names_and_stamps() {
        assert_eq!(stamp(2026, 11, 30, 21, 5, false), "2026-11-30 21:05");
        assert_eq!(backup_folder_name(2026, 1, 2, 3, 4), "WSA-Rust data 2026-01-02 03.04");
        assert_eq!(previous_folder_name(), "WSA-Rust data before restore");
        assert!(is_data_disk("userdata.0.vhdx") && is_data_disk("metadata.1.vhdx"));
        assert!(!is_data_disk("system.vhdx") && !is_data_disk("userdata.0.VHDX"));
        let json = info_json("2026-11-30 21:05", "15.0.1", 10, &["userdata.0.vhdx".into()]);
        assert_eq!(
            json,
            "{\n  \"bytes\": 10,\n  \"created\": \"2026-11-30 21:05\",\n  \"files\": [\n    \"userdata.0.vhdx\"\n  ],\n  \"release\": \"15.0.1\"\n}\n"
        );
    }

    #[test]
    fn save_and_restore_round_trip() {
        let dir = scratch("backup");
        let data = dir.join("LocalCache");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("userdata.0.vhdx"), vec![1u8; 70_000]).unwrap();
        std::fs::write(data.join("metadata.0.vhdx"), b"meta").unwrap();
        std::fs::write(data.join("other.vhdx"), b"x").unwrap();
        let updates = std::sync::Mutex::new(0);
        let progress = |_: &Progress| *updates.lock().unwrap() += 1;
        let ok = || Ok(());
        let saved = save_disks(
            &disks_in(&data),
            &dir,
            "WSA-Rust data T",
            "15.0.1",
            &progress,
            &StopToken::never(),
            &ok,
        )
        .unwrap();
        assert_eq!(saved, dir.join("WSA-Rust data T"));
        let info = read(&saved).unwrap();
        assert_eq!((info.release.as_str(), info.bytes), ("15.0.1", 70_004));
        assert!(*updates.lock().unwrap() > 0);

        std::fs::write(data.join("userdata.0.vhdx"), b"new data").unwrap();
        restore_into(&saved, &data, &progress, &StopToken::never(), &ok).unwrap();
        assert_eq!(std::fs::read(data.join("userdata.0.vhdx")).unwrap(), vec![1u8; 70_000]);
        assert_eq!(
            std::fs::read(data.join(previous_folder_name()).join("userdata.0.vhdx")).unwrap(),
            b"new data"
        );
        assert!(read(&dir).is_none());
        assert_eq!(
            restore_into(&dir, &data, &progress, &StopToken::never(), &ok).unwrap_err(),
            msg!(IDS_BACKUP_NOT_ONE, path_arg(&dir))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_leave_nothing_half_done() {
        let dir = scratch("backup-fail");
        let empty: Vec<PathBuf> = Vec::new();
        let none = |_: &Progress| {};
        assert_eq!(
            save_disks(&empty, &dir, "x", "", &none, &StopToken::never(), &|| Ok(())).unwrap_err(),
            Message::Id(IDS_BACKUP_NO_DATA)
        );
        std::fs::write(dir.join("userdata.0.vhdx"), b"d").unwrap();
        let refused = || Err(Message::Id(IDS_STATUS_WSA_STOP_FAILED));
        assert!(save_disks(&disks_in(&dir), &dir, "B", "", &none, &StopToken::never(), &refused).is_err());
        assert!(!dir.join("B").exists());
        let source = wsa_hyperv::StopSource::new();
        source.request_stop();
        let e = save_disks(&disks_in(&dir), &dir, "C", "", &none, &source.token(), &|| Ok(())).unwrap_err();
        assert!(e.is_canceled());
        assert!(!dir.join("C").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
