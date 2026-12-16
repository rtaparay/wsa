// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The JSON reader behind the manifest and the install state (port of `legacy/src/support/Json`).
//!
//! The text is parsed by `serde_json` into a small value tree whose accessors behave like the C++
//! `Json::Value` ones: a member of the wrong type reads as absent (`uint()` is `None` for a
//! fraction, an exponent, a negative number or one above `u64::MAX`), so the manifest rules on top
//! of it (defaults, required members) are the C++ rules.
//!
//! Accept/reject differences from the C++ parser, all of them stricter:
//! - a member name repeated in one object is rejected (C++: the last one wins). A signed
//!   manifest is vouched for as bytes, and two readers must never see two different manifests in
//!   the same bytes;
//! - RFC 8259 is enforced where the C++ parser was lax: leading zeros (`01`), lone UTF-16
//!   surrogates in `\u` escapes, invalid UTF-8 (C++ replaced it with U+FFFD) and numbers outside
//!   the `f64` range (`1e400`) are rejected.
//!
//! Kept from the C++ parser: a UTF-8 byte order mark is skipped, and no value may be nested
//! deeper than 64 levels (the C++ `kMaxDepth`), checked before `serde_json` sees the text.

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::collections::BTreeMap;
use std::fmt;

/// The deepest nesting the C++ parser accepted: the document is depth 0, a member or an item of a
/// value at depth `d` is at depth `d + 1`, and a value deeper than this is rejected.
pub const MAX_DEPTH: usize = 64;

/// A parsed JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// A non-negative integer that fits in 64 bits: the only kind of number sizes are read from.
    UInt(u64),
    /// Any other number (negative, fraction, exponent, larger than `u64::MAX`).
    OtherNumber(f64),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

static NULL: Value = Value::Null;

impl Value {
    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// The text of a string value.
    pub fn string(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// A size or count: only a plain non-negative integer that fits in 64 bits.
    pub fn uint(&self) -> Option<u64> {
        match self {
            Value::UInt(n) => Some(*n),
            _ => None,
        }
    }

    pub fn boolean(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The items of an array; empty for anything else.
    pub fn items(&self) -> &[Value] {
        match self {
            Value::Array(items) => items,
            _ => &[],
        }
    }

    /// The members of an object; `None` for anything else.
    pub fn members(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Object(members) => Some(members),
            _ => None,
        }
    }

    /// An object member, or null (also when this is not an object).
    pub fn get(&self, key: &str) -> &Value {
        match self {
            Value::Object(members) => members.get(key).unwrap_or(&NULL),
            _ => &NULL,
        }
    }

    /// A member's text, or `fallback` when it is absent or not text.
    pub fn string_or(&self, key: &str, fallback: &str) -> String {
        self.get(key).string().unwrap_or(fallback).to_owned()
    }
}

/// Why a document is not JSON the reader accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError(pub String);

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON: {}", self.0)
    }
}

impl std::error::Error for JsonError {}

/// Parses UTF-8 JSON text (a leading byte order mark is skipped).
pub fn parse(bytes: &[u8]) -> Result<Value, JsonError> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    check_depth(bytes)?;
    serde_json::from_slice::<Value>(bytes).map_err(|e| JsonError(e.to_string()))
}

/// Rejects a document with a value deeper than [`MAX_DEPTH`]. Inside `MAX_DEPTH + 1` open
/// containers only the closing bracket may follow: anything else would be a value too deep.
/// Malformed text is left to the parser.
fn check_depth(bytes: &[u8]) -> Result<(), JsonError> {
    let mut open = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b' ' | b'\t' | b'\n' | b'\r' => {}
            b']' | b'}' => open = open.saturating_sub(1),
            _ if open > MAX_DEPTH => {
                return Err(JsonError(format!("nested too deeply (offset {offset})")));
            }
            b'[' | b'{' => open += 1,
            b'"' => in_string = true,
            _ => {}
        }
    }
    Ok(())
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::UInt(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        // serde_json reports only negative integers this way ("-0" included): never a size.
        #[allow(clippy::cast_precision_loss)]
        Ok(Value::OtherNumber(v as f64))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::OtherNumber(v))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Value>()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut members = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            if members.contains_key(&key) {
                return Err(de::Error::custom(format_args!("member \"{key}\" appears twice")));
            }
            let value = map.next_value::<Value>()?;
            members.insert(key, value);
        }
        Ok(Value::Object(members))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_sizes_only_when_plain() {
        let v = parse(
            br#"{"a": 18446744073709551615, "b": 18446744073709551616, "c": 1.0, "d": 1e3, "e": -0, "f": -5, "g": 0}"#,
        )
        .unwrap();
        assert_eq!(v.get("a").uint(), Some(u64::MAX));
        assert_eq!(v.get("b").uint(), None);
        assert_eq!(v.get("c").uint(), None);
        assert_eq!(v.get("d").uint(), None);
        assert_eq!(v.get("e").uint(), None);
        assert_eq!(v.get("f").uint(), None);
        assert_eq!(v.get("g").uint(), Some(0));
    }

    #[test]
    fn bom_is_skipped() {
        assert!(parse(b"\xEF\xBB\xBF{}").unwrap().is_object());
    }

    #[test]
    fn duplicate_member_is_rejected() {
        let e = parse(br#"{"a": 1, "a": 2}"#).unwrap_err();
        assert!(e.0.contains("twice"), "{e}");
        assert!(parse(br#"{"x": {"a": 1, "a": 1}}"#).is_err());
    }

    #[test]
    fn rfc_violations_are_rejected() {
        for text in [
            &br#"{"a": 01}"#[..],
            br#"{"a": "\ud800"}"#,
            b"{\"a\": \"\xFF\"}",
            br#"{"a": 1e400}"#,
            br#"{"a": 1} x"#,
            b"{\"a\": \"\x01\"}",
            br#"{"a": 1,}"#,
            b"",
        ] {
            assert!(parse(text).is_err(), "{}", String::from_utf8_lossy(text));
        }
    }

    #[test]
    fn depth_limit_matches_the_cpp_parser() {
        // 65 nested arrays: the innermost (empty) one is at depth 64.
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse(ok.as_bytes()).is_ok());
        // One more level, or a value inside the 65th array, is too deep.
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 2), "]".repeat(MAX_DEPTH + 2));
        assert!(parse(deep.as_bytes()).is_err());
        let value = format!("{}1{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse(value.as_bytes()).is_err());
        let value = format!("{}1{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(value.as_bytes()).is_ok());
        // Brackets inside strings do not count.
        let text = format!("[\"{}\\\"\"]", "[".repeat(200));
        assert!(parse(text.as_bytes()).is_ok());
    }

    #[test]
    fn wrong_types_read_as_absent() {
        let v = parse(br#"{"s": 5, "n": "5", "b": 1, "arr": {}}"#).unwrap();
        assert_eq!(v.get("s").string(), None);
        assert_eq!(v.get("n").uint(), None);
        assert_eq!(v.get("b").boolean(), None);
        assert!(v.get("arr").items().is_empty());
        assert_eq!(v.get("missing"), &Value::Null);
        assert_eq!(v.get("s").get("x"), &Value::Null);
        assert_eq!(v.string_or("s", "fallback"), "fallback");
    }
}
