// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What `wsa-elevate-exec` reads in the output of Android's commands and in Play services' files,
//! and the answers it makes of it. Bytes, not text: none of it has to be UTF-8.

use wsa_proto::apk;
use wsa_proto::lock::{CredentialKind, GuestMessage};

/// Where `needle` starts in `text`, from `from` on.
#[must_use]
pub fn find(text: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let tail = text.get(from..)?;
    if needle.is_empty() {
        return Some(from);
    }
    tail.windows(needle.len()).position(|w| w == needle).map(|at| from + at)
}

/// Whether `text` holds `needle`.
#[must_use]
pub fn contains(text: &[u8], needle: &str) -> bool {
    find(text, needle.as_bytes(), 0).is_some()
}

/// `text` without the line ends and spaces after it.
#[must_use]
pub fn trimmed(text: &[u8]) -> &[u8] {
    let end = text
        .iter()
        .rposition(|b| !b"\n\r ".contains(b))
        .map_or(0, |last| last + 1);
    &text[..end]
}

/// `text` up to the first of `ends`, or all of it.
fn until<'a>(text: &'a [u8], ends: &[u8]) -> &'a [u8] {
    let end = text.iter().position(|b| ends.contains(b)).unwrap_or(text.len());
    &text[..end]
}

/// Whether `name` is a package name an installation may carry: the characters and length of
/// [`apk::is_valid_package`], and not `.`, `..` or another name that starts with a dot. The name
/// becomes a folder under `Android/obb`, whose owner and mode change.
#[must_use]
pub fn is_package(name: &[u8]) -> bool {
    apk::is_valid_package(name) && !name.starts_with(b".")
}

/// An answer of vsock port `WSAP`: the status, a u16 length and the message, cut to what fits.
#[must_use]
pub fn answer(status: apk::Status, message: &[u8]) -> Vec<u8> {
    let message = &message[..message.len().min(apk::MAX_MESSAGE)];
    let mut out = vec![status.raw()];
    out.extend_from_slice(&(message.len() as u16).to_le_bytes());
    out.extend_from_slice(message);
    out
}

/// The digits of one entry in Play services' check-in preferences, either form:
/// `<string name="android_id">1234567890123456789</string>` or `<long name="..." value="123" />`.
/// Empty without the entry.
#[must_use]
pub fn checkin_number(preferences: &[u8], name: &str) -> String {
    let key = format!("name=\"{name}\"");
    let Some(at) = find(preferences, key.as_bytes(), 0) else {
        return String::new();
    };
    let after = &preferences[at + key.len()..];
    // Past '>' or value=".
    let digits = after.iter().skip_while(|b| !b.is_ascii_digit() && **b != b'<');
    digits
        .take_while(|b| b.is_ascii_digit())
        .map(|&b| char::from(b))
        .collect()
}

/// The Google Services Framework ID; `None` while Play services have not checked in (0 included).
#[must_use]
pub fn gsf_id(preferences: &[u8]) -> Option<String> {
    let id = checkin_number(preferences, "android_id");
    is_gsf_id(id.as_bytes()).then_some(id).filter(|id| id != "0")
}

/// Whether `id` is what the launcher may print as the ID: 1 to 20 decimal digits.
#[must_use]
pub fn is_gsf_id(id: &[u8]) -> bool {
    (1..=wsa_proto::registration::MAX_ID_LEN).contains(&id.len()) && id.iter().all(u8::is_ascii_digit)
}

/// Whether the time `now` (milliseconds since 1970 in decimal, empty without one) is later than
/// `before`: a longer number, or a larger one of the same length.
#[must_use]
pub fn is_newer(now: &str, before: &str) -> bool {
    !now.is_empty() && (before.is_empty() || (now.len(), now) > (before.len(), before))
}

/// The installed version of `package` in the package manager's dump, as the answer to a query
/// (`<versionCode>\n<versionName>`): in the block `Package [<package>]`, `versionCode=<n> minSdk=...`
/// and `versionName=<text>`.
#[must_use]
pub fn installed_version(dump: &[u8], package: &[u8]) -> Option<Vec<u8>> {
    let block = find(dump, &[b"Package [", package, b"]"].concat(), 0)?;
    let field = |key: &str| -> &[u8] {
        find(dump, key.as_bytes(), block).map_or(&[][..], |at| until(&dump[at + key.len()..], b" \r\n"))
    };
    let (code, name) = (field("versionCode="), field("versionName="));
    if code.is_empty() || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some([code, b"\n", name].concat())
}

