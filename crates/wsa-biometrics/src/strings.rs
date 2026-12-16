// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The user-visible texts of this crate (`Text::Get` / `Text::Format` of `legacy/src/support/Text.h`
//! as `HelloBridge.cpp`, `ElevationBridge.cpp` and `AndroidLock.cpp` call them).
//!
//! The background host installs the catalog of the user's language once with [`set_catalog`];
//! until then (and in the tests) every text is the built-in English of `resources/lang/en.rc`.
//! The command line keeps its own English texts (scripts parse them), see [`crate::cli`].
use std::fmt::Display;
use std::sync::{PoisonError, RwLock};

use wsa_lang::{Catalog, English};

static CATALOG: RwLock<Option<&'static Catalog<'static>>> = RwLock::new(None);

/// Installs the catalog of the user's language (`None`: English).
pub fn set_catalog(catalog: Option<&'static Catalog<'static>>) {
    *CATALOG.write().unwrap_or_else(PoisonError::into_inner) = catalog;
}

fn with<R>(f: impl FnOnce(&Catalog<'_>) -> R) -> R {
    let installed = *CATALOG.read().unwrap_or_else(PoisonError::into_inner);
    match installed {
        Some(catalog) => f(catalog),
        None => f(&Catalog::english_only(English::builtin())),
    }
}

/// `Text::Get(id)`.
#[must_use]
pub fn text(id: u32) -> String {
    with(|c| c.get(id).into_owned())
}

/// `Text::Format(id, args...)`: a broken translation falls back to English.
#[must_use]
pub fn format(id: u32, args: &[&dyn Display]) -> String {
    with(|c| c.format(id, args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_lang::ids::{IDS_ELEVATE_PROMPT, IDS_HELLO_PROMPT};

    #[test]
    fn english_without_a_catalog() {
        assert_eq!(
            text(IDS_HELLO_PROMPT),
            "Android in WSA-Rust asks you to verify your identity."
        );
        let prompt = format(IDS_ELEVATE_PROMPT, &[&"com.example", &10123, &"“id”"]);
        assert!(
            prompt.contains("com.example (uid 10123) wants to run as root: “id”"),
            "{prompt}"
        );
    }

    #[test]
    fn arguments_are_never_patterns() {
        // Braces in what the guest sends are shown as they are, never read as placeholders.
        let prompt = format(IDS_ELEVATE_PROMPT, &[&"{0}{1}", &1, &"{2}}{"]);
        assert!(
            prompt.contains("{0}{1} (uid 1) wants to run as root: {2}}{"),
            "{prompt}"
        );
    }
}
