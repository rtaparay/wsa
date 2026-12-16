// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Language files (.lng): parsing, placeholders, lng-check and lng-export.
//!
//! English is built in (generated from resources/lang/en.rc and resources/resource.h by build.rs)
//! and always works; every other language is a `language/<code>.lng` file. A missing or broken
//! string falls back to English one by one. This crate does no I/O: the caller reads the files and
//! the Windows preferred-language list. Port of legacy/src/support/Text.cpp and the `lng-check` /
//! `lng-export` commands of legacy/src/app/Cli.cpp.
#![forbid(unsafe_code)]

mod catalog;
mod english;
mod fields;
pub mod ids;
mod lng;
mod select;
mod tools;

pub use catalog::Catalog;
pub use english::{English, id_name};
pub use fields::{Fields, FormatError, compatible_fields, format_pattern, parse_fields};
pub use lng::{
    Diagnostic, Entry, LangFile, LangFileMeta, SkipReason, code_from_path, escape, language_file_code, unescape,
    valid_code,
};
pub use select::{LocaleAliases, Resolved, iso639_2, resolve, select_language, select_language_with};
pub use tools::{EXPORT_HEADER, LanguageInfo, Report, available, check, check_exit_code, export};
