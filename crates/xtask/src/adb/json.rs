// WSA-Next © 2026 Marek Wesołowski - wesmar
//! JSON text laid out as PowerShell's `ConvertTo-Json` does, which `play-apps.json` has always been.

use super::NEWLINE;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Text(String),
    Number(u64),
    List(Vec<Json>),
    /// Members in the order given.
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn texts(texts: &[String]) -> Self {
        Self::List(texts.iter().map(Self::text).collect())
    }

    pub fn write(&self) -> String {
        let mut out = String::new();
        self.put(&mut out, 0);
        out
    }

    fn put(&self, out: &mut String, depth: usize) {
        match self {
            Self::Text(text) => quote(out, text),
            Self::Number(number) => out.push_str(&number.to_string()),
            Self::List(items) => block(out, depth, ['[', ']'], items, |out, item| item.put(out, depth + 1)),
            Self::Object(members) => block(out, depth, ['{', '}'], members, |out, (name, value)| {
                quote(out, name);
                out.push_str(": ");
                value.put(out, depth + 1);
            }),
        }
    }
}

fn block<T>(out: &mut String, depth: usize, ends: [char; 2], items: &[T], put: impl Fn(&mut String, &T)) {
    out.push(ends[0]);
    for (i, item) in items.iter().enumerate() {
        out.push_str(if i == 0 { "" } else { "," });
        out.push_str(NEWLINE);
        out.push_str(&"  ".repeat(depth + 1));
        put(out, item);
    }
    if !items.is_empty() {
        out.push_str(NEWLINE);
        out.push_str(&"  ".repeat(depth));
    }
    out.push(ends[1]);
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\0'..='\u{1f}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_powershell_writes_it() {
        let json = Json::Object(vec![
            ("a", Json::List(vec![])),
            ("b", Json::Object(vec![("x", Json::Number(1))])),
            ("c", Json::texts(&["é".into(), "a\"b\\</>&'+\u{85}\t\u{1}".into()])),
        ]);
        // The output of PowerShell 7.7 for the same value.
        let expected = "{\n  \"a\": [],\n  \"b\": {\n    \"x\": 1\n  },\n  \"c\": [\n    \"é\",\n    \"a\\\"b\\\\</>&'+\\u0085\\t\\u0001\"\n  ]\n}";
        assert_eq!(json.write(), expected.replace('\n', NEWLINE));
        assert!(wsa_manifest::json::parse(json.write().as_bytes()).is_ok());
    }
}
