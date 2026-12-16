// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The text of `manifest.json`, in the layout of `package-release.sh`, and the one change made to a
//! finished manifest: its `app` entry. Every other byte stays as it was.

use crate::component::Packed;
use crate::error::{Result, fail};
use std::ops::Range;
use wsa_manifest::{AppRelease, ComponentKind};

/// What the manifest says besides its components.
#[derive(Debug, Clone)]
pub struct Head<'a> {
    pub version: &'a str,
    pub android: &'a str,
    pub variant: &'a str,
    /// Only written when it is not x64 (absent means x64).
    pub arch: &'a str,
    /// Tag and version.
    pub kernelsu: Option<(&'a str, u32)>,
    /// Prefix of the components' URLs.
    pub base_url: &'a str,
}

/// A JSON string.
fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The whole manifest.
pub fn manifest(head: &Head<'_>, components: &[Packed]) -> String {
    let mut lines = vec![
        "  \"format\": 1".to_owned(),
        "  \"name\": \"WSA-Rust\"".to_owned(),
        format!("  \"version\": {}", quote(head.version)),
        format!("  \"android\": {}", quote(head.android)),
        format!("  \"variant\": {}", quote(head.variant)),
    ];
    if head.arch != "x64" {
        lines.push(format!("  \"arch\": {}", quote(head.arch)));
    }
    if let Some((tag, version)) = head.kernelsu {
        lines.push(format!(
            "  \"kernelsu\": {{ \"tag\": {}, \"version\": {version} }}",
            quote(tag)
        ));
    }
    lines.push("  \"minWindowsBuild\": 22000".to_owned());
    let components: Vec<String> = components.iter().map(|c| component(head, c)).collect();
    lines.push(format!("  \"components\": [\n{}\n  ]", components.join(",\n")));
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

fn component(head: &Head<'_>, c: &Packed) -> String {
    let mut lines = vec![
        format!("      \"id\": {}", quote(&c.id)),
        format!("      \"kind\": \"{}\"", c.kind.as_str()),
        format!("      \"target\": {}", quote(&c.target)),
        format!("      \"url\": {}", quote(&format!("{}{}", head.base_url, c.file))),
        format!("      \"packedSize\": {}", c.packed_size),
        format!("      \"packedSha256\": \"{}\"", c.packed_sha256),
        format!("      \"size\": {}", c.size),
    ];
    if c.kind != ComponentKind::Archive {
        // The unpacked file as installed: the signed manifest vouches for the installed images.
        lines.push(format!("      \"sha256\": \"{}\"", c.sha256));
    }
    lines.push(format!("      \"version\": {}", quote(head.version)));
    if c.optional {
        lines.push("      \"optional\": true".to_owned());
    }
    format!("    {{\n{}\n    }}", lines.join(",\n"))
}

/// `manifest` with `app` as its entry of the Setup, in place of the one it has or at the end.
pub fn with_app(manifest: &str, app: &AppRelease) -> Result<String> {
    let mut lines = vec![
        format!("    \"version\": {}", quote(&app.version)),
        format!("    \"url\": {}", quote(&app.url)),
        format!("    \"size\": {}", app.size),
        format!("    \"sha256\": \"{}\"", app.sha256),
    ];
    if let Some(minimum) = &app.minimum {
        lines.push(format!("    \"minimum\": {}", quote(minimum)));
    }
    let value = format!("{{\n{}\n  }}", lines.join(",\n"));
    let members = members(manifest).ok_or_else(|| fail("the manifest is not a JSON object"))?;
    if let Some((_, range)) = members.iter().find(|(name, _)| *name == "\"app\"") {
        return Ok(format!("{}{value}{}", &manifest[..range.start], &manifest[range.end..]));
    }
    let (_, last) = members.last().ok_or_else(|| fail("the manifest is empty"))?;
    Ok(format!(
        "{},\n  \"app\": {value}{}",
        &manifest[..last.end],
        &manifest[last.end..]
    ))
}

/// The members of a JSON object: each name as written, with its quotes, and where its value is.
/// For text that parsed as JSON before: it only finds the ends of things.
fn members(json: &str) -> Option<Vec<(&str, Range<usize>)>> {
    let mut members = Vec::new();
    let mut depth = 0u32;
    let mut name = None;
    let mut value: Option<Range<usize>> = None;
    let mut chars = json.char_indices();
    while let Some((at, c)) = chars.next() {
        let mut end = at + c.len_utf8();
        if c == '"' {
            while let Some((i, c)) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == '"' {
                    end = i + 1;
                    break;
                }
            }
        }
        if c.is_whitespace() || c == '\u{feff}' {
            continue;
        }
        match (c, depth) {
            ('{', 0) => {
                depth = 1;
                continue;
            }
            (':', 1) => {
                name = Some(&json[value.take()?]);
                continue;
            }
            (',' | '}', 1) => {
                if let (Some(name), Some(value)) = (name.take(), value.take()) {
                    members.push((name, value));
                }
                if c == '}' {
                    return Some(members);
                }
                continue;
            }
            ('{' | '[', _) => depth += 1,
            ('}' | ']', _) => depth = depth.checked_sub(1)?,
            _ => {}
        }
        value = Some(value.map_or(at, |v| v.start)..end);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_manifest::Sha256Digest;

    fn app(version: &str, minimum: Option<&str>) -> AppRelease {
        AppRelease {
            version: version.into(),
            url: "WSA-Rust.msi".into(),
            size: 7,
            sha256: Sha256Digest([0xab; 32]),
            minimum: minimum.map(str::to_owned),
        }
    }

    const BARE: &str = "{\n  \"format\": 1,\n  \"version\": \"a\\\"}, b\",\n  \"components\": [\n    {}\n  ]\n}\n";

    #[test]
    fn adds_replaces_and_keeps_the_rest() {
        let first = with_app(BARE, &app("0.5.0", None)).unwrap();
        let tail =
            "\n  ],\n  \"app\": {\n    \"version\": \"0.5.0\",\n    \"url\": \"WSA-Rust.msi\",\n    \"size\": 7,\n";
        assert!(first.contains(tail), "{first}");
        assert!(first.starts_with(&BARE[..BARE.len() - 3]));
        let second = with_app(&first, &app("0.6.0", Some("0.5.0"))).unwrap();
        assert!(second.contains("\"minimum\": \"0.5.0\"\n  }\n}\n"), "{second}");
        assert!(!second.contains("\"version\": \"0.5.0\""));
        assert_eq!(with_app(&second, &app("0.5.0", None)).unwrap(), first);
    }

    #[test]
    fn an_app_in_the_middle_is_replaced_in_place() {
        let text = "{ \"app\": {\"x\": [1, {}]}, \"version\": \"1\" }";
        let out = with_app(text, &app("0.5.0", None)).unwrap();
        assert!(out.starts_with("{ \"app\": {\n    \"version\": \"0.5.0\""), "{out}");
        assert!(out.ends_with("\n  }, \"version\": \"1\" }"), "{out}");
    }

    #[test]
    fn quotes_text() {
        assert_eq!(quote("Ω \"a\\b\"\n"), "\"Ω \\\"a\\\\b\\\"\\u000a\"");
    }
}
