// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Google Play services' check-in: the device's ID, and the refresh after a registration.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io};

use wsa_guest::errno;
use wsa_proto::apk::Status;

use super::{booted, System, OUTPUT_LIMIT};
use crate::sys::{self, Watch};
use crate::text;

/// The largest part of Checkin.xml that is read.
const MOST_PREFERENCES: u64 = 256 * 1024;

/// Where Android's apps keep their data.
pub struct Paths {
    /// `/data/data`.
    pub data: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            data: "/data/data".into(),
        }
    }
}

impl Paths {
    /// Play services' preferences.
    fn preferences(&self) -> PathBuf {
        self.data.join("com.google.android.gms/shared_prefs")
    }

    /// Play services' check-in preferences; empty without the file.
    fn checkin(&self) -> Vec<u8> {
        let mut text = Vec::new();
        if let Ok(file) = fs::File::open(self.preferences().join("Checkin.xml")) {
            let _ = file.take(MOST_PREFERENCES).read_to_end(&mut text);
        }
        text
    }
}

/// Prints the Google Services Framework ID and nothing else; exit code 1 while there is none.
///
/// Play services announce CHECKIN_COMPLETE before their preferences reach the disk
/// (SharedPreferences.apply), so the registration app may ask first: then this waits for
/// Checkin.xml to be written (inotify), at most 20 s - the time a broadcast receiver has.
#[must_use]
pub fn print_gsf_id(paths: &Paths) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    let watch = Watch::new().ok();
    if let Some(watch) = &watch {
        let _ = watch.add(&paths.preferences()); // before the first read
    }
    loop {
        if let Some(id) = text::gsf_id(&paths.checkin()) {
            let mut out = io::stdout();
            return i32::from(out.write_all(id.as_bytes()).and_then(|()| out.flush()).is_err());
        }
        if !watch.as_ref().is_some_and(|watch| watch.wait(deadline)) {
            return 1;
        }
    }
}

/// Play services learn whether Google accepts this device's ID only when they check in, on their
/// own every 6.5 days (gservices "checkin_interval"), and keep the answer until the next one
/// (gservices "uncertified_status"). A registration made in between does not reach the device
/// before that (#136). This starts a check-in at once (Play services' receiver takes the request
/// from root, it ignores an ordinary adb shell; `--include-stopped-packages` in case the user
/// stopped them) and waits (inotify) until Checkin.xml records a newer successful check-in and,
/// after it, a newer CHECKIN_COMPLETE broadcast, at most `wait`. They announce the check-in once
/// they have taken in Google's answer, so the answer read after this is the new one.
fn check_in_with_google(system: &dyn System, paths: &Paths, wait: Duration) -> Result<(), Vec<u8>> {
    const SUCCEEDED: &str = "CheckinService_lastCheckinSuccessTime";
    const ANNOUNCED: &str = "CheckinService_checkinCompleteBroadcastTime";
    let watch = Watch::new().and_then(|watch| watch.add(&paths.preferences()).map(|()| watch)); // before the first read
    let watch = watch
        .map_err(|e| format!("Could not watch Google Play services' check-in: {}", errno::text(&e)).into_bytes())?;
    let times = || {
        let preferences = paths.checkin();
        [SUCCEEDED, ANNOUNCED].map(|name| text::checkin_number(&preferences, name))
    };
    let before = times();
    let mut output = Vec::new();
    let request: [&[u8]; 10] = [
        b"/system/bin/cmd",
        b"activity",
        b"broadcast",
        b"--user",
        b"0",
        b"--include-stopped-packages",
        b"-a",
        b"android.server.checkin.CHECKIN_NOW",
        b"-n",
        b"com.google.android.gms/.checkin.CheckinServiceImposeReceiver",
    ];
    if system.run(&request, &mut output, OUTPUT_LIMIT) != 0 {
        return Err([
            b"Could not ask Google Play services to check in: ",
            text::trimmed(&output),
        ]
        .concat());
    }
    let deadline = Instant::now() + wait;
    loop {
        if times()
            .iter()
            .zip(&before)
            .all(|(now, before)| text::is_newer(now, before))
        {
            return Ok(());
        }
        if !watch.wait(deadline) {
            return Err(b"Google Play services did not finish their check-in with Google. Is Android online?".to_vec());
        }
    }
}

