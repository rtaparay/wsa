// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The JSON of key maps, as `legacy/src/support/Json.{h,cpp}` reads and writes it, so that a key
//! map saved by either program loads in the other and reads back the same:
//!
//! - reading: RFC 8259, an optional UTF-8 BOM, at most 64 levels, a repeated member's last value
//!   wins, numbers keep their text (read as `f64` with correct rounding, as `std::from_chars`);
//!   errors name the line and column (in UTF-16 units, as the C++ counted `wchar_t`);
//! - writing: two-space indent, members in key order (UTF-16 order of `std::map<std::wstring>`),
//!   a fraction as the shortest text that reads back as it (`std::format("{}", double)`, which picks
//!   fixed or scientific notation, whichever is shorter: `0.0001` is written `1e-04`).
//!
//! Only what key maps use is here (the release manifest has its own reader in `wsa-manifest`).

use std::cmp::Ordering;

/// A JSON value (`Json::Value`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    /// The number's text, as read or made.
    Number(String),
    String(String),
    Array(Vec<Value>),
    /// Members in the order read; a repeated name keeps one entry (the last value).
    Object(Vec<(String, Value)>),
}

static NULL: Value = Value::Null;

impl Value {
    /// `Json::Value::Real`: the shortest text that reads back as `v`; 0 for inf and nan.
    pub(crate) fn real(v: f64) -> Self {
        Self::Number(if v.is_finite() { format_real(v) } else { "0".to_owned() })
    }

    pub(crate) fn uint(v: u64) -> Self {
        Self::Number(v.to_string())
    }

