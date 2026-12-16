// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Coverage for View > Language and the translators' tools `lng-check` and `lng-export`
//! (Text.cpp: `Available`, `Check`, `ExportTemplate`; Cli.cpp: the `lng-check` output line).
use crate::english::English;
use crate::fields::compatible_fields;
use crate::lng::{LangFile, escape};
use std::fmt::Write as _;

/// A language as the menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageInfo {
    /// "en" or the file's code.
    pub code: String,
    /// "English", "Polski" ...
    pub name: String,
    /// `#locale=` tags.
    pub locales: Vec<String>,
    /// Strings of the English table present (non-empty) in the file.
    pub translated: usize,
    /// Strings in the English table.
    pub total: usize,
}

impl LanguageInfo {
    /// Translated share in whole percent, rounded down (100 for an empty table).
    pub fn coverage(&self) -> usize {
        (self.translated * 100).checked_div(self.total).unwrap_or(100)
    }

    /// The built-in English entry.
    pub fn english(english: &English<'_>) -> Self {
        Self {
            code: "en".into(),
            name: "English".into(),
            locales: vec!["en".into()],
            translated: english.len(),
            total: english.len(),
        }
    }

    /// Coverage of `file` against `english`.
    pub fn of(file: &LangFile, english: &English<'_>) -> Self {
        let translated = english.ids().filter(|&id| file.get(id).is_some()).count();
        Self {
            code: file.meta.code.clone(),
            name: file.meta.name.clone(),
            locales: file.meta.locales.clone(),
            translated,
            total: english.len(),
        }
    }
}

/// The language menu: English first, then the files sorted by name, case ignored.
pub fn available(files: &[LangFile], english: &English<'_>) -> Vec<LanguageInfo> {
    let mut list: Vec<LanguageInfo> = files.iter().map(|f| LanguageInfo::of(f, english)).collect();
    list.sort_by_cached_key(|l| sort_key(&l.name));
    list.insert(0, LanguageInfo::english(english));
    list
}

/// Approximates `CompareStringEx(LOCALE_NAME_INVARIANT, LINGUISTIC_IGNORECASE)`: case ignored and
/// accented Latin letters sorted with their base letter ("Čeština" before "Deutsch"); other scripts
/// in code point order.
fn sort_key(name: &str) -> (String, String) {
    let lower = name.to_lowercase();
    (lower.chars().map(base_letter).collect(), lower)
}

fn base_letter(c: char) -> char {
    const FOLDS: &[(&str, char)] = &[
        ("àáâãäåāăąǎ", 'a'),
        ("çćĉċč", 'c'),
        ("ďđ", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįıǐ", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņňŉ", 'n'),
        ("òóôõöøōŏőơǒ", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšș", 's'),
        ("ţťŧț", 't'),
        ("ùúûüũūŭůűųưǔ", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    if c.is_ascii() {
        return c;
    }
    if ('\u{1ea0}'..='\u{1ef9}').contains(&c) {
        // Vietnamese letters with two marks (Latin Extended Additional): a, e, i, o, u, y blocks.
        return match c as u32 {
            0x1ea0..=0x1eb7 => 'a',
            0x1eb8..=0x1ec7 => 'e',
            0x1ec8..=0x1ecb => 'i',
            0x1ecc..=0x1ee3 => 'o',
            0x1ee4..=0x1ef1 => 'u',
            _ => 'y',
        };
    }
    FOLDS
        .iter()
        .find(|(set, _)| set.contains(c))
        .map_or(c, |&(_, base)| base)
}

/// Translation report of one .lng file against the English table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The file as named on the command line (or the folder path joined with the file name).
    pub file: String,
    /// Name and coverage.
    pub language: LanguageInfo,
    /// In English, not in the file (or empty there), ascending.
    pub missing: Vec<u32>,
    /// In the file, not in English (old or mistyped ids), ascending.
    pub unknown: Vec<u32>,
    /// `{...}` fields incompatible with English (the string would fall back to English), ascending.
    pub placeholders: Vec<u32>,
}

impl Report {
    /// The line `WSA-Rust.exe lng-check` prints for this file (without the line end).
    pub fn line(&self) -> String {
        format!(
            "{} ({}): {}% translated, {} missing, {} unknown, {} broken placeholders",
            self.file,
            self.language.name,
            self.language.coverage(),
            self.missing.len(),
            self.unknown.len(),
            self.placeholders.len()
        )
    }

    /// Unknown ids or broken placeholders: lng-check exits with 1.
    pub fn failed(&self) -> bool {
        !self.placeholders.is_empty() || !self.unknown.is_empty()
    }
}

/// Checks a language file; `path` is what the report prints.
pub fn check(path: &str, file: &LangFile, english: &English<'_>) -> Report {
    let mut missing = Vec::new();
    let mut placeholders = Vec::new();
    for (id, text) in english.iter() {
        match file.get(id) {
            None => missing.push(id),
            Some(translation) if !compatible_fields(text, translation) => placeholders.push(id),
            Some(_) => {}
        }
    }
    let unknown: Vec<u32> = file
        .strings
        .keys()
        .copied()
        .filter(|&id| !english.contains(id))
        .collect(); // BTreeMap: ascending
    let language = LanguageInfo {
        code: file.meta.code.clone(),
        name: file.meta.name.clone(),
        locales: file.meta.locales.clone(),
        translated: english.len() - missing.len(),
        total: english.len(),
    };
    Report {
        file: path.to_owned(),
        language,
        missing,
        unknown,
        placeholders,
    }
}

/// Exit code of `lng-check`: 0, or 1 when any report [failed](Report::failed).
pub fn check_exit_code(reports: &[Report]) -> i32 {
    i32::from(reports.iter().any(Report::failed))
}

/// The header `lng-export` writes before the strings (UTF-8, LF line ends).
pub const EXPORT_HEADER: &str = concat!(
    "# WSA-Rust language file. Translate the text after '=', keep the numbers and the {...} fields:\n",
    "# they may move or be left out, never add new ones. In numbered patterns {0} is a name in lower case\n",
    "# and {1} the same name capitalised (\"image\" / \"Image\") - use the one your grammar needs.\n",
    "# UTF-8. Escapes: \\n \\r \\t \\\\\n",
    "# Save as language\\<code>.lng next to WSA-Rust.exe, e.g. language\\de.lng, and check it with\n",
    "#   WSA-Rust.exe lng-check language\\de.lng\n",
    "# #name   = the language's own name for the menu, e.g. Deutsch\n",
    "# #locale = the Windows display languages this file is for, e.g. de or pt-BR,pt\n",
    "#name=English\n#locale=en\n\n",
);

/// The file `WSA-Rust.exe lng-export <file>` writes: the header, then `ID=text` for every English
/// string in ascending id order, escaped, LF line ends, no BOM.
pub fn export(english: &English<'_>) -> String {
    let mut out = String::from(EXPORT_HEADER);
    for (id, text) in english.iter() {
        writeln!(out, "{id}={}", escape(text)).expect("writing to a String");
    }
    out
}
