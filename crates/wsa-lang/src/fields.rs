// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `{...}` replacement fields of `std::format` patterns: the compatibility rule of lng-check
//! (Text.cpp: `ParseFields`, `CompatibleFields`) and the substitution `Text::Format` does.
//!
//! Rule: a translation may leave values out (word order, case forms) but may not reference values
//! the English pattern does not pass, use another format spec, or be malformed. Automatic fields
//! (`{}`) take the values in order, so a translation can drop trailing ones only; numbered fields
//! (`{0}`, `{1}`) can move freely. Numbered English patterns always receive at least two values
//! (`{0}` a name in lower case, `{1}` the same name capitalised), so a translation may use `{1}`
//! even when English uses only `{0}`. Mixing `{}` and `{0}` in one pattern is malformed.
use std::fmt::{self, Display, Write as _};

/// The fields of a pattern.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    /// Number of `{}` / `{:spec}` fields.
    pub automatic: usize,
    /// Indexes of `{n}` / `{n:spec}` fields, in pattern order.
    pub indexed: Vec<usize>,
    /// `:spec` parts (with the colon), in pattern order.
    pub specs: Vec<String>,
    /// False for an unclosed `{`, a lone `}`, a field id that is not a number, or mixed modes.
    pub valid: bool,
}

/// Parses the fields of a pattern (exactly as `ParseFields` in Text.cpp).
pub fn parse_fields(s: &str) -> Fields {
    let mut f = Fields {
        valid: true,
        ..Default::default()
    };
    let b = s.as_bytes(); // braces, colons and digits are ASCII; UTF-8 continuation bytes never match
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'{' => {
                if b.get(i + 1) == Some(&b'{') {
                    i += 2;
                    continue;
                }
                let Some(offset) = s[i..].find('}') else {
                    f.valid = false;
                    break;
                };
                let close = i + offset;
                let inside = &s[i + 1..close];
                let (id, spec) = match inside.find(':') {
                    Some(colon) => (&inside[..colon], Some(&inside[colon..])),
                    None => (inside, None),
                };
                if let Some(spec) = spec {
                    f.specs.push(spec.to_owned());
                }
                if id.is_empty() {
                    f.automatic += 1;
                } else if id.bytes().all(|c| c.is_ascii_digit()) {
                    // wcstoul: saturates at ULONG_MAX (32 bits on Windows).
                    let n = id
                        .parse::<u64>()
                        .map_or(u64::from(u32::MAX), |n| n.min(u64::from(u32::MAX)));
                    f.indexed.push(usize::try_from(n).unwrap_or(usize::MAX));
                } else {
                    f.valid = false;
                }
                i = close + 1;
            }
            b'}' => {
                if b.get(i + 1) == Some(&b'}') {
                    i += 2;
                    continue;
                }
                f.valid = false;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if f.automatic > 0 && !f.indexed.is_empty() {
        f.valid = false; // std::format forbids mixing the two
    }
    f
}

/// Whether `translation` can replace `english` (exactly as `CompatibleFields` in Text.cpp).
pub fn compatible_fields(english: &str, translation: &str) -> bool {
    let en = parse_fields(english);
    let tr = parse_fields(translation);
    if !tr.valid {
        return false;
    }
    let mut args = en.automatic;
    for &i in &en.indexed {
        args = args.max(i.saturating_add(1));
    }
    if !en.indexed.is_empty() {
        args = args.max(2);
    }
    if tr.automatic > args || tr.indexed.iter().any(|&i| i >= args) {
        return false;
    }
    tr.specs.iter().all(|s| en.specs.contains(s))
}

/// Why a pattern cannot be formatted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// `{` without a closing `}`, or a malformed field.
    Malformed(usize),
    /// A lone `}` at this byte offset.
    UnmatchedClose(usize),
    /// `{}` and `{n}` in one pattern.
    MixedIndexing,
    /// A field refers to a value that was not passed.
    MissingArgument(usize),
    /// A non-empty format spec (`{:>8}`); WSA-Rust's strings use none.
    UnsupportedSpec(String),
}

impl Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(at) => write!(f, "malformed replacement field at byte {at}"),
            Self::UnmatchedClose(at) => write!(f, "unmatched '}}' at byte {at}"),
            Self::MixedIndexing => f.write_str("automatic and numbered fields mixed"),
            Self::MissingArgument(i) => write!(f, "argument {i} not passed"),
            Self::UnsupportedSpec(s) => write!(f, "unsupported format spec {s}"),
        }
    }
}

impl std::error::Error for FormatError {}

/// `std::vformat` for the patterns of the string table: `{}` takes the next value, `{n}` value n,
/// `{{` and `}}` are literal braces. Format specs other than an empty one are rejected.
pub fn format_pattern(pattern: &str, args: &[&dyn Display]) -> Result<String, FormatError> {
    let b = pattern.as_bytes();
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut literal_start = 0;
    let mut next_auto = 0usize;
    let mut manual = false;
    let mut auto = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'{' if b.get(i + 1) == Some(&b'{') => {
                out.push_str(&pattern[literal_start..=i]);
                i += 2;
                literal_start = i;
            }
            b'}' if b.get(i + 1) == Some(&b'}') => {
                out.push_str(&pattern[literal_start..=i]);
                i += 2;
                literal_start = i;
            }
            b'}' => return Err(FormatError::UnmatchedClose(i)),
            b'{' => {
                out.push_str(&pattern[literal_start..i]);
                let start = i;
                i += 1;
                let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
                let index = if digits == 0 {
                    if manual {
                        return Err(FormatError::MixedIndexing);
                    }
                    auto = true;
                    next_auto += 1;
                    next_auto - 1
                } else {
                    let text = &pattern[i..i + digits];
                    if digits > 1 && text.starts_with('0') {
                        return Err(FormatError::Malformed(start));
                    }
                    if auto {
                        return Err(FormatError::MixedIndexing);
                    }
                    manual = true;
                    i += digits;
                    text.parse::<usize>().map_err(|_| FormatError::Malformed(start))?
                };
                match b.get(i) {
                    Some(b'}') => i += 1,
                    Some(b':') => {
                        let Some(offset) = pattern[i..].find('}') else {
                            return Err(FormatError::Malformed(start));
                        };
                        let spec = &pattern[i..i + offset];
                        if spec != ":" {
                            return Err(FormatError::UnsupportedSpec(spec.to_owned()));
                        }
                        i += offset + 1;
                    }
                    _ => return Err(FormatError::Malformed(start)),
                }
                let value = args.get(index).ok_or(FormatError::MissingArgument(index))?;
                write!(out, "{value}").map_err(|_| FormatError::Malformed(start))?;
                literal_start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&pattern[literal_start..]);
    Ok(out)
}
