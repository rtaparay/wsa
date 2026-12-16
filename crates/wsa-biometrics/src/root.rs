// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The settings of root for Android apps: the part of `legacy/src/host/Host.cpp` (and `Host.h`) that
//! the elevation bridge and the `elevation` command use.
//!
//! - `Elevation`: root for Android apps, off by default. `ElevationSu`: "su for root apps".
//! - Magisk mode (`ElevationMagisk`) and KernelSU-Next mode (`ElevationKernelSu`), one of the two at a
//!   time. Each keeps three values: the setting, an "off" that Android has not confirmed yet
//!   (`…OffPending`) and what Android last confirmed (`…InAndroid`: 0 off, 1 on, 2 changed since).
//!
//! Decision: the C++ ignored failed writes. Here they are errors: "root is off" must not be
//! reported when the setting could not be written.
use wsa_core::Result;
use wsa_win::settings::Store;

use crate::elevation::Mode;
use crate::hooks;

const ELEVATION: &str = "Elevation";
const ELEVATION_SU: &str = "ElevationSu";
/// `kMagiskUnconfirmed`: changed since Android last answered.
const UNCONFIRMED: u32 = 2;

/// One of the two root modes (`RootMode`): the names of its three values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootMode {
    /// Magisk mode.
    Magisk,
    /// KernelSU-Next mode.
    KernelSu,
}

impl RootMode {
    const fn setting(self) -> &'static str {
        match self {
            Self::Magisk => "ElevationMagisk",
            Self::KernelSu => "ElevationKernelSu",
        }
    }
    const fn off_pending(self) -> &'static str {
        match self {
            Self::Magisk => "MagiskOffPending",
            Self::KernelSu => "KernelSuOffPending",
        }
    }
    const fn in_android(self) -> &'static str {
        match self {
            Self::Magisk => "MagiskInAndroid",
            Self::KernelSu => "KernelSuInAndroid",
        }
    }
    const fn other(self) -> Self {
        match self {
            Self::Magisk => Self::KernelSu,
            Self::KernelSu => Self::Magisk,
        }
    }
}

/// The root settings in a settings key: the user's ([`RootSettings::user`]), or a test's.
#[derive(Debug, Clone)]
pub struct RootSettings {
    store: Store,
}

impl RootSettings {
    /// The app's own settings.
    #[must_use]
    pub fn user() -> Self {
        Self::new(Store::user())
    }

    /// The settings in `store`.
    #[must_use]
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    fn on(&self, name: &str) -> bool {
        self.store.read_dword(name, 0) != 0
    }

    fn write(&self, name: &str, value: u32) -> Result<()> {
        Ok(self.store.write_dword(name, value)?)
    }

    /// `ElevationEnabled`: root for Android apps.
    #[must_use]
    pub fn elevation(&self) -> bool {
        self.on(ELEVATION)
    }

    /// `SetElevationEnabled`, without waking the host. Root off also turns the modes off in Android,
    /// which has to confirm: the bridge stays for that alone.
    pub fn set_elevation(&self, enabled: bool) -> Result<()> {
        if !enabled {
            self.write(ELEVATION, 0)?; // first: whatever fails below, root is off
        }
        for mode in [RootMode::Magisk, RootMode::KernelSu] {
            if self.mode(mode) {
                if !enabled {
                    self.write(mode.off_pending(), 1)?;
                }
                self.write(mode.in_android(), UNCONFIRMED)?;
            }
        }
        self.write(ELEVATION, u32::from(enabled))
    }

    /// `ElevationSuEnabled`: while root is on, Android also offers `su`, a link to `0`.
    #[must_use]
    pub fn su(&self) -> bool {
        self.on(ELEVATION_SU)
    }

    /// `SetElevationSuEnabled`, without waking the host.
    pub fn set_su(&self, enabled: bool) -> Result<()> {
        self.write(ELEVATION_SU, u32::from(enabled))
    }

    /// `MagiskEnabled` / `KernelSuEnabled`.
    #[must_use]
    pub fn mode(&self, mode: RootMode) -> bool {
        self.on(mode.setting())
    }

    fn write_mode(&self, mode: RootMode, enabled: bool) -> Result<()> {
        if enabled {
            self.write(mode.off_pending(), 0)?;
        } else if self.mode(mode) {
            self.write(mode.off_pending(), 1)?;
        }
        self.write(mode.in_android(), UNCONFIRMED)?;
        self.write(mode.setting(), u32::from(enabled))
    }

    /// `SetMagiskEnabled` / `SetKernelSuEnabled`, without waking the host: turning one on turns the
    /// other off.
    pub fn set_mode(&self, mode: RootMode, enabled: bool) -> Result<()> {
        if enabled && self.mode(mode.other()) {
            self.write_mode(mode.other(), false)?;
        }
        self.write_mode(mode, enabled)
    }

    /// `MagiskOffPending` / `KernelSuOffPending`: turned off, and Android has not confirmed it.
    #[must_use]
    pub fn off_pending(&self, mode: RootMode) -> bool {
        self.on(mode.off_pending())
    }

