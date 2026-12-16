// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Google Play row of `status` and of the window: `GooglePlayState`, `ReadGooglePlayStatus` and
//! `GooglePlayEndsSoon` of `legacy/src/support/HostEvents.h`. The settings it reads are written by
//! `wsa_bridges::registration` and `wsa_bridges::apk::refresh_google_play`.
use std::time::{SystemTime, UNIX_EPOCH};
use wsa_bridges::registration::{ANSWER_SETTING, ID_SETTING, REGISTERED_SETTING};
use wsa_win::settings::Store;

/// Less than this left: register the ID (again). Google lets a new ID nobody registered in for
/// about a day, a registered one for about 75 days (measured 2026-12-09).
const SHORT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Whether Google lets this installation's device ID in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GooglePlay {
    NotRegistered,
    /// Registered from this PC.
    Registered,
    /// Google's answer at the last refresh: until when, ms since 1970 (0 unknown).
    Allowed(u64),
    Refused,
}

/// `UnixMsNow`.
#[must_use]
pub fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Google's answer when it was for the ID Android handed over last (its time up since: not let in
/// any more), else whether that ID was registered from this PC. Before Android has handed any ID
/// over, either counts for whatever ID it will have (`ReadGooglePlayStatus`).
#[must_use]
pub fn read(store: &Store, now_ms: u64) -> GooglePlay {
    decide(
        &store.read(ID_SETTING, ""),
        &store.read(ANSWER_SETTING, ""),
        &store.read(REGISTERED_SETTING, ""),
        now_ms,
    )
}

fn decide(current: &str, answer: &str, registered: &str, now_ms: u64) -> GooglePlay {
    // "<digest> <1|0> <until>"
    if let Some((digest, rest)) = answer.split_once(' ')
        && !digest.is_empty()
        && (current.is_empty() || digest == current)
    {
        let until = rest.split_once(' ').map_or(0, |(_, until)| leading_number(until));
        if rest.starts_with('1') && (until == 0 || until > now_ms) {
            return GooglePlay::Allowed(until);
        }
        return GooglePlay::Refused;
    }
    if !registered.is_empty() && (current.is_empty() || current == registered) {
        GooglePlay::Registered
    } else {
        GooglePlay::NotRegistered
    }
}

/// `wcstoull` of a value this app wrote itself: its leading digits.
fn leading_number(text: &str) -> u64 {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        0
    } else {
        text[..digits].parse().unwrap_or(u64::MAX)
    }
}

/// Allowed, but not for long: a new ID's day, or a registration running out (`GooglePlayEndsSoon`).
#[must_use]
pub fn ends_soon(state: GooglePlay, now_ms: u64) -> bool {
    matches!(state, GooglePlay::Allowed(until) if until != 0 && until < now_ms.saturating_add(SHORT_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_and_registrations() {
        let now = 1_000_000;
        // Google's answer for this ID.
        assert_eq!(decide("AA", "AA 1 2000000", "", now), GooglePlay::Allowed(2_000_000));
        assert_eq!(decide("AA", "AA 1 0", "", now), GooglePlay::Allowed(0));
        assert_eq!(decide("AA", "AA 1", "", now), GooglePlay::Allowed(0));
        assert_eq!(decide("AA", "AA 1 999999", "AA", now), GooglePlay::Refused); // its time is up
        assert_eq!(decide("AA", "AA 0 0", "AA", now), GooglePlay::Refused);
        // No ID yet: the answer counts for whatever it will be.
        assert_eq!(decide("", "AA 0 0", "", now), GooglePlay::Refused);
        // An answer for an earlier ID does not count.
        assert_eq!(decide("BB", "AA 1 0", "BB", now), GooglePlay::Registered);
        assert_eq!(decide("BB", "AA 1 0", "AA", now), GooglePlay::NotRegistered);
        // Not an answer.
        assert_eq!(decide("", "AA", "", now), GooglePlay::NotRegistered);
        assert_eq!(decide("", " 1 0", "CC", now), GooglePlay::Registered);
    }

    #[test]
    fn short_time_left() {
        assert!(ends_soon(GooglePlay::Allowed(SHORT_MS), 1));
        assert!(!ends_soon(GooglePlay::Allowed(SHORT_MS + 1), 1));
        assert!(!ends_soon(GooglePlay::Allowed(0), 1));
        assert!(!ends_soon(GooglePlay::Refused, 1));
    }
}