    pub(crate) fn text(s: impl Into<String>) -> Self {
        Self::String(s.into())
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub(crate) fn is_object(&self) -> bool {
        matches!(self, Self::Object(_))
    }

    pub(crate) fn is_array(&self) -> bool {
        matches!(self, Self::Array(_))
    }

    /// The text of a string, `None` for other values.
    pub(crate) fn string(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// Any number as a double (`Value::Double`); `None` for other values or out of range (too big
    /// for a double, or a non-zero number too small for one, as `std::from_chars` reports them).
    pub(crate) fn double(&self) -> Option<f64> {
        match self {
            Self::Number(text) => {
                let v = text.parse::<f64>().ok().filter(|v| v.is_finite())?;
                let mantissa = text.split(['e', 'E']).next().unwrap_or("");
                let nonzero = mantissa.bytes().any(|b| (b'1'..=b'9').contains(&b));
                (v != 0.0 || !nonzero).then_some(v)
            }
            _ => None,
        }
    }

    pub(crate) fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The items of an array; empty for other values (`Items`).
    pub(crate) fn items(&self) -> &[Value] {
        match self {
            Self::Array(items) => items,
            _ => &[],
        }
    }

    /// A member, or null (`operator[]`).
    pub(crate) fn get(&self, key: &str) -> &Value {
        match self {
            Self::Object(members) => members.iter().find(|(k, _)| k == key).map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }

    /// A string member, or `fallback` (`StringOr`).
    pub(crate) fn string_or(&self, key: &str, fallback: &str) -> String {
        self.get(key).string().unwrap_or(fallback).to_owned()
    }
}

/// An object from members (a repeated name keeps the last).
pub(crate) fn object(members: Vec<(&str, Value)>) -> Value {
    let mut out: Vec<(String, Value)> = Vec::with_capacity(members.len());
    for (key, value) in members {
        insert(&mut out, key.to_owned(), value);
    }
    Value::Object(out)
}

fn insert(members: &mut Vec<(String, Value)>, key: String, value: Value) {
    if let Some(slot) = members.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = value;
    } else {
        members.push((key, value));
    }
}

/// `std::format(L"{}", v)` of a finite double: the shortest digits that read back as `v`, in fixed
/// notation or in scientific notation with at least two exponent digits, whichever is shorter
/// (fixed on a tie), as `std::to_chars` without a format.
pub(crate) fn format_real(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    // Rust's `{:e}` is the shortest round-trip: "1.2345e-5", "5e0".
    let sci = format!("{v:e}");
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };

    let scientific = {
        let mut s = String::from(sign);
        s.push_str(&digits[..1]);
        if digits.len() > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        s.push('e');
        s.push(if exponent < 0 { '-' } else { '+' });
        s.push_str(&format!("{:02}", exponent.unsigned_abs()));
        s
    };
    let fixed = {
        let mut s = String::from(sign);
        let point = exponent + 1; // digits before the decimal point
        if point <= 0 {
            s.push_str("0.");
            s.push_str(&"0".repeat(point.unsigned_abs() as usize));
            s.push_str(&digits);
        } else if point as usize >= digits.len() {
            s.push_str(&digits);
            s.push_str(&"0".repeat(point as usize - digits.len()));
        } else {
            s.push_str(&digits[..point as usize]);
            s.push('.');
            s.push_str(&digits[point as usize..]);
        }
        s
    };
    if scientific.len() < fixed.len() {
        scientific
    } else {
        fixed
    }
}

/// Parses UTF-8 JSON text (`Json::Parse`).
pub(crate) fn parse(utf8: &[u8]) -> Result<Value, String> {
    let utf8 = utf8.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(utf8); // a BOM written by some editors
    let text = String::from_utf8_lossy(utf8);
    let mut parser = Parser {
        s: text.chars().collect(),
        pos: 0,
    };
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.pos != parser.s.len() {
        return Err(parser.error("unexpected text after the value"));
    }
    Ok(value)
}

const MAX_DEPTH: usize = 64;

struct Parser {
    s: Vec<char>,
    pos: usize,
}

impl Parser {
    fn error(&self, what: &str) -> String {
        let (mut line, mut column) = (1usize, 1usize);
        for &c in self.s.iter().take(self.pos) {
            if c == '\n' {
                line += 1;
                column = 1;
            } else {
                column += c.len_utf16();
            }
        }
        format!("JSON: {what} (line {line}, column {column})")
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn consume(&mut self, word: &str) -> bool {
        let n = word.chars().count();
        if self.s.len() >= self.pos + n && self.s[self.pos..self.pos + n].iter().copied().eq(word.chars()) {
            self.pos += n;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        self.skip_space();
        let Some(c) = self.peek() else {
            return Err(self.error("value expected"));
        };
        match c {
            '{' => self.object(depth),
            '[' => self.array(depth),
            '"' => self.string().map(Value::String),
            _ if self.consume("true") => Ok(Value::Bool(true)),
            _ if self.consume("false") => Ok(Value::Bool(false)),
            _ if self.consume("null") => Ok(Value::Null),
            '-' | '0'..='9' => self.number(),
            _ => Err(self.error("value expected")),
        }
    }

    fn digits(&mut self) -> bool {
        let from = self.pos;
        while matches!(self.peek(), Some('0'..='9')) {
            self.pos += 1;
        }
        self.pos > from
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        if !self.digits() {
            return Err(self.error("digit expected"));
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            if !self.digits() {
                return Err(self.error("digit expected"));
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            if !self.digits() {
                return Err(self.error("digit expected"));
            }
        }
        Ok(Value::Number(self.s[start..self.pos].iter().collect()))
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1; // the opening quote
        // UTF-16 units, as the C++ kept them: a surrogate pair may come as two \u escapes.
        let mut out: Vec<u16> = Vec::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            if c == '"' {
                return Ok(String::from_utf16_lossy(&out));
            }
            if u32::from(c) < 0x20 {
                return Err(self.error("control character in a string"));
            }
            if c != '\\' {
                let mut buf = [0u16; 2];
                out.extend_from_slice(c.encode_utf16(&mut buf));
                continue;
            }
            let Some(e) = self.peek() else { break };
            self.pos += 1;
            let unit = match e {
                '"' => u16::from(b'"'),
                '\\' => u16::from(b'\\'),
                '/' => u16::from(b'/'),
                'b' => 0x08,
                'f' => 0x0C,
                'n' => u16::from(b'\n'),
                'r' => u16::from(b'\r'),
                't' => u16::from(b'\t'),
                'u' => {
                    if self.pos + 4 > self.s.len() {
                        return Err(self.error("incomplete \\u escape"));
                    }
                    let mut code = 0u16;
                    for _ in 0..4 {
                        let h = self.s[self.pos];
                        self.pos += 1;
                        let Some(d) = h.to_digit(16) else {
                            return Err(self.error("bad \\u escape"));
                        };
                        code = (code << 4) | d as u16;
                    }
                    code
                }
                _ => return Err(self.error("bad escape")),
            };
            out.push(unit);
        }
        Err(self.error("unterminated string"))
    }

    fn array(&mut self, depth: usize) -> Result<Value, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some(']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.error("',' or ']' expected")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, String> {
        self.pos += 1;
        let mut members = Vec::new();
        self.skip_space();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Value::Object(members));
        }
        loop {
            self.skip_space();
            if self.peek() != Some('"') {
                return Err(self.error("member name expected"));
            }
            let key = self.string()?;
            self.skip_space();
            if self.peek() != Some(':') {
                return Err(self.error("':' expected"));
            }
            self.pos += 1;
            let value = self.value(depth + 1)?;
            insert(&mut members, key, value);
            self.skip_space();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some('}') => {
                    self.pos += 1;
                    return Ok(Value::Object(members));
                }
                _ => return Err(self.error("',' or '}' expected")),
            }
        }
    }
}

fn escape(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `std::map<std::wstring>`'s order: UTF-16 code units.
fn utf16_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn write_value(out: &mut String, v: &Value, indent: usize) {
    let pad = " ".repeat(indent + 2);
    let close = " ".repeat(indent);
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(text) => out.push_str(text),
        Value::String(s) => escape(out, s),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad);
                write_value(out, item, indent + 2);
            }
            out.push('\n');
            out.push_str(&close);
            out.push(']');
        }
        Value::Object(members) if members.is_empty() => out.push_str("{}"),
        Value::Object(members) => {
            let mut sorted: Vec<&(String, Value)> = members.iter().collect();
            sorted.sort_by(|a, b| utf16_order(&a.0, &b.0));
            out.push_str("{\n");
            for (i, (key, item)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad);
                escape(out, key);
                out.push_str(": ");
                write_value(out, item, indent + 2);
            }
            out.push('\n');
            out.push_str(&close);
            out.push('}');
        }
    }
}

