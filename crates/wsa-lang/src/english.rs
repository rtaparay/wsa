// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The English string table: the reference of every translation (Text.cpp: `EnglishIds`,
//! `LoadResourceString`, `English`).
use std::borrow::Cow;
use std::sync::OnceLock;

/// English strings by id, ascending, without empty texts (an empty resource string does not exist
/// for Windows' string loader, so the C++ `EnglishIds` skips it too).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct English<'a> {
    entries: Vec<(u32, &'a str)>,
}

impl English<'static> {
    /// The table built from resources/lang/en.rc (what WSA-Rust.exe carries as its STRINGTABLE).
    pub fn builtin() -> &'static English<'static> {
        static TABLE: OnceLock<English<'static>> = OnceLock::new();
        TABLE.get_or_init(|| English::new(crate::ids::ENGLISH.iter().map(|&(id, _, text)| (id, text))))
    }
}

impl<'a> English<'a> {
    /// A table from (id, text) pairs in any order; a later duplicate wins, empty texts are dropped.
    pub fn new(entries: impl IntoIterator<Item = (u32, &'a str)>) -> Self {
        let mut entries: Vec<(u32, &'a str)> = entries.into_iter().collect();
        entries.reverse();
        entries.sort_by_key(|&(id, _)| id); // stable: the last duplicate comes first
        entries.dedup_by_key(|&mut (id, _)| id);
        entries.retain(|&(_, text)| !text.is_empty());
        Self { entries }
    }

    /// The English text of `id`, if the table has it.
    pub fn get(&self, id: u32) -> Option<&'a str> {
        self.entries
            .binary_search_by_key(&id, |&(i, _)| i)
            .ok()
            .map(|i| self.entries[i].1)
    }

    /// The English text, or `#<id>` for an id the table does not have (Text.cpp `English`).
    pub fn text(&self, id: u32) -> Cow<'a, str> {
        self.get(id).map_or_else(|| Cow::Owned(format!("#{id}")), Cow::Borrowed)
    }

    /// Whether the table has `id`.
    pub fn contains(&self, id: u32) -> bool {
        self.get(id).is_some()
    }

    /// Every id, ascending.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.entries.iter().map(|&(id, _)| id)
    }

    /// Every (id, text), ascending ids.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &'a str)> + '_ {
        self.entries.iter().copied()
    }

    /// Number of strings.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The `IDS_*` name of a built-in string id (for diagnostics).
pub fn id_name(id: u32) -> Option<&'static str> {
    let table = crate::ids::ENGLISH;
    table.binary_search_by_key(&id, |&(i, _, _)| i).ok().map(|i| table[i].1)
}
