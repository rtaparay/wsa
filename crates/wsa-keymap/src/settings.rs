// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `keymapper on|off`: the setting "Keymapper" (`KeymapperEnabled` and the write of `SetKeymapper` in
//! `legacy/src/host/Host.cpp`). Telling the background host (or starting it) stays the app's, as for
//! every other part of the host.

use wsa_win::settings::Store;

/// `kKeymapperSetting`: REG_DWORD, on when missing.
pub const KEYMAPPER_SETTING: &str = "Keymapper";

/// The keymapper is on (the default) (`KeymapperEnabled`).
#[must_use]
pub fn keymapper_enabled() -> bool {
    enabled_in(&Store::user())
}

/// Turns the keymapper on or off. The caller then makes a running background host read its settings
/// again, or starts it when the keymapper was turned on, as `SetKeymapper` did.
pub fn set_keymapper(enabled: bool) -> wsa_win::Result<()> {
    set_in(&Store::user(), enabled)
}

fn enabled_in(store: &Store) -> bool {
    store.read_dword(KEYMAPPER_SETTING, 1) != 0
}

fn set_in(store: &Store, enabled: bool) -> wsa_win::Result<()> {
    store.write_dword(KEYMAPPER_SETTING, u32::from(enabled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::handle::RegRoot;

    #[test]
    fn on_until_turned_off() {
        let path = format!(r"Software\KVC\WSA-Test-Keymap-{}", std::process::id());
        let store = Store::new(RegRoot::CurrentUser, &path);
        store.remove_key();
        assert!(enabled_in(&store));
        set_in(&store, false).unwrap();
        assert!(!enabled_in(&store));
        set_in(&store, true).unwrap();
        assert!(enabled_in(&store));
        store.remove_key();
    }
}