    /// `Confirm`: what Android says it has. True when that settles a pending "off".
    pub fn confirm(&self, mode: RootMode, on_in_android: bool) -> Result<bool> {
        self.write(mode.in_android(), u32::from(on_in_android))?;
        if !on_in_android && self.off_pending(mode) {
            self.write(mode.off_pending(), 0)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `MagiskInAndroid` / `KernelSuInAndroid`: Android's last confirmation, `None` while a change
    /// waits for it.
    #[must_use]
    pub fn in_android(&self, mode: RootMode) -> Option<bool> {
        match self.store.read_dword(mode.in_android(), 0) {
            UNCONFIRMED => None,
            state => Some(state != 0),
        }
    }

    /// What the elevation bridge runs with (`bridgeMode` in `RunBackground`), `None` when it must not
    /// run at all. `kernel_su_installed`: the installed Android release has KernelSU-Next's module
    /// ([`wsa_core::kernelsu::installed`]); an older daemon would read the manager APK as frames.
    #[must_use]
    pub fn bridge_mode(&self, kernel_su_installed: impl FnOnce() -> bool) -> Option<Mode> {
        let root = self.elevation();
        let cleanup_only = !root && (self.off_pending(RootMode::Magisk) || self.off_pending(RootMode::KernelSu));
        (root || cleanup_only).then(|| Mode {
            su: root && self.su(),
            magisk: root && self.mode(RootMode::Magisk),
            kernel_su: root && self.mode(RootMode::KernelSu) && kernel_su_installed(),
            cleanup_only,
        })
    }
}

/// `Host::SetElevationEnabled`: the setting, applied to the running host (started when none runs).
pub fn set_elevation(enabled: bool) -> Result<()> {
    RootSettings::user().set_elevation(enabled)?;
    hooks::apply()
}

/// `Host::SetElevationSuEnabled`: applied to the running host, if any.
pub fn set_su(enabled: bool) -> Result<()> {
    RootSettings::user().set_su(enabled)?;
    hooks::reload();
    Ok(())
}

/// `Host::SetMagiskEnabled` / `SetKernelSuEnabled`.
pub fn set_mode(mode: RootMode, enabled: bool) -> Result<()> {
    RootSettings::user().set_mode(mode, enabled)?;
    hooks::apply()
}

/// `Host::ConfirmMagisk` / `ConfirmKernelSu`: the bridge, with the state Android reports.
pub fn confirm(mode: RootMode, on_in_android: bool) {
    match RootSettings::user().confirm(mode, on_in_android) {
        Ok(true) => hooks::reload(), // a bridge that ran only to say so stops
        Ok(false) => {}
        Err(e) => crate::log!("elevate: Android's answer could not be kept: {e}"),
    }
    wsa_core::hooks::host_changed(); // the window restarts Android once Android has what it needs
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::handle::RegRoot;

    struct Key(Store);
    impl Key {
        fn new(name: &str) -> (Self, RootSettings) {
            let path = format!(r"Software\KVC\WSA-Test-Biometrics-{name}-{}", std::process::id());
            let store = Store::new(RegRoot::CurrentUser, &path);
            (Self(store.clone()), RootSettings::new(store))
        }
    }
    impl Drop for Key {
        fn drop(&mut self) {
            self.0.remove_key();
        }
    }

    #[test]
    fn everything_is_off_by_default() {
        let (_key, s) = Key::new("default");
        assert!(!s.elevation() && !s.su() && !s.mode(RootMode::Magisk) && !s.mode(RootMode::KernelSu));
        assert_eq!(s.bridge_mode(|| true), None);
        assert_eq!(s.in_android(RootMode::Magisk), Some(false));
    }

    #[test]
    fn one_mode_at_a_time_and_off_waits_for_android() {
        let (_key, s) = Key::new("modes");
        s.set_elevation(true).unwrap();
        s.set_mode(RootMode::Magisk, true).unwrap();
        assert_eq!(s.in_android(RootMode::Magisk), None);
        let mode = s.bridge_mode(|| true).unwrap();
        assert!(mode.magisk && !mode.kernel_su && !mode.cleanup_only);
        s.set_mode(RootMode::KernelSu, true).unwrap();
        assert!(!s.mode(RootMode::Magisk) && s.off_pending(RootMode::Magisk));
        assert!(!s.bridge_mode(|| false).unwrap().kernel_su, "the release has no module");
        assert!(!s.confirm(RootMode::KernelSu, true).unwrap());
        assert!(s.confirm(RootMode::Magisk, false).unwrap());
        assert!(!s.off_pending(RootMode::Magisk));

        s.set_elevation(false).unwrap();
        let mode = s.bridge_mode(|| true).unwrap();
        assert_eq!(
            mode,
            Mode {
                cleanup_only: true,
                ..Mode::default()
            }
        );
        assert!(s.confirm(RootMode::KernelSu, false).unwrap());
        assert_eq!(s.bridge_mode(|| true), None);
        assert_eq!(s.in_android(RootMode::KernelSu), Some(false));
    }
}
