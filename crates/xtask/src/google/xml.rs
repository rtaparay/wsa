// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The little XML of Android's permission allowlists: elements and attributes, nothing else is kept.

use std::fmt::Write;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Element {
    pub tag: String,
    attributes: Vec<(String, String)>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.to_owned(),
            ..Self::default()
        }
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.attributes.push((name.to_owned(), value.to_owned()));
        self
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let (_, value) = self.attributes.iter().find(|(n, _)| n == name)?;
        Some(value)
    }

    /// The elements called `tag`, this one included, in the order of the file.
    pub fn all<'a>(&'a self, tag: &str) -> Vec<&'a Element> {
        let mut found = Vec::new();
        let mut left = vec![self];
        while let Some(element) = left.pop() {
            if element.tag == tag {
                found.push(element);
            }
            left.extend(element.children.iter().rev());
        }
        found
    }

    /// The element as text, two spaces a level.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out
    }

    fn write(&self, out: &mut String, level: usize) {
        let indent = "  ".repeat(level);
        // Writing to a String cannot fail.
        let _ = write!(out, "{indent}<{}", self.tag);
        for (name, value) in &self.attributes {
            let _ = write!(out, " {name}=\"{}\"", escaped(value));
        }
        if self.children.is_empty() {
            out.push_str(" />");
            return;
        }
        out.push_str(">\n");
        for child in &self.children {
            child.write(out, level + 1);
            out.push('\n');
        }
        let _ = write!(out, "{indent}</{}>", self.tag);
    }
}

fn escaped(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#09;"),
            c => out.push(c),
        }
    }
    out
}

/// The root element of a document; why it cannot be read otherwise. Text between the elements is not
/// looked at.
pub fn parse(text: &str) -> Result<Element, String> {
    // The document is the only child of the first one.
    let mut open = vec![Element::default()];
    let mut rest = text.trim_start_matches('\u{feff}');
    while let Some(at) = rest.find('<') {
        let outside = open.len() == 1;
        if outside && !rest[..at].trim().is_empty() {
            return Err("text outside the root element".to_owned());
        }
        rest = &rest[at + 1..];
        let skipped = [("?", "?>"), ("!--", "-->"), ("![CDATA[", "]]>"), ("!DOCTYPE", ">")];
        if let Some((start, end)) = skipped.iter().find(|(start, _)| rest.starts_with(start)) {
            let body = &rest[start.len()..];
            let end_at = body.find(end).ok_or_else(|| format!("<{start} without its end"))?;
            if *end == ">" && body[..end_at].contains('[') {
                return Err("a document type of its own".to_owned());
            }
            rest = &body[end_at + end.len()..];
        } else if let Some(name) = rest.strip_prefix('/') {
            let (name, after) = name.split_once('>').ok_or("a tag without its end")?;
            let element = open.pop().ok_or("an end too many")?;
            let parent = open.last_mut().ok_or("an end too many")?;
            if element.tag != name.trim_end() {
                return Err(format!("<{}> ends with </{name}>", element.tag));
            }
            parent.children.push(element);
            rest = after;
        } else {
            let (element, closed, after) = tag(rest)?;
            let parent = open.last_mut().ok_or("no parent")?;
            if outside && !parent.children.is_empty() {
                return Err("more than one root element".to_owned());
            }
            if closed {
                parent.children.push(element);
            } else {
                open.push(element);
            }
            rest = after;
        }
    }
    match open.as_mut_slice() {
        [document] if rest.trim().is_empty() => document.children.pop().ok_or_else(|| "no element".to_owned()),
        [.., last] if !last.tag.is_empty() => Err(format!("<{}> without its end", last.tag)),
        _ => Err("text outside the root element".to_owned()),
    }
}

/// A start tag after its `<`: the element, whether it ends there too (`/>`), and what follows.
fn tag(text: &str) -> Result<(Element, bool, &str), String> {
    let name_end = |text: &str| {
        text.find(|c: char| c.is_whitespace() || "=/>'\"<".contains(c))
            .filter(|end| *end > 0)
    };
    let end = name_end(text).ok_or("a tag without a name")?;
    let mut element = Element::new(&text[..end]);
    let mut rest = &text[end..];
    loop {
        let next = rest.trim_start();
        if let Some(after) = next.strip_prefix("/>") {
            return Ok((element, true, after));
        }
        if let Some(after) = next.strip_prefix('>') {
            return Ok((element, false, after));
        }
        let wrong = || format!("<{}>: not an attribute", element.tag);
        // A space goes before every attribute.
        let end = name_end(next).filter(|_| next.len() < rest.len()).ok_or_else(wrong)?;
        let attribute = &next[..end];
        let value = next[end..].trim_start().strip_prefix('=').ok_or_else(wrong)?;
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| "'\"".contains(*c)).ok_or_else(wrong)?;
        let (value, after) = value[1..].split_once(quote).ok_or_else(wrong)?;
        if value.contains('<') || element.get(attribute).is_some() {
            return Err(wrong());
        }
        element = element.with(attribute, &unescaped(value)?);
        rest = after;
    }
}

fn unescaped(value: &str) -> Result<String, String> {
    let value = value.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
    let mut parts = value.split('&');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (entity, text) = part.split_once(';').ok_or("an & without its ;")?;
        let character = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity.strip_prefix('#').and_then(|number| {
                let code = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(code.ok()?)
            }),
        };
        out.push(character.ok_or_else(|| format!("unknown entity &{entity};"))?);
        out.push_str(text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_allowlist() {
        let text = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- <permission name=\"no\"/> -->\n\
            <permissions>\n  <privapp-permissions package='com.a'>\n\
            <!-- why > --><permission name = \"android.permission.A\"/>\n    <deny-permission\n name=\"B&amp;&#x43;\" />\n\
            </privapp-permissions>\n  <privapp-permissions package=\"com.b\"></privapp-permissions >\n</permissions>\n";
        let root = parse(text).unwrap();
        let blocks = root.all("privapp-permissions");
        let packages: Vec<_> = blocks.iter().map(|b| b.get("package").unwrap()).collect();
        assert_eq!(packages, ["com.a", "com.b"]);
        let names: Vec<_> = blocks[0]
            .children
            .iter()
            .map(|c| (c.tag.as_str(), c.get("name").unwrap()))
            .collect();
        assert_eq!(
            names,
            [("permission", "android.permission.A"), ("deny-permission", "B&C")]
        );
    }

    #[test]
    fn refuses_what_is_not_xml() {
        for text in [
            "",
            "text",
            "<a>",
            "<a></b>",
            "</a>",
            "<a/><b/>",
            "<a b/>",
            "<a b=c/>",
            "<a b='1' b='2'/>",
            "<a b='1'c='2'/>",
            "<a b='&x;'/>",
            "<a/>text",
            "<!-- <a/>",
            "<a",
            "<>",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    /// As Python's `xml.etree.ElementTree.indent` and `tostring` write it.
    #[test]
    fn writes_two_spaces_a_level() {
        let mut block = Element::new("privapp-permissions").with("package", "a&\"b\"<c>");
        block.children.push(Element::new("permission").with("name", "x"));
        let mut root = Element::new("permissions");
        assert_eq!(root.text(), "<permissions />");
        root.children.push(block);
        assert_eq!(
            root.text(),
            "<permissions>\n  <privapp-permissions package=\"a&amp;&quot;b&quot;&lt;c&gt;\">\n    \
             <permission name=\"x\" />\n  </privapp-permissions>\n</permissions>"
        );
        assert_eq!(parse(&root.text()).unwrap(), root);
    }
}
