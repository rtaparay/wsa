// WSA-Next © 2026 Marek Wesołowski - wesmar
//! JSON as `build-receipt.json` is written: two spaces, CRLF, members in the order given, as
//! PowerShell's `ConvertTo-Json` left it.

/// A value to write.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Bool(bool),
    Number(u64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    /// A list of texts.
    pub fn texts<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Self {
        Self::List(items.into_iter().map(|s| Self::Text(s.as_ref().to_owned())).collect())
    }

    /// The document, with a line end.
    pub fn document(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out.push_str("\r\n");
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Number(n) => out.push_str(&n.to_string()),
            Self::Text(text) => quote(out, text),
            Self::List(items) => block(out, depth, ['[', ']'], items, |out, item| item.write(out, depth + 1)),
            Self::Object(members) => block(out, depth, ['{', '}'], members, |out, (name, value)| {
                quote(out, name);
                out.push_str(": ");
                value.write(out, depth + 1);
            }),
        }
    }
}

fn block<T>(out: &mut String, depth: usize, brackets: [char; 2], items: &[T], each: impl Fn(&mut String, &T)) {
    out.push(brackets[0]);
    for (i, item) in items.iter().enumerate() {
        out.push_str(if i == 0 { "\r\n" } else { ",\r\n" });
        out.push_str(&"  ".repeat(depth + 1));
        each(out, item);
    }
    if !items.is_empty() {
        out.push_str("\r\n");
        out.push_str(&"  ".repeat(depth));
    }
    out.push(brackets[1]);
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}
