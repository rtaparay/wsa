// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The JSON reader an `.xapk`'s `manifest.json` needs: the grammar of `legacy/src/support/Json.cpp`
//! (RFC 8259, nesting at most 64 deep, a later duplicate key replaces an earlier one), reading
//! only. Numbers keep their text. The input is capped by the caller
//! ([`Limits::max_json`](crate::Limits::max_json)).

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

const MAX_DEPTH: u32 = 64;
static NULL: Value = Value::Null;

impl Value {
    /// Object member, or null.
    pub(crate) fn get(&self, key: &str) -> &Value {
        match self {
            Self::Object(members) => members.iter().find(|(k, _)| k == key).map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }

    /// Array items; none unless an array.
    pub(crate) fn items(&self) -> &[Value] {
        match self {
            Self::Array(items) => items,
            _ => &[],
        }
    }

    /// The member's string, else `fallback` (C++ `StringOr`).
    pub(crate) fn string_or(&self, key: &str, fallback: &str) -> String {
        match self.get(key) {
            Self::String(s) => s.clone(),
            _ => fallback.to_owned(),
        }
    }
}

/// Parses JSON text; `None` when it is not valid JSON.
pub(crate) fn parse(text: &str) -> Option<Value> {
    let mut p = Parser {
        s: text.as_bytes(),
        pos: 0,
    };
    let v = p.value(0)?;
    p.space();
    (p.pos == p.s.len()).then_some(v)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn word(&mut self, w: &[u8]) -> bool {
        if self.s[self.pos..].starts_with(w) {
            self.pos += w.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: u32) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        match self.peek()? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Value::String),
            b'-' | b'0'..=b'9' => self.number(),
            _ if self.word(b"true") => Some(Value::Bool(true)),
            _ if self.word(b"false") => Some(Value::Bool(false)),
            _ if self.word(b"null") => Some(Value::Null),
            _ => None,
        }
    }

    fn digits(&mut self) -> bool {
        let from = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos > from
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if !self.digits() {
            return None;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !self.digits() {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.digits() {
                return None;
            }
        }
        // ASCII only, so always valid UTF-8.
        Some(Value::Number(
            String::from_utf8_lossy(&self.s[start..self.pos]).into_owned(),
        ))
    }

    fn string(&mut self) -> Option<String> {
        self.pos += 1; // the opening quote
        let mut units: Vec<u16> = Vec::new();
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            if c == b'"' {
                self.pos += 1;
                flush(&mut units, &mut out);
                return Some(out);
            }
            if c < 0x20 {
                return None;
            }
            if c != b'\\' {
                // A run of plain text, copied as it is (the input is a `&str`).
                let from = self.pos;
                while matches!(self.peek(), Some(c) if c != b'"' && c != b'\\' && c >= 0x20) {
                    self.pos += 1;
                }
                flush(&mut units, &mut out);
                out.push_str(std::str::from_utf8(&self.s[from..self.pos]).ok()?);
                continue;
            }
            self.pos += 1;
            let e = self.peek()?;
            self.pos += 1;
            let simple = match e {
                b'"' => '"',
                b'\\' => '\\',
                b'/' => '/',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'u' => {
                    let hex = self.s.get(self.pos..self.pos + 4)?;
                    let code = u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
                    if !hex.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    self.pos += 4;
                    // UTF-16 units: surrogate pairs come as two escapes.
                    units.push(code);
                    continue;
                }
                _ => return None,
            };
            flush(&mut units, &mut out);
            out.push(simple);
        }
    }

    fn array(&mut self, depth: u32) -> Option<Value> {
        self.pos += 1;
        let mut items = Vec::new();
        self.space();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(Value::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self, depth: u32) -> Option<Value> {
        self.pos += 1;
        let mut members: Vec<(String, Value)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        self.space();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(Value::Object(members));
        }
        loop {
            self.space();
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.space();
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let v = self.value(depth + 1)?;
            // A later duplicate replaces the earlier one (C++ `insert_or_assign`).
            match index.get(&key) {
                Some(&i) => members[i].1 = v,
                None => {
                    index.insert(key.clone(), members.len());
                    members.push((key, v));
                }
            }
            self.space();
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(Value::Object(members));
                }
                _ => return None,
            }
        }
    }
}

/// Pending `\u` units into the text (a lone surrogate becomes U+FFFD).
fn flush(units: &mut Vec<u16>, out: &mut String) {
    if !units.is_empty() {
        out.push_str(&String::from_utf16_lossy(units));
        units.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, parse};

    #[test]
    fn grammar() {
        let v =
            parse(r#" {"a": [1, -2.5e3, true, false, null], "b": "x\u00e9\ud83d\ude00\n", "a": "again"} "#).unwrap();
        assert_eq!(v.get("a"), &Value::String("again".into()));
        assert_eq!(v.string_or("b", ""), "x\u{e9}\u{1F600}\n");
        assert_eq!(v.string_or("missing", "fallback"), "fallback");
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\" 1}",
            "01x",
            "\"\u{1}\"",
            "\"\\x\"",
            "\"\\u12\"",
            "1 2",
            "-",
            "1.",
            "1e",
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
        assert!(parse(&format!("{}{}", "[".repeat(65), "]".repeat(65))).is_some());
        assert!(parse(&format!("{}{}", "[".repeat(66), "]".repeat(66))).is_none());
    }
}
