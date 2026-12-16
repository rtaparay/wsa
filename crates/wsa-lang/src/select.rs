// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Choosing the language (Text.cpp: `Detect`, `Use`). The user's preferred Windows display
//! languages are an input (`GetUserPreferredUILanguages` belongs to the Windows layer).
//!
//! For each preferred language, in order: English ends the search; otherwise the first match of
//! a file declaring the tag in `#locale=`, a file named after the tag (pt-br.lng), a file declaring
//! the primary language, one named after it (pt.lng), one named after the ISO 639-2 code (por.lng)
//! and one named after the Windows abbreviation (ptb.lng). Nothing matches: English.
use crate::lng::{LangFile, LangFileMeta, valid_code};

impl AsRef<LangFileMeta> for LangFileMeta {
    fn as_ref(&self) -> &LangFileMeta {
        self
    }
}

impl AsRef<LangFileMeta> for LangFile {
    fn as_ref(&self) -> &LangFileMeta {
        &self.meta
    }
}

/// Other names of a Windows locale, as `GetLocaleInfoEx` gives them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocaleAliases {
    /// `LOCALE_SISO639LANGNAME2`: "por", "pol", "deu".
    pub iso639_2: Option<String>,
    /// `LOCALE_SABBREVLANGNAME`: "ptb", "plk", "deu".
    pub abbreviation: Option<String>,
}

/// The ISO 639-2 code Windows reports for a primary language subtag (a built-in subset: the
/// translated languages and their neighbours).
pub fn iso639_2(primary: &str) -> Option<&'static str> {
    #[rustfmt::skip]
    const TABLE: &[(&str, &str)] = &[
        ("ar", "ara"), ("bg", "bul"), ("ca", "cat"), ("cs", "ces"), ("da", "dan"), ("de", "deu"),
        ("el", "ell"), ("en", "eng"), ("es", "spa"), ("et", "est"), ("fa", "fas"), ("fi", "fin"),
        ("fr", "fra"), ("he", "heb"), ("hi", "hin"), ("hr", "hrv"), ("hu", "hun"), ("id", "ind"),
        ("it", "ita"), ("ja", "jpn"), ("ko", "kor"), ("lt", "lit"), ("lv", "lav"), ("ms", "msa"),
        ("nb", "nob"), ("nl", "nld"), ("pl", "pol"), ("pt", "por"), ("ro", "ron"), ("ru", "rus"),
        ("sk", "slk"), ("sl", "slv"), ("sr", "srp"), ("sv", "swe"), ("th", "tha"), ("tr", "tur"),
        ("uk", "ukr"), ("vi", "vie"), ("zh", "zho"),
    ];
    let primary = primary.to_ascii_lowercase();
    TABLE.iter().find(|(p, _)| *p == primary).map(|&(_, code)| code)
}

/// The automatic choice with the built-in ISO 639-2 table. `available` in folder order (the first
/// file declaring a tag wins). `None` means English.
pub fn select_language<'a, T: AsRef<LangFileMeta>>(preferred: &[&str], available: &'a [T]) -> Option<&'a T> {
    select_language_with(preferred, available, |tag| LocaleAliases {
        iso639_2: iso639_2(primary_of(tag)).map(str::to_owned),
        abbreviation: None,
    })
}

/// The automatic choice with the locale names from `aliases` (called with the tag as given).
pub fn select_language_with<'a, T: AsRef<LangFileMeta>>(
    preferred: &[&str],
    available: &'a [T],
    aliases: impl Fn(&str) -> LocaleAliases,
) -> Option<&'a T> {
    let declared = |tag: &str| available.iter().find(|f| f.as_ref().locales.iter().any(|l| l == tag));
    let named = |code: &str| available.iter().find(|f| !code.is_empty() && f.as_ref().code == code);
    for &original in preferred {
        let tag = original.to_lowercase();
        let primary = primary_of(&tag);
        if primary == "en" {
            return None;
        }
        let found = declared(&tag)
            .or_else(|| named(&tag))
            .or_else(|| declared(primary))
            .or_else(|| named(primary))
            .or_else(|| {
                let names = aliases(original);
                let lower = |s: Option<String>| s.map(|s| s.to_lowercase()).unwrap_or_default();
                named(&lower(names.iso639_2)).or_else(|| named(&lower(names.abbreviation)))
            });
        if found.is_some() {
            return found;
        }
    }
    None
}

fn primary_of(tag: &str) -> &str {
    tag.split('-').next().unwrap_or(tag)
}

/// What a language request (`Use` in Text.cpp) settles on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// "en" or the code of an available file.
    pub code: String,
    /// The request was "auto" or empty: following the Windows language.
    pub automatic: bool,
    /// False when a named language is not available (the code is then "en").
    pub ok: bool,
}

/// Resolves a saved or picked language: "auto" (or empty) is the automatic choice, "en" English,
/// anything else must be a valid code of an available file.
pub fn resolve<T: AsRef<LangFileMeta>>(requested: &str, preferred: &[&str], available: &[T]) -> Resolved {
    let mut code = requested.to_lowercase();
    let automatic = code.is_empty() || code == "auto";
    if automatic {
        code = select_language(preferred, available).map_or_else(|| "en".to_owned(), |f| f.as_ref().code.clone());
    }
    let ok = code == "en" || (valid_code(&code) && available.iter().any(|f| f.as_ref().code == code));
    if !ok {
        code = "en".to_owned();
    }
    Resolved { code, automatic, ok }
}