/// Removes a cache file, walking only fixed folders: a link in app-owned storage must not redirect
/// an elevated unlink. A cache that is not there is removed already.
fn remove_verdict_cache(data: &Path, folders: &[&str], file: &str) -> io::Result<()> {
    let missing_is_done = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(e)
        }
    };
    let mut folder = sys::open_dir(data)?;
    for name in folders {
        folder = match sys::open_dir_at(Some(folder.as_fd()), name.as_bytes()) {
            Ok(next) => next,
            Err(e) => return missing_is_done(e),
        };
    }
    sys::unlink_at(folder.as_fd(), file).or_else(missing_is_done)
}

/// Refreshes Google Play's verdict on this device after a registration: the answer to a
/// `RefreshGooglePlay` request. `wait` is how long a check-in may take.
pub(super) fn refresh(system: &dyn System, paths: &Paths, wait: Duration) -> (Status, Vec<u8>) {
    match try_refresh(system, paths, wait) {
        Ok(message) => (Status::Done, message),
        Err(message) => (Status::Failed, message),
    }
}

fn try_refresh(system: &dyn System, paths: &Paths, wait: Duration) -> Result<Vec<u8>, Vec<u8>> {
    const STORE: &str = "com.android.vending";
    const SERVICES: &str = "com.google.android.gms";
    if !booted(system, Duration::from_secs(5 * 60)) {
        return Err(b"Android did not finish starting".to_vec());
    }
    let mut output = Vec::new();
    let path: [&[u8]; 6] = [
        b"/system/bin/cmd",
        b"package",
        b"path",
        b"--user",
        b"0",
        STORE.as_bytes(),
    ];
    if system.run(&path, &mut output, OUTPUT_LIMIT) != 0 || !text::contains(&output, "package:") {
        return Err(b"Google Play Store is not installed for the primary Android user".to_vec());
    }
    if text::gsf_id(&paths.checkin()).is_none() {
        return Err(b"Google Play services have not checked in yet".to_vec());
    }
    // The check-in first: the verdict is Google's signed answer, fetched again once its cache is
    // gone. Removed before the check-in, Play services starting up could fetch it from a server
    // that has not seen the check-in yet, and keep the old answer for days.
    check_in_with_google(system, paths, wait)?;
    // Either running package can put the old verdict back. Stop both before changing either file.
    for package in [STORE, SERVICES] {
        output.clear();
        let stop: [&[u8]; 6] = [
            b"/system/bin/cmd",
            b"activity",
            b"force-stop",
            b"--user",
            b"0",
            package.as_bytes(),
        ];
        if system.run(&stop, &mut output, OUTPUT_LIMIT) != 0 {
            return Err([format!("Could not stop {package}: ").as_bytes(), text::trimmed(&output)].concat());
        }
    }
    let store = remove_verdict_cache(&paths.data, &[STORE, "cache"], "gmscompliance.pb");
    let services = remove_verdict_cache(&paths.data, &[SERVICES, "files", "gmscompliance", "shared"], "cache.pb");
    for (app, removed) in [("Google Play Store", store), ("Google Play services", services)] {
        if let Err(e) = removed {
            return Err(format!("Could not clear the verdict cache in {app}: {}", errno::text(&e)).into_bytes());
        }
    }
    // Google's answer, or none at all when it could not be read.
    Ok(system.google_answer().map_or(Vec::new(), |google| {
        google
            .lines(&text::gsf_id(&paths.checkin()).unwrap_or_default())
            .into_bytes()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::tests::{Fake, Folder};
    use crate::text::GoogleAnswer;

    const SOON: Duration = Duration::from_millis(300);

    fn checkin(folder: &Folder, id: &str, time: u64) {
        let dir = folder.path.join("com.google.android.gms/shared_prefs");
        fs::create_dir_all(&dir).unwrap();
        let text = format!(
            "<string name=\"android_id\">{id}</string><long name=\"CheckinService_lastCheckinSuccessTime\" \
             value=\"{time}\" /><long name=\"CheckinService_checkinCompleteBroadcastTime\" value=\"{time}\" />"
        );
        fs::write(dir.join("new"), text).unwrap();
        fs::rename(dir.join("new"), dir.join("Checkin.xml")).unwrap();
    }

    #[test]
    fn refreshes_after_a_check_in() {
        let folder = Folder::new("refresh");
        checkin(&folder, "42", 100);
        let cache = folder.path.join("com.android.vending/cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("gmscompliance.pb"), "old").unwrap();
        let paths = Paths {
            data: folder.path.clone(),
        };
        let fake = Fake {
            google: Some(GoogleAnswer {
                status: "1".into(),
                until: "99".into(),
            }),
            ..Fake::on_run(|args, output| {
                if args.contains(&"path") {
                    output.extend(b"package:/data/app/vending.apk\n");
                }
                if args.contains(&"broadcast") {
                    checkin(&folder, "42", 200); // written while the launcher watches
                }
                0
            })
        };
        let (status, message) = refresh(&fake, &paths, Duration::from_secs(5));
        assert_eq!(
            String::from_utf8(message).unwrap(),
            "android_id=42\nuncertified_status=1\nuncertified_status_expiration_time_ms=99\n"
        );
        assert_eq!(status, Status::Done);
        assert!(!cache.join("gmscompliance.pb").exists());
        assert_eq!(fake.commands().iter().filter(|c| c.contains("force-stop")).count(), 2);
    }

    #[test]
    fn an_old_check_in_is_not_enough() {
        let folder = Folder::new("old");
        let paths = Paths {
            data: folder.path.clone(),
        };
        let fake = Fake::on_run(|_, output| {
            output.extend(b"package:x");
            0
        });
        let (status, message) = refresh(&fake, &paths, SOON);
        assert_eq!(
            (status, message),
            (Status::Failed, b"Google Play services have not checked in yet".to_vec())
        );
        checkin(&folder, "42", 100);
        let (status, message) = refresh(&fake, &paths, SOON);
        assert_eq!(status, Status::Failed);
        assert!(message.starts_with(b"Google Play services did not finish"));
        assert!(!fake.commands().iter().any(|c| c.contains("force-stop")));
    }

    #[test]
    fn links_never_redirect_the_unlink() {
        let folder = Folder::new("links");
        let victim = folder.path.join("victim");
        fs::create_dir_all(&victim).unwrap();
        fs::write(victim.join("cache.pb"), "keep").unwrap();
        fs::create_dir_all(folder.path.join("data/app")).unwrap();
        std::os::unix::fs::symlink(&victim, folder.path.join("data/app/files")).unwrap();
        let data = folder.path.join("data");
        assert!(remove_verdict_cache(&data, &["app", "files"], "cache.pb").is_err());
        assert!(victim.join("cache.pb").exists());
        // A link in place of the file is removed itself.
        std::os::unix::fs::symlink(victim.join("cache.pb"), data.join("app/cache.pb")).unwrap();
        remove_verdict_cache(&data, &["app"], "cache.pb").unwrap();
        assert!(victim.join("cache.pb").exists() && !data.join("app/cache.pb").exists());
        remove_verdict_cache(&data, &["absent", "x"], "cache.pb").unwrap();
        remove_verdict_cache(&data, &["app"], "absent").unwrap();
        assert!(remove_verdict_cache(&folder.path.join("no"), &["app"], "x").is_err());
    }
}