/// Pretty-printed UTF-8 JSON with a final newline (`Json::Write`).
pub(crate) fn write(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // The texts of this test and of the next errors are what the C++ printed (Json.cpp built with MSVC).
    #[test]
    fn reals_as_std_format_writes_them() {
        for (v, text) in [
            (0.15, "0.15"),
            (0.5, "0.5"),
            (1.0, "1"),
            (5.0, "5"),
            (0.05, "0.05"),
            (100000.0, "1e+05"),
            (120000.0, "120000"),
            (0.00012, "0.00012"),
            (1e-5, "1e-05"),
            (10000.0, "10000"),
            (0.0001, "1e-04"),
            (0.001, "0.001"),
            (1e16, "1e+16"),
            (123456.0, "123456"),
            (1e22, "1e+22"),
            (-0.25, "-0.25"),
            (0.43666666666666665, "0.43666666666666665"),
            (1.5e-7, "1.5e-07"),
            (0.0, "0"),
        ] {
            assert_eq!(format_real(v), text, "{v}");
            assert_eq!(format_real(v).parse::<f64>().unwrap(), v);
        }
        assert_eq!(Value::real(f64::NAN), Value::Number("0".into()));
        assert_eq!(Value::real(f64::INFINITY), Value::Number("0".into()));
    }

    #[test]
    fn parses_like_the_cpp() {
        let v = parse(b"\xEF\xBB\xBF{\"a\": 1, \"a\": [true, null, \"x\\u0041\"], \"b\": -0.5e1}").unwrap();
        assert_eq!(v.get("a").items().len(), 3);
        assert_eq!(v.get("a").items()[2].string(), Some("xA"));
        assert_eq!(v.get("b").double(), Some(-5.0));
        assert!(v.get("missing").is_null());
        assert_eq!(parse(b"\"\\ud83d\\ude00\"").unwrap().string(), Some("\u{1F600}"));
        assert_eq!(parse(b"1e999").unwrap().double(), None);
        assert_eq!(parse(b"1e-999").unwrap().double(), None);
        assert_eq!(parse(b"0e-999").unwrap().double(), Some(0.0));
    }

    #[test]
    fn errors_name_line_and_column() {
        assert_eq!(
            parse(b"{\n  \"a\": x}").unwrap_err(),
            "JSON: value expected (line 2, column 8)"
        );
        assert_eq!(parse(b"[1,]").unwrap_err(), "JSON: value expected (line 1, column 4)");
        assert_eq!(
            parse(b"{} x").unwrap_err(),
            "JSON: unexpected text after the value (line 1, column 4)"
        );
        for (text, error) in [
            ("1.", "JSON: digit expected (line 1, column 3)"),
            ("[1 2]", "JSON: ',' or ']' expected (line 1, column 4)"),
            ("{\"a\" 1}", "JSON: ':' expected (line 1, column 6)"),
            ("{a:1}", "JSON: member name expected (line 1, column 2)"),
            ("\"\\q\"", "JSON: bad escape (line 1, column 4)"),
            ("\"\\u12\"", "JSON: incomplete \\u escape (line 1, column 4)"),
            (
                "\"\u{1F600}\" x",
                "JSON: unexpected text after the value (line 1, column 6)",
            ),
        ] {
            assert_eq!(parse(text.as_bytes()).unwrap_err(), error, "{text}");
        }
        assert_eq!(parse(b"-01").unwrap().double(), Some(-1.0)); // not JSON, and read by the C++
        assert_eq!(
            parse(b"\"a\nb\"").unwrap_err(),
            "JSON: control character in a string (line 2, column 1)"
        );
        assert_eq!(parse(b"-").unwrap_err(), "JSON: digit expected (line 1, column 2)");
        assert_eq!(
            parse(b"\"ab").unwrap_err(),
            "JSON: unterminated string (line 1, column 4)"
        );
        let deep = "[".repeat(65) + &"]".repeat(65);
        assert!(parse(deep.as_bytes()).is_ok());
        let deeper = "[".repeat(66) + &"]".repeat(66);
        assert!(parse(deeper.as_bytes()).unwrap_err().contains("nested too deeply"));
    }

    #[test]
    fn writes_sorted_and_indented() {
        let v = object(vec![
            ("b", Value::Array(vec![Value::uint(1), Value::text("q\"\n\u{1}")])),
            ("a", Value::Object(vec![])),
            ("c", Value::Array(vec![])),
        ]);
        assert_eq!(
            write(&v),
            "{\n  \"a\": {},\n  \"b\": [\n    1,\n    \"q\\\"\\n\\u0001\"\n  ],\n  \"c\": []\n}\n"
        );
    }
}
