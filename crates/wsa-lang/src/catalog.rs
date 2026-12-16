// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The strings the interface shows: the chosen language file with English as the per-string
//! fallback (Text.cpp: `Get`, `English`, `detail::VFormat`).
use crate::english::English;
use crate::fields::format_pattern;
use crate::lng::LangFile;
use std::borrow::Cow;
use std::fmt::Display;

/// Resolves string ids to text. A missing or empty translation falls back to English one string
/// at a time, so a partial file still works.
#[derive(Debug, Clone)]
pub struct Catalog<'e> {
    english: &'e English<'e>,
    language: Option<LangFile>,
}

impl<'e> Catalog<'e> {
    /// English only (code "en").
    pub fn english_only(english: &'e English<'e>) -> Self {
        Self {
            english,
            language: None,
        }
    }

    /// A translation over the English table.
    pub fn new(english: &'e English<'e>, language: LangFile) -> Self {
        Self {
            english,
            language: Some(language),
        }
    }

    /// The effective language code ("en" or the file's code).
    pub fn code(&self) -> &str {
        self.language.as_ref().map_or("en", LangFile::code)
    }

    /// The language file in use, if any.
    pub fn language(&self) -> Option<&LangFile> {
        self.language.as_ref()
    }

    /// The text of `id`: the translation, else English, else `#<id>`.
    pub fn get(&self, id: u32) -> Cow<'_, str> {
        match self.language.as_ref().and_then(|l| l.get(id)) {
            Some(text) => Cow::Borrowed(text),
            None => self.english.text(id),
        }
    }

    /// The English text of `id`, or `#<id>`.
    pub fn english(&self, id: u32) -> Cow<'e, str> {
        self.english.text(id)
    }

    /// `std::format` with the translated pattern. A translation with a broken pattern falls back to
    /// English; when English cannot be formatted either, the translated pattern is returned as is.
    pub fn format(&self, id: u32, args: &[&dyn Display]) -> String {
        let pattern = self.get(id);
        format_pattern(&pattern, args)
            .or_else(|_| format_pattern(&self.english(id), args))
            .unwrap_or_else(|_| pattern.into_owned())
    }
}