/// The user's apps from the package manager's list: `package:<name> versionCode:<n> label:<label>`
/// lines (`--show-label`: patch frameworks/base 0009) become `<name> <n> <label>`, without the
/// labels when they would not fit in one answer.
#[must_use]
pub fn app_list(output: &[u8]) -> Vec<u8> {
    let (mut list, mut bare) = (Vec::new(), Vec::new());
    for line in output.split(|&b| b == b'\n') {
        let Some(mut line) = line.strip_prefix(b"package:") else {
            continue;
        };
        let mut label: &[u8] = &[];
        if let Some(at) = find(line, b" label:", 0) {
            label = trimmed(&line[at + 7..]);
            line = &line[..at];
        }
        let version = b" versionCode:";
        let app = match find(line, version, 0) {
            Some(at) => [&line[..at], b" ", &line[at + version.len()..]].concat(),
            None => line.to_vec(),
        };
        let app = trimmed(&app);
        bare.extend_from_slice(app);
        bare.push(b'\n');
        list.extend_from_slice(app);
        if !label.is_empty() {
            list.push(b' ');
            list.extend_from_slice(label);
        }
        list.push(b'\n');
    }
    if list.len() <= apk::MAX_MESSAGE {
        list
    } else {
        bare
    }
}

/// The kind of user 0's credential from LockSettingsService's dump (`CredentialType: PIN`);
/// `None` without one. What the dump does not tell counts as a password: the user is locked all
/// the same, and any text can be typed for one.
#[must_use]
pub fn credential_kind(dump: &[u8]) -> Option<CredentialKind> {
    const KEY: &[u8] = b"CredentialType:";
    let user = find(dump, b"User 0", 0).unwrap_or(0);
    let Some(at) = find(dump, KEY, user) else {
        return Some(CredentialKind::Password);
    };
    let kind = until(&dump[at + KEY.len()..], b"\r\n");
    let spaces = kind.iter().take_while(|&&b| b == b' ').count();
    let kind = kind[spaces..].to_ascii_lowercase();
    if kind.starts_with(b"none") {
        None
    } else if kind.starts_with(b"pin") {
        Some(CredentialKind::Pin)
    } else if kind.starts_with(b"pattern") {
        Some(CredentialKind::Pattern)
    } else {
        Some(CredentialKind::Password)
    }
}

/// What `cmd lock_settings verify` said of a credential; only its own words of success, with its
/// exit code 0, verify one.
#[must_use]
pub fn verification(code: i32, output: &[u8]) -> GuestMessage {
    if code == 0 && contains(output, "verified successfully") {
        GuestMessage::Verified
    } else if contains(output, "hrottled") {
        GuestMessage::Throttled
    } else if contains(output, "didn't match") {
        GuestMessage::Wrong
    } else {
        GuestMessage::Error
    }
}

/// Google's answer for this device's ID as the last check-in left it in Play services' settings
/// (gservices); an entry they lack is empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GoogleAnswer {
    /// `uncertified_status`: "1" while Google lets the ID in.
    pub status: String,
    /// `uncertified_status_expiration_time_ms`: until when, milliseconds since 1970.
    pub until: String,
}

impl GoogleAnswer {
    /// Takes one entry of the database; a value longer than 20 bytes is not one of Google's.
    pub fn set(&mut self, name: &[u8], value: &[u8]) {
        let value = if value.len() > 20 {
            String::new()
        } else {
            String::from_utf8_lossy(value).into_owned()
        };
        if name == b"uncertified_status" {
            self.status = value;
        } else {
            self.until = value;
        }
    }

