// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The interface language the user chose: the Windows half of `legacy/src/support/Text.cpp`
//! (`ScanFiles`, `Detect`, `UseSaved`). Parsing, the fallback to English and the choice itself are
//! [`wsa_lang`]'s; this module reads `language\*.lng` next to the executable, the user's Windows
//! display languages and the setting "Language". The command line stays English and does not use it.
#![allow(unsafe_code)]

use crate::settings::Store;
use crate::wide::{from_wide, to_wide_z};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Globalization::{
    GetLocaleInfoEx, GetUserPreferredUILanguages, LOCALE_SABBREVLANGNAME, LOCALE_SISO639LANGNAME2, MUI_LANGUAGE_NAME,
};
use wsa_lang::{Catalog, English, LangFile, LocaleAliases};

/// The setting: "auto" (or nothing), "en" or the code of a file.
const SETTING: &str = "Language";

/// The user's preferred Windows display languages in their order ("pt-BR", "pl-PL").
#[must_use]
pub fn preferred_ui_languages() -> Vec<String> {
    let (mut count, mut size) = (0u32, 0u32);
    // SAFETY: a null buffer with size 0 only asks for the size needed.
    let sized =
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &raw mut count, std::ptr::null_mut(), &raw mut size) };
    if sized == 0 || size == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u16; size as usize];
    // SAFETY: `buffer` holds `size` UTF-16 units, as the first call asked.
    let read =
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &raw mut count, buffer.as_mut_ptr(), &raw mut size) };
    if read == 0 {
        return Vec::new();
    }
    let names = buffer.split(|&c| c == 0).filter(|name| !name.is_empty());
    names.map(from_wide).collect()
}

fn locale_info(tag: &str, kind: u32) -> Option<String> {
    let tag = to_wide_z(tag);
    let mut value = [0u16; 16];
    // SAFETY: `tag` is NUL-terminated; `value` is writable for the length passed.
    let n = unsafe { GetLocaleInfoEx(tag.as_ptr(), kind, value.as_mut_ptr(), value.len() as i32) };
    (n > 1).then(|| from_wide(&value[..n as usize - 1]).to_lowercase())
}

/// `LOCALE_SISO639LANGNAME2` and `LOCALE_SABBREVLANGNAME` of a locale ("por", "ptb").
#[must_use]
pub fn locale_aliases(tag: &str) -> LocaleAliases {
    LocaleAliases {
        iso639_2: locale_info(tag, LOCALE_SISO639LANGNAME2),
        abbreviation: locale_info(tag, LOCALE_SABBREVLANGNAME),
    }
}

/// `language\` next to the executable.
#[must_use]
pub fn directory() -> PathBuf {
    let exe = crate::system::module_path();
    exe.parent()
        .map_or_else(|| PathBuf::from("language"), |folder| folder.join("language"))
}

/// Every readable `.lng` file of `folder` whose name is a valid code, in name order.
#[must_use]
pub fn files(folder: &Path) -> Vec<LangFile> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).collect();
    paths.sort();
    let read = |path: &PathBuf| {
        let code = wsa_lang::language_file_code(path)?;
        Some(LangFile::parse_bytes(&code, &std::fs::read(path).ok()?))
    };
    paths.iter().filter_map(read).collect()
}

/// The catalog of the setting `requested` with `files`. A saved language whose file has gone falls
/// back to the Windows display language, as in `UseSaved`.
#[must_use]
pub fn catalog_of(requested: &str, preferred: &[String], mut files: Vec<LangFile>) -> Catalog<'static> {
    let requested = requested.to_lowercase();
    let named = requested == "en" || files.iter().any(|f| f.meta.code == requested);
    let code = if named {
        requested
    } else {
        let tags: Vec<&str> = preferred.iter().map(String::as_str).collect();
        wsa_lang::select_language_with(&tags, &files, locale_aliases)
            .map_or_else(|| "en".to_owned(), |f| f.meta.code.clone())
    };
    match files.iter().position(|f| f.meta.code == code) {
        Some(at) if code != "en" => Catalog::new(English::builtin(), files.swap_remove(at)),
        _ => Catalog::english_only(English::builtin()),
    }
}

/// The catalog the user chose in the window, or the one of the Windows display language
/// (`Text::UseSaved`).
#[must_use]
pub fn saved() -> Catalog<'static> {
    let requested = Store::user().read(SETTING, "auto");
    catalog_of(&requested, &preferred_ui_languages(), files(&directory()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translations() -> Vec<LangFile> {
        files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/language"))
    }

    #[test]
    fn the_saved_language_then_the_windows_one() {
        assert_eq!(translations().len(), 20);
        let spanish = ["es-PE".to_owned()];
        let code = |requested: &str| catalog_of(requested, &spanish, translations()).code().to_owned();
        assert_eq!(code("pl"), "pl");
        assert_eq!(code("PL"), "pl");
        assert_eq!(code("en"), "en");
        assert_eq!(code("auto"), "es");
        assert_eq!(code(""), "es");
        assert_eq!(code("xx"), "es"); // its file has gone
        assert_eq!(catalog_of("auto", &[], translations()).code(), "en");
        assert_eq!(catalog_of("pl", &spanish, Vec::new()).code(), "en"); // no files at all
    }

    #[test]
    fn windows_knows_its_locales() {
        let aliases = locale_aliases("pl-PL");
        assert_eq!(aliases.iso639_2.as_deref(), Some("pol"));
        assert!(!preferred_ui_languages().is_empty());
    }
}
