// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The languages of the Setup: `installer\msi-strings.json`, and one transform per language embedded in
//! the package, which Windows applies by the user's language. Windows Installer keeps text in an ANSI
//! code page; Hindi has none and stays English.

use super::setup::{ACTION_TEXTS, NEED_WINDOWS, NO_NEWER, failed};
use super::wizard::{Caption, DIALOGS, Wizard};
use crate::error::{At, Result, fail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use wsa_manifest::json::{self, Value};
use wsa_win::msi::{Database, Field, Form, OpenMode, fits_code_page, normalize};

type Strings = BTreeMap<String, String>;

/// What `installer\msi-strings.json` holds.
#[derive(Debug)]
pub struct Texts {
    english: Strings,
    pub languages: Vec<Language>,
}

/// A translation and how Windows Installer keeps it.
#[derive(Debug)]
pub struct Language {
    pub name: String,
    /// The Windows languages it is for; the first is the one the translated package names.
    pub lcids: Vec<u32>,
    pub code_page: u32,
    pub right_to_left: bool,
    /// Letters the code page lacks, and the ones written instead.
    replace: Vec<(String, String)>,
    strings: Strings,
}

impl Texts {
    /// Reads and checks the file: every language has every string of the English one.
    pub fn read(path: &Path) -> Result<Self> {
        let text = json::parse(&fs::read(path).at(path)?).map_err(|e| fail(format!("{}: {e}", path.display())))?;
        let strings = |language: &str| -> Strings {
            let members = text.get("strings").get(language).members();
            members
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| Some((key.clone(), value.string()?.to_owned())))
                .collect()
        };
        let english = strings("en");
        if english.is_empty() {
            return Err(fail("msi-strings.json: no English strings."));
        }
        // The English package has the neutral code page, where a letter outside ASCII would read differently
        // on each PC.
        if let Some((key, _)) = english.iter().find(|(_, text)| !text.is_ascii()) {
            return Err(fail(format!("msi-strings.json: en/{key} is not plain ASCII.")));
        }
        let mut languages = Vec::new();
        for (name, info) in text.get("languages").members().into_iter().flatten() {
            let strings = strings(name);
            let missing: Vec<&str> = english
                .keys()
                .filter(|key| strings.get(*key).is_none_or(String::is_empty))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(fail(format!("msi-strings.json: {name} lacks {}.", missing.join(", "))));
            }
            let number = |value: &Value| value.uint().and_then(|n| u32::try_from(n).ok());
            let bad = |what: &str| fail(format!("msi-strings.json: {name} has no valid {what}."));
            let lcids: Option<Vec<u32>> = info.get("lcids").items().iter().map(number).collect();
            let replace = info.get("replace").members().into_iter().flatten();
            languages.push(Language {
                name: name.clone(),
                lcids: lcids.filter(|ids| !ids.is_empty()).ok_or_else(|| bad("lcids"))?,
                code_page: number(info.get("codepage")).ok_or_else(|| bad("codepage"))?,
                right_to_left: info.get("rtl").boolean().unwrap_or(false),
                replace: replace
                    .filter_map(|(from, to)| Some((from.clone(), to.string()?.to_owned())))
                    .collect(),
                strings,
            });
        }
        Ok(Self { english, languages })
    }

    /// An English string.
    pub fn english(&self, key: &str) -> Result<&str> {
        let text = self.english.get(key).filter(|text| !text.is_empty());
        text.map(String::as_str)
            .ok_or_else(|| fail(format!("msi-strings.json: en lacks {key}.")))
    }
}

impl Language {
    /// A string as the code page can hold it.
    pub fn text(&self, key: &str) -> Result<String> {
        let what = format!("{}/{key}", self.name);
        let mut text = self
            .strings
            .get(key)
            .ok_or_else(|| fail(format!("{what} is missing.")))?
            .clone();
        for (from, to) in &self.replace {
            text = text.replace(from, to);
        }
        for_code_page(&text, self.code_page, &what)
    }
}

