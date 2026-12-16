// WSA-Next © 2026 Marek Wesołowski - wesmar
//! "Remember Windows Hello": a verification for Android apps that stands for the next requests.
//!
//! Port of the remembered verification of `legacy/src/biometrics/HelloBridge.cpp` (`Remembered`,
//! `Remember`, `g_verifiedAt`, `g_verifiedEpoch`), the setting of `legacy/src/host/Host.cpp`
//! (`HelloRememberMinutes`, `SetHelloRememberMinutes`, `kHelloUntilLocked`) and
//! `HelloRememberText` of `legacy/src/app/Cli.cpp`.
//!
//! Only the fingerprint bridge (WSFP) uses it: root for Android apps (WSEV) always asks. A
//! remembered verification ends when its time is up, when Windows locks, signs out or disconnects
//! (the lock epoch of [`crate::session::SessionState`] advances), when a verification fails, and
//! when nothing watches the session (without lock notifications nothing is remembered).
//!
//! Decision: the setting is a DWORD in `HKCU\Software\KVC\WSA` that any program of the user can
//! write. The GUI and the command line only write 0, 5, 30 or "until locked"; any other value
//! (tampering, a future version) is read as **off** ([`sanitize`]). The C++ took any number of
//! minutes, so a value of 0xFFFFFFFE meant about 8 000 years.
use wsa_win::settings;

/// The setting's name (`kHelloRememberSetting`).
pub const SETTING: &str = "HelloRemember";
/// `Host::kHelloUntilLocked`: remembered until Windows is locked.
pub const UNTIL_LOCKED: u32 = 0xFFFF_FFFF;
/// The values the GUI and the command line offer: off, 5 minutes, 30 minutes, until locked.
pub const CHOICES: [u32; 4] = [0, 5, 30, UNTIL_LOCKED];

/// The value as the bridge uses it: one of [`CHOICES`], anything else 0 (off).
#[must_use]
pub fn sanitize(raw: u32) -> u32 {
    if CHOICES.contains(&raw) { raw } else { 0 }
}

/// `Host::HelloRememberMinutes`, sanitized.
#[must_use]
pub fn minutes() -> u32 {
    sanitize(settings::read_dword(SETTING, 0))
}

/// `Host::SetHelloRememberMinutes`: only one of [`CHOICES`] (else `ERROR_INVALID_PARAMETER`).
pub fn set_minutes(minutes: u32) -> wsa_win::Result<()> {
    if !CHOICES.contains(&minutes) {
        return Err(wsa_win::Error::new(SETTING, 87));
    }
    settings::write_dword(SETTING, minutes)
}

/// `hello remember off|5|30|lock` → the setting's value (case-insensitive, as the C++ `Lower`).
#[must_use]
pub fn parse_choice(value: &str) -> Option<u32> {
    match value.to_ascii_lowercase().as_str() {
        "off" => Some(0),
        "5" => Some(5),
        "30" => Some(30),
        "lock" => Some(UNTIL_LOCKED),
        _ => None,
    }
}

/// `HelloRememberText`: how `status` and `hello remember` describe the setting.
#[must_use]
pub fn text(minutes: u32) -> String {
    match minutes {
        0 => "off (Windows Hello asks every time)".to_owned(),
        UNTIL_LOCKED => "until Windows is locked".to_owned(),
        m => format!("for {m} minutes"),
    }
}

/// The last verification and the locking period it belongs to (`g_remembered`, `g_verifiedAt`,
/// `g_verifiedEpoch`). Times are milliseconds of a clock that counts sleep (`GetTickCount64`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RememberState {
    remembered: bool,
    verified_at_ms: u64,
    verified_epoch: u64,
}

impl RememberState {
    /// `Remembered`: whether the setting lets the verification of this unlocked period stand for a
    /// new request. `minutes` is the raw setting (sanitized here); `lock_watched` whether session
    /// notifications arrive; `lock_epoch` the current locking period.
    pub fn remembered(&mut self, minutes: u32, lock_watched: bool, lock_epoch: u64, now_ms: u64) -> bool {
        let minutes = sanitize(minutes);
        if minutes == 0 || !lock_watched || !self.remembered || self.verified_epoch != lock_epoch {
            self.remembered = false;
            return false;
        }
        if minutes == UNTIL_LOCKED {
            return true;
        }
        // A clock that went back (it cannot, but) is not a reason to remember.
        let Some(elapsed) = now_ms.checked_sub(self.verified_at_ms) else {
            self.remembered = false;
            return false;
        };
        if elapsed < u64::from(minutes) * 60_000 {
            true
        } else {
            self.remembered = false;
            false
        }
    }

