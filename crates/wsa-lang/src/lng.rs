// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The .lng format (Text.cpp: `ReadLng`, `Unescape`, `Escape`, `ValidCode`):
//!
//! ```text
//! # comment
//! #name=Polski          the name shown in the menu (in that language)
//! #locale=pl,pt-BR      Windows languages the file covers (lower-cased, '_' read as '-')
//! 10003=OK              ID=text, UTF-8, escapes \n \r \t \\
//! ```
//!
//! Parsing never fails, like the C++ reader: lines it cannot use are skipped and listed in
//! [`LangFile::skipped`] with their line numbers.
use std::collections::BTreeMap;
use std::path::Path;

/// Header of a language file: what the language menu and the automatic choice need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LangFileMeta {
    /// The file name without `.lng`, lower case ("pl", "pt-br", "zh-cn").
    pub code: String,
    /// `#name=`, or the code when the file has none.
    pub name: String,
    /// `#locale=` tags, lower case, `_` replaced by `-`, in file order.
    pub locales: Vec<String>,
}

/// One `ID=text` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The text with escapes resolved.
    pub text: String,
    /// 1-based line number in the file.
    pub line: usize,
}

/// Why a line was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// No `=` in the line.
    NoEquals,
    /// The line starts with `=`.
    EmptyKey,
    /// More than 9 characters before `=`.
    KeyTooLong,
    /// The key is not a decimal number.
    NotNumeric,
}

/// A line that is neither a comment, a header, a blank line nor an `ID=text` line, or an id that
/// appears again (the later line wins, as in the C++ reader).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnostic {
    /// The line was ignored.
    Skipped {
        /// 1-based line number.
        line: usize,
        /// Why.
        reason: SkipReason,
    },
    /// `id` was already defined on `first`; the text of `line` replaces it.
    Duplicate {
        /// 1-based line number of the later definition.
        line: usize,
        /// The id.
        id: u32,
        /// Line of the earlier definition.
        first: usize,
    },
}

/// A parsed language file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LangFile {
    /// Header (`#name=`, `#locale=`) and code.
    pub meta: LangFileMeta,
    /// Whether the file has a non-empty `#name=` line (otherwise `meta.name` is the code).
    pub has_name: bool,
    /// The strings by id. An empty text counts as missing.
    pub strings: BTreeMap<u32, Entry>,
    /// Lines that were not used.
    pub diagnostics: Vec<Diagnostic>,
}

impl LangFile {
    /// Parses the text of a .lng file. The code is empty; see [`LangFile::parse_with_code`].
    pub fn parse(text: &str) -> Self {
        Self::parse_with_code("", text)
    }

    /// Parses a .lng file whose code (file name without `.lng`) is `code`.
    pub fn parse_with_code(code: &str, text: &str) -> Self {
        let mut file = LangFile {
            meta: LangFileMeta {
                code: code.to_lowercase(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut name = None;
        for (index, raw) in text.split('\n').enumerate() {
            let line = if index == 0 {
                raw.strip_prefix('\u{feff}').unwrap_or(raw)
            } else {
                raw
            };
            file.read_line(index + 1, line, &mut name);
        }
        let name = name.filter(|n| !n.is_empty());
        file.has_name = name.is_some();
        file.meta.name = name.unwrap_or_else(|| file.meta.code.clone());
        file
    }

    /// Parses raw bytes: invalid UTF-8 becomes U+FFFD, as `MultiByteToWideChar` does.
    pub fn parse_bytes(code: &str, bytes: &[u8]) -> Self {
        Self::parse_with_code(code, &String::from_utf8_lossy(bytes))
    }

    fn read_line(&mut self, number: usize, line: &str, name: &mut Option<String>) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(value) = line.strip_prefix("#name=") {
            *name = Some(value.to_owned());
            return;
        }
        if let Some(list) = line.strip_prefix("#locale=") {
            for tag in list.to_lowercase().split(',') {
                let tag: String = tag
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .map(|c| if c == '_' { '-' } else { c })
                    .collect();
                if !tag.is_empty() {
                    self.meta.locales.push(tag);
                }
            }
            return;
        }
        if line.is_empty() || line.starts_with('#') {
            return;
        }
        let skip = |reason| Diagnostic::Skipped { line: number, reason };
        let Some(eq) = line.find('=') else {
            self.diagnostics.push(skip(SkipReason::NoEquals));
            return;
        };
        if eq == 0 {
            self.diagnostics.push(skip(SkipReason::EmptyKey));
            return;
        }
        if eq > 9 {
            self.diagnostics.push(skip(SkipReason::KeyTooLong));
            return;
        }
        let key = &line[..eq];
        if !key.bytes().all(|b| b.is_ascii_digit()) {
            self.diagnostics.push(skip(SkipReason::NotNumeric));
            return;
        }
        let id = key.bytes().fold(0u32, |id, b| id * 10 + u32::from(b - b'0')); // at most 9 digits
        let entry = Entry {
            text: unescape(&line[eq + 1..]),
            line: number,
        };
        if let Some(old) = self.strings.insert(id, entry) {
            self.diagnostics.push(Diagnostic::Duplicate {
                line: number,
                id,
                first: old.line,
            });
        }
    }

    /// The translated text of `id`, `None` when missing or empty.
    pub fn get(&self, id: u32) -> Option<&str> {
        self.strings.get(&id).map(|e| e.text.as_str()).filter(|t| !t.is_empty())
    }

    /// Code (file name without `.lng`).
    pub fn code(&self) -> &str {
        &self.meta.code
    }

    /// Menu name.
    pub fn name(&self) -> &str {
        &self.meta.name
    }
}

/// Resolves `\n \r \t \\`; any other backslash stays as it is.
pub fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let replacement = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('t') => Some('\t'),
                Some('\\') => Some('\\'),
                _ => None,
            };
            if let Some(r) = replacement {
                out.push(r);
                chars.next();
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// The inverse of [`unescape`]: newline, carriage return, tab and backslash as escapes.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out
}

/// A language code usable as a file name: 1 to 16 letters, digits, `-` or `_` (no paths).
pub fn valid_code(code: &str) -> bool {
    !code.is_empty() && code.chars().count() <= 16 && code.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// The lower-case file name without its extension ("PT-BR.lng" -> "pt-br").
pub fn code_from_path(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The code of a file the language folder offers: `<code>.lng` (any case) with a valid code other
/// than "en" (English is built in). `None` for any other file.
pub fn language_file_code(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    let code = code_from_path(path);
    (extension == "lng" && valid_code(&code) && code != "en").then_some(code)
}
