// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What a Windows Hello verification can answer, and the seam the bridges ask through.
//!
//! Port of the types of `legacy/src/biometrics/WindowsHello.h` (`HelloStatus`, `VerifyResult`,
//! `StatusText`) and of the helper's exit code (`RunVerifyHelper`). The WinRT side is
//! [`crate::hello`]; the bridges take any [`Verifier`], so the tests use fakes and never show a
//! dialog.
use wsa_hyperv::StopToken;

/// Whether Windows Hello is set up for the interactive Windows user (`HelloStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloStatus {
    /// Ready: fingerprint, face or PIN.
    Available,
    /// No biometric or Windows Hello device.
    DeviceNotPresent,
    /// Not set up for this Windows user.
    NotConfigured,
    /// Turned off by a policy.
    DisabledByPolicy,
    /// The device is busy.
    DeviceBusy,
    /// The WinRT check failed.
    Error,
}

/// `StatusText`: how the command line and the log describe a [`HelloStatus`] (English, as the C++).
#[must_use]
pub fn status_text(status: HelloStatus) -> &'static str {
    match status {
        HelloStatus::Available => "available (fingerprint / Windows Hello ready)",
        HelloStatus::DeviceNotPresent => "no biometric / Windows Hello device present",
        HelloStatus::NotConfigured => {
            "not configured for this Windows user (set up Windows Hello PIN/fingerprint in Settings)"
        }
        HelloStatus::DisabledByPolicy => "disabled by Windows policy",
        HelloStatus::DeviceBusy => "biometric device is busy",
        HelloStatus::Error => "unavailable (WinRT check failed)",
    }
}

/// The answer of one verification (`VerifyResult`). Only [`VerifyResult::Verified`] lets anything
/// in; every other value is a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyResult {
    /// The user was verified by Windows Hello.
    Verified,
    /// The dialog was dismissed, or closed by a cancel request.
    Canceled,
    /// Windows Hello is not set up, or no device is present.
    NotAvailable,
    /// Another verification is in progress.
    Busy,
    /// The verification failed (a wrong finger or PIN), or anything went wrong.
    Failed,
}

impl VerifyResult {
    /// `hello --test`'s word for it.
    #[must_use]
    pub fn cli_text(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Canceled => "canceled",
            Self::Busy => "busy",
            Self::NotAvailable => "not available",
            Self::Failed => "failed",
        }
    }

    /// The number the C++ helper returned as its exit code (`static_cast<int>(VerifyResult)`).
    #[must_use]
    pub const fn index(self) -> u32 {
        match self {
            Self::Verified => 0,
            Self::Canceled => 1,
            Self::NotAvailable => 2,
            Self::Busy => 3,
            Self::Failed => 4,
        }
    }
}

/// The answer once the dialog has closed: a cancel request always wins. Windows Hello may verify the
/// user in the same instant as the app (or a lock of Windows) withdraws the question; that
/// verification answers nothing any more. The C++ passed it on as verified.
#[must_use]
pub fn settle(result: VerifyResult, cancel: &StopToken) -> VerifyResult {
    if cancel.is_stopped() {
        VerifyResult::Canceled
    } else {
        result
    }
}

/// The base of the helper's exit codes (`WSA-Rust.exe hello-verify`).
///
/// The C++ helper returned the bare `VerifyResult`, so exit code **0 meant "verified"**: a helper
/// that ended for any other reason with code 0 (killed with `TerminateProcess(h, 0)` by another
/// process of the user, an early `return 0`, a runtime that exits cleanly after a failure) granted
/// root and fingerprint logins without Windows Hello. Here every result has a distinctive code
/// ([`helper_exit_code`]) and anything else, 0 included, reads as [`VerifyResult::Failed`]
/// ([`helper_result`]). Not a defence against code that controls the helper (it runs with the
/// user's own token, see [`crate::hello`]): a defence against every accidental grant.
pub const HELPER_EXIT_BASE: u32 = 0x2A57_4800; // '*','W','H',0

/// The exit code of the helper for `result`.
#[must_use]
pub const fn helper_exit_code(result: VerifyResult) -> u32 {
    HELPER_EXIT_BASE | (0x10 + result.index())
}

/// The result an exit code of the helper stands for; anything unknown is [`VerifyResult::Failed`].
#[must_use]
pub fn helper_result(code: u32) -> VerifyResult {
    [
        VerifyResult::Verified,
        VerifyResult::Canceled,
        VerifyResult::NotAvailable,
        VerifyResult::Busy,
        VerifyResult::Failed,
    ]
    .into_iter()
    .find(|&r| helper_exit_code(r) == code)
    .unwrap_or(VerifyResult::Failed)
}

/// Asks Windows Hello: the real one is [`crate::hello::WindowsHello`]; tests use fakes.
pub trait Verifier: Send + Sync {
    /// `CheckAvailability`.
    fn availability(&self) -> HelloStatus;
    /// `RequestVerification`: shows the dialog with `prompt` and waits for the answer; a stop
    /// request on `cancel` closes the dialog (the answer is then [`VerifyResult::Canceled`]).
    fn verify(&self, prompt: &str, cancel: &StopToken) -> VerifyResult;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_texts_match_cpp() {
        assert_eq!(
            status_text(HelloStatus::Available),
            "available (fingerprint / Windows Hello ready)"
        );
        assert_eq!(status_text(HelloStatus::Error), "unavailable (WinRT check failed)");
        assert_eq!(VerifyResult::NotAvailable.cli_text(), "not available");
    }

    #[test]
    fn helper_codes_round_trip_and_zero_is_never_verified() {
        for r in [
            VerifyResult::Verified,
            VerifyResult::Canceled,
            VerifyResult::NotAvailable,
            VerifyResult::Busy,
            VerifyResult::Failed,
        ] {
            assert_eq!(helper_result(helper_exit_code(r)), r);
        }
        // The C++ codes, crashes, STILL_ACTIVE and an exit code of 0 are all failures.
        for code in [0, 1, 2, 3, 4, 259, 0xC000_0005, 0xC000_0409, u32::MAX, HELPER_EXIT_BASE] {
            assert_eq!(helper_result(code), VerifyResult::Failed, "{code:#x}");
        }
    }
}