/// Text as the language's ANSI code page can hold it: precomposed letters it lacks are written as a base
/// letter and combining marks (Vietnamese). Anything else is an error, never a silent "?".
pub fn for_code_page(text: &str, code_page: u32, what: &str) -> Result<String> {
    let composed = normalize(text, Form::Composed).map_err(failed)?;
    let mut out = String::new();
    for element in elements(&composed) {
        if fits_code_page(element, code_page) {
            out.push_str(element);
            continue;
        }
        // A base letter with some of its marks composed (the code page's own letters, such as Vietnamese
        // "ă"), the other marks after it as combining characters ("ặ" = "ă" + dot below).
        let parts = normalize(element, Form::Decomposed).map_err(failed)?;
        let mut parts = parts.chars();
        let base = parts.next().unwrap_or_default();
        let marks: Vec<char> = parts.collect();
        if marks.len() > 16 {
            return Err(fail(format!("{what}: '{element}' has too many marks.")));
        }
        let mut written = None;
        for mask in (0..1u32 << marks.len()).rev() {
            let (mut head, mut rest) = (String::from(base), String::new());
            for (i, &mark) in marks.iter().enumerate() {
                if mask & (1 << i) == 0 {
                    rest.push(mark)
                } else {
                    head.push(mark)
                }
            }
            let head = normalize(&head, Form::Composed).map_err(failed)?;
            if head.chars().count() == 1 && fits_code_page(&head, code_page) && fits_code_page(&rest, code_page) {
                written = Some(head + &rest);
                break;
            }
        }
        out.push_str(
            &written.ok_or_else(|| fail(format!("{what}: '{element}' does not exist in code page {code_page}.")))?,
        );
    }
    Ok(out)
}

/// The letters of a text, each with the combining marks after it.
fn elements(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let end = rest
            .char_indices()
            .skip(1)
            .find(|&(_, c)| !is_mark(c))
            .map_or(rest.len(), |(at, _)| at);
        let (element, after) = rest.split_at(end);
        rest = after;
        (!element.is_empty()).then_some(element)
    })
}

/// The combining marks of the scripts Windows has ANSI code pages for.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{591}'..='\u{5C7}' | '\u{64B}'..='\u{65F}' | '\u{670}'
        | '\u{E31}' | '\u{E34}'..='\u{E3A}' | '\u{E47}'..='\u{E4E}' | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{3099}' | '\u{309A}')
}

/// The name of the publisher in the package and in its transforms.
#[derive(Debug)]
pub struct Manufacturer {
    pub full: String,
    /// The English database uses code page 1252, which has no "ł"; the Polish and Czech transforms carry
    /// the full name.
    pub plain: String,
}

impl Manufacturer {
    pub fn new(full: String) -> Result<Self> {
        let plain = for_code_page(&full.replace('ł', "l").replace('Ł', "L"), 1252, "Manufacturer")?;
        Ok(Self { full, plain })
    }
}

/// Embeds one transform per Windows language into the finished package; the languages the package now
/// has, as its summary lists them.
pub fn embed(
    msi: &Path,
    stage: &Path,
    texts: &Texts,
    wizard: &Wizard,
    manufacturer: &Manufacturer,
) -> Result<Vec<u32>> {
    let mut template = vec![1033];
    for language in &texts.languages {
        let transform = translate(msi, stage, language, wizard, manufacturer)
            .map_err(|e| fail(format!("{}: {e}", language.name)))?;
        let base = Database::open(msi, OpenMode::Transact).map_err(failed)?;
        for id in &language.lcids {
            let values = [Field::Text(&id.to_string()), Field::Stream(&transform)];
            base.execute("INSERT INTO `_Storages` (`Name`, `Data`) VALUES (?, ?)", &values)
                .map_err(failed)?;
            template.push(*id);
        }
        base.commit().map_err(failed)?;
        let ids: Vec<String> = language.lcids.iter().map(u32::to_string).collect();
        println!(
            "  {:<6} code page {:<4} -> {}",
            language.name,
            language.code_page,
            ids.join(", ")
        );
    }
    Ok(template)
}

