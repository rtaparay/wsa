// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Reads the `privapp-permissions` blocks of Android's `etc/permissions/*.xml`: just enough XML
//! for those files, and an error for anything that is not well formed.

use std::collections::{HashMap, HashSet};

/// The permissions named for each package, allowed (`permission`) or denied (`deny-permission`).
pub type Listed = HashMap<String, HashSet<String>>;

/// Adds what `xml` lists to `listed`.
pub fn read(xml: &str, listed: &mut Listed) -> Result<(), String> {
    // The open elements; the package of those that are a privapp-permissions block.
    let mut open: Vec<(&str, Option<String>)> = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let skipped = [("<!--", "-->"), ("<?", "?>"), ("<![CDATA[", "]]>"), ("<!", ">")]
            .into_iter()
            .find(|(start, _)| rest.starts_with(start));
        if let Some((start, end)) = skipped {
            let length = rest[start.len()..]
                .find(end)
                .ok_or_else(|| format!("{start} does not end"))?;
            rest = &rest[start.len() + length + end.len()..];
            continue;
        }
        let end = tag_end(rest).ok_or("a tag does not end")?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            match open.pop() {
                Some((opened, _)) if opened == name.trim_end() => continue,
                _ => return Err(format!("</{name}> closes nothing")),
            }
        }
        let (tag, closed) = match tag.strip_suffix('/') {
            Some(tag) => (tag, true),
            None => (tag, false),
        };
        let (name, attributes) = tag.split_at(tag.find(char::is_whitespace).unwrap_or(tag.len()));
        if let Some((_, Some(package))) = open.last()
            && let Some(permission) = attribute(attributes, "name")?
        {
            listed.entry(package.clone()).or_default().insert(permission);
        }
        if !closed {
            let package = match name {
                "privapp-permissions" => attribute(attributes, "package")?,
                _ => None,
            };
            open.push((name, package));
        }
    }
    match open.pop() {
        Some((name, _)) => Err(format!("<{name}> is not closed")),
        None => Ok(()),
    }
}

/// Where the `>` of the tag `text` starts with is; one inside a quoted value does not count.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(at),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    None
}

fn attribute(mut text: &str, wanted: &str) -> Result<Option<String>, String> {
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return Ok(None);
        }
        let bad = || format!("an attribute is not understood: {text}");
        let (name, value) = text.split_once('=').ok_or_else(bad)?;
        let value = value.trim_start();
        let quote = value
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
            .ok_or_else(bad)?;
        let (value, after) = value[1..].split_once(quote).ok_or_else(bad)?;
        if name.trim_end() == wanted {
            let mut value = value.to_owned();
            for (entity, c) in [
                ("&lt;", "<"),
                ("&gt;", ">"),
                ("&quot;", "\""),
                ("&apos;", "'"),
                ("&amp;", "&"),
            ] {
                value = value.replace(entity, c);
            }
            return Ok(Some(value));
        }
        text = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(xml: &str) -> Result<Vec<String>, String> {
        let mut all = Listed::new();
        read(xml, &mut all)?;
        let mut lines: Vec<String> = all
            .iter()
            .flat_map(|(package, names)| names.iter().map(move |n| format!("{package} {n}")))
            .collect();
        lines.sort();
        Ok(lines)
    }

    #[test]
    fn reads_the_blocks() {
        let xml = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- <privapp-permissions> -->\n<permissions>
            <privapp-permissions package=\"com.a\">
                <permission name=\"P1\"/> <!-- why > this -->
                <deny-permission name = 'P2' />
                <permission name=\"P3\"></permission>
            </privapp-permissions>
            <permission name=\"outside\"><group gid=\"net\" name=\"nested\"/></permission>
            <privapp-permissions package='com.b'><permission x=\">\" name=\"P&amp;4\"/></privapp-permissions>
            <privapp-permissions package='com.c'/>
            <feature name=\"after\"/></permissions>";
        assert_eq!(listed(xml).unwrap(), ["com.a P1", "com.a P2", "com.a P3", "com.b P&4"]);
    }

    #[test]
    fn refuses_what_is_cut_off() {
        for xml in [
            "<a>",
            "<a",
            "<a></b>",
            "</a>",
            "<!-- ",
            "<privapp-permissions package=a></x>",
        ] {
            assert!(listed(xml).is_err(), "{xml}");
        }
        assert!(listed("").unwrap().is_empty());
    }
}
