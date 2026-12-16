// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The installed state, `wsa-rust.json` in the install folder (port of `ReadState`, `WriteState`
//! and `InstalledState` in `legacy/src/core/Install.{h,cpp}`).

use crate::json;
use serde::Serialize;
use std::collections::BTreeMap;

/// The state file's name in the install folder (C++ `Config::kStateFile`).
///
/// Not the C++ product's `wsa-next.json`: both run Microsoft's one WSA package, and each tells its own
/// installation by this file. With one name, removing either product took the other's Android.
pub const STATE_FILE: &str = "wsa-rust.json";

/// What is installed in a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledState {
    /// The release installed; empty = nothing installed.
    pub version: String,
    /// The manifest URL it was installed from.
    pub source: String,
    /// Component id -> `packedSha256` (lower-case hex) of the installed component.
    pub components: BTreeMap<String, String>,
    /// Component id -> the top-level names it wrote into the install folder (`"Tools"`,
    /// `"AppxManifest.xml"` ...): a removal deletes these and nothing else.
    pub entries: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize)]
struct StateFile<'a> {
    // Members in key order, as the C++ writer (std::map) put them.
    components: &'a BTreeMap<String, String>,
    entries: &'a BTreeMap<String, Vec<String>>,
    format: u64,
    source: &'a str,
    version: &'a str,
}

impl InstalledState {
    /// Reads the state file. Like the C++, never fails: text that is not JSON gives an empty state
    /// (nothing installed), and members or items of another type are skipped.
    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(root) = json::parse(bytes) else {
            return Self::default();
        };
        let mut state = Self {
            version: root.string_or("version", ""),
            source: root.string_or("source", ""),
            ..Self::default()
        };
        if let Some(members) = root.get("components").members() {
            for (id, sha) in members {
                if let Some(sha) = sha.string() {
                    state.components.insert(id.clone(), sha.to_owned());
                }
            }
        }
        if let Some(members) = root.get("entries").members() {
            for (id, list) in members {
                let names = state.entries.entry(id.clone()).or_default();
                names.extend(list.items().iter().filter_map(|i| i.string().map(str::to_owned)));
            }
        }
        state
    }

    /// The state file as the C++ wrote its `wsa-next.json`: pretty-printed (two spaces), members in key order,
    /// `"format": 1`, ending with a newline.
    pub fn to_json(&self) -> String {
        let file = StateFile {
            components: &self.components,
            entries: &self.entries,
            format: 1,
            source: &self.source,
            version: &self.version,
        };
        // Serializing string maps and strings cannot fail.
        let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
        text.push('\n');
        text
    }

    /// True when every installed component has its entries (installations of WSA-Next 0.1.0
    /// before the list existed do not).
    pub fn entries_complete(&self) -> bool {
        self.components.keys().all(|id| self.entries.contains_key(id))
    }

    /// Whether a release is installed at all.
    pub fn is_installed(&self) -> bool {
        !self.version.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
  "components": {
    "kernel": "1111111111111111111111111111111111111111111111111111111111111111",
    "windows": "2222222222222222222222222222222222222222222222222222222222222222"
  },
  "entries": {
    "kernel": [
      "Tools"
    ],
    "windows": [
      "AppxManifest.xml",
      "WsaClient"
    ]
  },
  "format": 1,
  "source": "https://example.invalid/manifest.json",
  "version": "15.0.20261212.3"
}
"#;

    #[test]
    fn round_trip_matches_the_cpp_layout() {
        let state = InstalledState::parse(SAMPLE.as_bytes());
        assert_eq!(state.version, "15.0.20261212.3");
        assert_eq!(state.components.len(), 2);
        assert_eq!(state.entries["windows"], ["AppxManifest.xml", "WsaClient"]);
        assert!(state.entries_complete());
        assert_eq!(state.to_json(), SAMPLE);
    }

    #[test]
    fn empty_state_layout() {
        let text = InstalledState::default().to_json();
        assert_eq!(
            text,
            "{\n  \"components\": {},\n  \"entries\": {},\n  \"format\": 1,\n  \"source\": \"\",\n  \"version\": \"\"\n}\n"
        );
    }

    #[test]
    fn lenient_reading() {
        assert_eq!(InstalledState::parse(b"not json"), InstalledState::default());
        assert_eq!(InstalledState::parse(b""), InstalledState::default());
        let state = InstalledState::parse(
            br#"{"version": 5, "components": {"a": "x", "b": 3}, "entries": {"a": ["T", 1, null], "b": "no"}}"#,
        );
        assert_eq!(state.version, "");
        assert_eq!(state.components.len(), 1);
        assert_eq!(state.entries["a"], ["T"]);
        assert!(state.entries["b"].is_empty());
        assert!(!state.is_installed());
    }

    #[test]
    fn entries_incomplete() {
        let mut state = InstalledState::default();
        state.components.insert("system".into(), "x".into());
        assert!(!state.entries_complete());
    }
}