    /// `Remember`: a verification's result. `lock_epoch` is the locking period in which the
    /// verification was **asked for** (the C++ read it after the dialog had closed, so a lock of
    /// Windows just before the answer was recorded belonged to the new period and did not count). Verified starts a remembered period, Failed (a wrong
    /// finger or PIN) ends it; the others leave it as it was.
    pub fn record(&mut self, result: crate::verify::VerifyResult, lock_epoch: u64, now_ms: u64) {
        use crate::verify::VerifyResult;
        match result {
            VerifyResult::Verified => {
                self.remembered = true;
                self.verified_at_ms = now_ms;
                self.verified_epoch = lock_epoch;
            }
            VerifyResult::Failed => self.remembered = false,
            _ => {}
        }
    }

    /// Forgets the remembered verification.
    pub fn forget(&mut self) {
        self.remembered = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::VerifyResult;

    const MIN: u64 = 60_000;

    #[test]
    fn values_and_texts() {
        assert_eq!(parse_choice("OFF"), Some(0));
        assert_eq!(parse_choice("Lock"), Some(UNTIL_LOCKED));
        assert_eq!(parse_choice("10"), None);
        assert_eq!(text(0), "off (Windows Hello asks every time)");
        assert_eq!(text(UNTIL_LOCKED), "until Windows is locked");
        assert_eq!(text(5), "for 5 minutes");
        for raw in [1, 6, 29, 31, 1000, 0xFFFF_FFFE] {
            assert_eq!(sanitize(raw), 0, "{raw}");
        }
        assert_eq!(sanitize(30), 30);
        assert!(set_minutes(7).is_err());
    }

    #[test]
    fn nothing_is_remembered_while_off_or_unwatched() {
        let mut s = RememberState::default();
        s.record(VerifyResult::Verified, 1, 0);
        assert!(!s.remembered(0, true, 1, 1), "off");
        s.record(VerifyResult::Verified, 1, 0);
        assert!(!s.remembered(5, false, 1, 1), "no lock notifications");
        assert!(!s.remembered(5, true, 1, 1), "forgotten by the refusals before");
    }

    #[test]
    fn minutes_run_out() {
        let mut s = RememberState::default();
        s.record(VerifyResult::Verified, 3, 1_000);
        assert!(s.remembered(5, true, 3, 1_000 + 5 * MIN - 1));
        assert!(!s.remembered(5, true, 3, 1_000 + 5 * MIN));
        assert!(
            !s.remembered(5, true, 3, 1_000 + MIN),
            "once forgotten, it stays forgotten"
        );
    }

    #[test]
    fn a_lock_ends_it_even_until_locked() {
        let mut s = RememberState::default();
        s.record(VerifyResult::Verified, 7, 0);
        assert!(s.remembered(UNTIL_LOCKED, true, 7, u64::MAX / 2));
        assert!(!s.remembered(UNTIL_LOCKED, true, 8, 1), "Windows locked meanwhile");
        assert!(!s.remembered(UNTIL_LOCKED, true, 7, 1), "and it does not come back");
    }

    #[test]
    fn failures_forget_cancels_do_not() {
        let mut s = RememberState::default();
        s.record(VerifyResult::Verified, 0, 0);
        s.record(VerifyResult::Canceled, 0, 10);
        s.record(VerifyResult::Busy, 0, 10);
        s.record(VerifyResult::NotAvailable, 0, 10);
        assert!(s.remembered(30, true, 0, 20));
        s.record(VerifyResult::Failed, 0, 30);
        assert!(!s.remembered(30, true, 0, 40));
    }

    #[test]
    fn tampered_setting_is_off_and_clock_going_back_forgets() {
        let mut s = RememberState::default();
        s.record(VerifyResult::Verified, 0, 10_000);
        assert!(!s.remembered(0xFFFF_FFFE, true, 0, 10_001));
        s.record(VerifyResult::Verified, 0, 10_000);
        assert!(!s.remembered(5, true, 0, 9_999));
    }
}