    /// The message of a refresh: one `name=value` line each.
    #[must_use]
    pub fn lines(&self, android_id: &str) -> String {
        format!(
            "android_id={android_id}\nuncertified_status={}\nuncertified_status_expiration_time_ms={}\n",
            self.status, self.until
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::tests::Random;

    #[test]
    fn trims_and_finds() {
        assert_eq!(trimmed(b"Success \r\n\n"), b"Success");
        assert_eq!(trimmed(b" \n"), b"");
        assert_eq!(find(b"aXbX", b"X", 2), Some(3));
        assert_eq!(find(b"aXbX", b"X", 9), None);
        assert_eq!(find(b"", b"X", 0), None);
    }

    #[test]
    fn package_names_stay_in_their_folder() {
        for good in ["com.termux", "a.b_c", "org.X1"] {
            assert!(is_package(good.as_bytes()), "{good}");
        }
        for bad in [
            "", ".", "..", "...", ".a.b", "nodot", "a/b.c", "a.b/..", "a b.c", "a.b\0", "a-b.c",
        ] {
            assert!(!is_package(bad.as_bytes()), "{bad}");
        }
        assert!(!is_package([&b"a."[..], &[b'b'; 254]].concat().as_slice()));
    }

    #[test]
    fn answers_are_what_windows_reads() {
        let bytes = answer(apk::Status::Done, b"Success");
        let (read, taken) = apk::decode_answer(&bytes).unwrap();
        assert_eq!(
            (read.status, read.message, taken),
            (apk::Status::Done, b"Success".as_slice(), bytes.len())
        );
        let long = answer(apk::Status::Failed, &vec![b'x'; 70_000]);
        assert_eq!(apk::decode_answer(&long).unwrap().0.message.len(), apk::MAX_MESSAGE);
    }

    #[test]
    fn reads_the_check_in() {
        let xml = b"<map>\n<string name=\"android_id\">1234567890123456789</string>\n\
            <long name=\"CheckinService_lastCheckinSuccessTime\" value=\"1765000000000\" />\n\
            <string name=\"empty\"></string><string name=\"cut\">";
        assert_eq!(gsf_id(xml).as_deref(), Some("1234567890123456789"));
        assert_eq!(
            checkin_number(xml, "CheckinService_lastCheckinSuccessTime"),
            "1765000000000"
        );
        assert_eq!(checkin_number(xml, "empty"), "");
        assert_eq!(checkin_number(xml, "cut"), "");
        assert_eq!(checkin_number(xml, "absent"), "");
        assert_eq!(gsf_id(b"<string name=\"android_id\">0</string>"), None);
        assert_eq!(
            gsf_id(b"<string name=\"android_id\">123456789012345678901</string>"),
            None
        );
        assert_eq!(gsf_id(b""), None);
        assert!(!is_gsf_id(b"12a") && !is_gsf_id(b"") && is_gsf_id(b"12"));
    }

    #[test]
    fn newer_times() {
        assert!(is_newer("2", "1") && is_newer("10", "9") && is_newer("1", ""));
        assert!(!is_newer("1", "1") && !is_newer("9", "10") && !is_newer("", "") && !is_newer("", "1"));
    }

    #[test]
    fn versions() {
        let dump = b"Packages:\n  Package [a.bc] (1):\n versionCode=1 x\n  Package [a.b] (2):\n\
            versionCode=118 minSdk=24 targetSdk=28\n    versionName=0.118.0\n";
        assert_eq!(installed_version(dump, b"a.b").unwrap(), b"118\n0.118.0");
        assert_eq!(installed_version(dump, b"a.c"), None);
        assert_eq!(installed_version(b"Package [a.b]\nversionCode=x ", b"a.b"), None);
        assert_eq!(
            installed_version(b"Package [a.b]\nversionCode=7", b"a.b").unwrap(),
            b"7\n"
        );
    }

    #[test]
    fn lists() {
        let out = b"package:a.b versionCode:12 label:My app \r\nnoise\npackage:c.d versionCode:3\npackage:e.f";
        assert_eq!(app_list(out), b"a.b 12 My app\nc.d 3\ne.f\n");
        let big = format!("package:a.b versionCode:1 label:{}\n", "x".repeat(70_000));
        assert_eq!(app_list(big.as_bytes()), b"a.b 1\n");
        assert_eq!(app_list(b""), b"");
    }

    #[test]
    fn credentials() {
        let dump = |kind: &str| format!("CredentialType: NONE\nUser 0\n  SP\n    CredentialType: {kind}\r\nUser 10\n");
        assert_eq!(credential_kind(dump("PIN").as_bytes()), Some(CredentialKind::Pin));
        assert_eq!(
            credential_kind(dump("Pattern").as_bytes()),
            Some(CredentialKind::Pattern)
        );
        assert_eq!(
            credential_kind(dump("PASSWORD").as_bytes()),
            Some(CredentialKind::Password)
        );
        assert_eq!(credential_kind(dump("None").as_bytes()), None);
        assert_eq!(credential_kind(dump("   ").as_bytes()), Some(CredentialKind::Password));
        assert_eq!(credential_kind(b""), Some(CredentialKind::Password));
    }

    #[test]
    fn only_a_success_verifies() {
        let ok = b"Lock credential verified successfully";
        assert_eq!(verification(0, ok), GuestMessage::Verified);
        assert_eq!(verification(255, ok), GuestMessage::Error);
        assert_eq!(verification(-1, b""), GuestMessage::Error);
        assert_eq!(verification(0, b""), GuestMessage::Error);
        assert_eq!(verification(255, b"Old password '1' didn't match"), GuestMessage::Wrong);
        assert_eq!(verification(255, b"Request throttled"), GuestMessage::Throttled);
    }

    #[test]
    fn google_answers() {
        let mut answer = GoogleAnswer::default();
        answer.set(b"uncertified_status", b"1");
        answer.set(b"uncertified_status_expiration_time_ms", &[b'9'; 21]);
        assert_eq!(
            answer.lines("42"),
            "android_id=42\nuncertified_status=1\nuncertified_status_expiration_time_ms=\n"
        );
    }

    #[test]
    fn random_output_never_panics() {
        let words: [&[u8]; 8] = [
            b"Package [a.b]",
            b"versionCode=",
            b"package:",
            b" label:",
            b" versionCode:",
            b"User 0",
            b"CredentialType:",
            b"name=\"android_id\"",
        ];
        let mut random = Random::new(3);
        for _ in 0..20_000 {
            let mut text = Vec::new();
            for _ in 0..random.next() % 6 {
                text.extend_from_slice(words[(random.next() % 8) as usize]);
                text.extend(random.bytes(6));
            }
            let _ = (
                installed_version(&text, b"a.b"),
                app_list(&text),
                credential_kind(&text),
                gsf_id(&text),
            );
            let _ = (trimmed(&text), verification(0, &text));
        }
    }
}