/// The transform of one language: what turns the English package into a translated copy of it.
fn translate(
    msi: &Path,
    stage: &Path,
    language: &Language,
    wizard: &Wizard,
    manufacturer: &Manufacturer,
) -> Result<PathBuf> {
    let copy = stage.join(format!("{}.msi", language.name));
    fs::copy(msi, &copy).at(&copy)?;
    let db = Database::open(&copy, OpenMode::Transact).map_err(failed)?;
    let code_page = stage.join("codepage.idt");
    fs::write(
        &code_page,
        format!("\r\n\r\n{}\t_ForceCodepage\r\n", language.code_page),
    )
    .at(&code_page)?;
    db.import(stage, "codepage.idt").map_err(failed)?;

    let set = |table: &str, column: &str, key: &str, text: &str, row: &str| {
        let sql = format!("UPDATE `{table}` SET `{column}` = ? WHERE `{key}` = ?");
        db.execute(&sql, &[Field::Text(text), Field::Text(row)]).map_err(failed)
    };
    let control = "WHERE `Dialog_` = ? AND `Control` = ?";
    for c in &wizard.controls {
        let Caption::Key(prefix, key) = c.caption else { continue };
        let text = format!("{prefix}{}", language.text(key)?);
        let values = [Field::Text(&text), Field::Text(c.dialog), Field::Text(c.name)];
        db.execute(&format!("UPDATE `Control` SET `Text` = ? {control}"), &values)
            .map_err(failed)?;
    }
    let title = language.text("SetupTitle")?;
    for dialog in &DIALOGS {
        set("Dialog", "Title", "Dialog", &title, dialog.name)?;
    }
    let local = for_code_page(&manufacturer.full, language.code_page, "Manufacturer");
    let local = local.as_ref().unwrap_or(&manufacturer.plain);
    let description = language.text("ShortcutDesc")?;
    set(
        "Property",
        "Value",
        "Property",
        &language.lcids[0].to_string(),
        "ProductLanguage",
    )?;
    set("Property", "Value", "Property", local, "Manufacturer")?;
    set("Property", "Value", "Property", &description, "ARPCOMMENTS")?;
    set(
        "LaunchCondition",
        "Description",
        "Condition",
        &language.text("Need64")?,
        NEED_WINDOWS,
    )?;
    set(
        "LaunchCondition",
        "Description",
        "Condition",
        &language.text("NewerInstalled")?,
        NO_NEWER,
    )?;
    for shortcut in ["StartMenuShortcut", "DesktopShortcut"] {
        set("Shortcut", "Description", "Shortcut", &description, shortcut)?;
    }
    for (action, key) in ACTION_TEXTS {
        set("ActionText", "Description", "Action", &language.text(key)?, action)?;
    }
    if language.right_to_left {
        // Right to left: text, check boxes and the dialogs themselves (32 + 64 + 128 per control,
        // 128 + 256 + 512 per dialog). The license stays English, left to right.
        for c in wizard.controls.iter().filter(|c| matches!(c.kind, "Text" | "CheckBox")) {
            let values = [
                Field::Int(c.attributes | 0xE0),
                Field::Text(c.dialog),
                Field::Text(c.name),
            ];
            db.execute(&format!("UPDATE `Control` SET `Attributes` = ? {control}"), &values)
                .map_err(failed)?;
        }
        for dialog in &DIALOGS {
            let values = [Field::Int(dialog.attributes | 0x380), Field::Text(dialog.name)];
            db.execute("UPDATE `Dialog` SET `Attributes` = ? WHERE `Dialog` = ?", &values)
                .map_err(failed)?;
        }
    }
    db.commit().map_err(failed)?;
    let reference = Database::open(msi, OpenMode::ReadOnly).map_err(failed)?;
    let transform = stage.join(format!("{}.mst", language.name));
    db.write_transform(&reference, &transform).map_err(failed)?;
    Ok(transform)
}
