// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The interface language: port of the GUI half of `legacy/src/support/Text.{h,cpp}` (`UseSaved`,
//! `Use`, `Detect`, `Current`, `Automatic`, `Available`, `Get`, `Format`) and `Access::Plain`. The
//! parsing, the fallback to English and the automatic choice are [`wsa_lang`]'s, the files next to
//! the executable and the user's Windows languages [`wsa_win::language`]'s; this module keeps the
//! catalog the windows draw with and saves the choice.
//!
//! The catalog is process-wide: workers render their messages ([`render`]) while the window may
//! switch language, as the C++ guarded its strings with a shared mutex.
use std::fmt::Display;
use std::sync::{Arc, PoisonError, RwLock};
use wsa_core::Message;
use wsa_lang::{Catalog, English, LangFile, LanguageInfo};
use wsa_win::language::{directory, files, locale_aliases, preferred_ui_languages};
use wsa_win::settings::Store;
pub use wsa_win::text::format_duration;

/// The setting: "auto" (or nothing), "en" or the code of a file.
const SETTING: &str = "Language";

struct State {
    catalog: Arc<Catalog<'static>>,
    automatic: bool,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

fn english() -> &'static English<'static> {
    English::builtin()
}

/// The catalog in use (English until a language is chosen).
#[must_use]
pub fn catalog() -> Arc<Catalog<'static>> {
    let guard = STATE.read().unwrap_or_else(PoisonError::into_inner);
    guard.as_ref().map_or_else(
        || Arc::new(Catalog::english_only(english())),
        |s| Arc::clone(&s.catalog),
    )
}

/// `Text::Get`.
#[must_use]
pub fn get(id: u32) -> String {
    catalog().get(id).into_owned()
}

/// `Text::Format` with display arguments.
#[must_use]
pub fn format(id: u32, args: &[&dyn Display]) -> String {
    catalog().format(id, args)
}

/// A message of `wsa-core` in the interface language.
#[must_use]
pub fn render(message: &Message) -> String {
    message.render(&catalog())
}

/// `Text::Current`: the effective code ("en" or a file's code).
#[must_use]
pub fn current() -> String {
    catalog().code().to_owned()
}

/// `Text::Automatic`: following the Windows language.
#[must_use]
pub fn automatic() -> bool {
    STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_none_or(|s| s.automatic)
}

/// `Text::Detect`: the automatic choice among `files` for the user's display languages.
fn detect_in(files: &[LangFile], preferred: &[String]) -> String {
    let tags: Vec<&str> = preferred.iter().map(String::as_str).collect();
    wsa_lang::select_language_with(&tags, files, locale_aliases)
        .map_or_else(|| "en".to_owned(), |f| f.meta.code.clone())
}

/// `Text::Detect` with the files next to the executable (the menu's "Windows language (...)").
#[must_use]
pub fn detect() -> String {
    detect_in(&files(&directory()), &preferred_ui_languages())
}

/// What a requested language comes to: the catalog, whether it follows Windows, and false when its
/// file is not there (the catalog is English then).
fn choose(requested: &str, files: Vec<LangFile>, preferred: &[String]) -> (Catalog<'static>, bool, bool) {
    let requested = requested.to_lowercase();
    let automatic = requested.is_empty() || requested == "auto";
    let code = if automatic {
        detect_in(&files, preferred)
    } else {
        requested
    };
    let file = files.into_iter().find(|f| f.meta.code == code);
    match file {
        Some(file) if code != "en" => (Catalog::new(english(), file), automatic, true),
        _ => (Catalog::english_only(english()), automatic, code == "en"),
    }
}

/// [`use_language`] over given files, languages and settings (tests).
fn use_in(code: &str, files: Vec<LangFile>, preferred: &[String], save: Option<&Store>) -> bool {
    let (catalog, automatic, ok) = choose(code, files, preferred);
    if let Some(store) = save
        && ok
    {
        let _ = store.write(SETTING, if automatic { "auto" } else { catalog.code() });
    }
    *STATE.write().unwrap_or_else(PoisonError::into_inner) = Some(State {
        catalog: Arc::new(catalog),
        automatic,
    });
    ok
}

/// `Text::Use`: switches to `code` ("en", a file code or "auto"), optionally remembering it. False
/// (and English) when the language is not available.
pub fn use_language(code: &str, save: bool) -> bool {
    let store = Store::user();
    use_in(
        code,
        files(&directory()),
        &preferred_ui_languages(),
        save.then_some(&store),
    )
}

/// `Text::UseSaved`: the saved choice; a saved language that has gone falls back to the Windows one.
pub fn use_saved() {
    if !use_language(&Store::user().read(SETTING, "auto"), false) {
        use_language("auto", false);
    }
}

/// `Text::Available`: English first, then the files sorted by name.
#[must_use]
pub fn available() -> Vec<LanguageInfo> {
    wsa_lang::available(&files(&directory()), english())
}

/// `ErrorText`: an error of Windows in the interface language.
#[must_use]
pub fn error(error: &wsa_win::Error) -> String {
    wsa_win::error::error_text_in(&catalog(), error.context(), error.code())
}

/// `Access::Plain`: a control or menu label without its '&' marks ("&&" stays one '&').
#[must_use]
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_drops_mnemonics() {
        assert_eq!(plain("&File"), "File");
        assert_eq!(plain("Save && quit"), "Save & quit");
        assert_eq!(plain("Pomo&c"), "Pomoc");
        assert_eq!(plain("trailing&"), "trailing");
    }

    #[test]
    fn detection_follows_the_preferred_order() {
        let pl = LangFile::parse_with_code("pl", "#name=Polski\n#locale=pl\n100=x\n");
        let de = LangFile::parse_with_code("deu", "#name=Deutsch\n100=y\n");
        let files = vec![pl, de];
        assert_eq!(detect_in(&files, &["pl-PL".into()]), "pl");
        assert_eq!(detect_in(&files, &["en-US".into(), "pl-PL".into()]), "en");
        assert_eq!(detect_in(&files, &["fr-FR".into()]), "en");
        assert_eq!(detect_in(&[], &[]), "en");
    }

    /// One test: the catalog is the process's, and tests run in parallel.
    #[test]
    fn switching_and_saving() {
        let store = Store::new(wsa_win::handle::RegRoot::CurrentUser, r"Software\KVC\WSA-Test-gui-text");
        let translations = || files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/language"));
        let spanish = ["es-PE".to_owned()];
        assert!(use_in("pl", translations(), &spanish, Some(&store)));
        assert_eq!((current().as_str(), automatic()), ("pl", false));
        assert_eq!(store.read(SETTING, ""), "pl");
        assert_ne!(get(wsa_lang::ids::IDS_CANCEL), "Cancel");
        // Not there: English, and the setting stays.
        assert!(!use_in("xx", translations(), &spanish, Some(&store)));
        assert_eq!(
            (current().as_str(), get(wsa_lang::ids::IDS_CANCEL).as_str()),
            ("en", "Cancel")
        );
        assert!(!use_in(r"..\pl", translations(), &spanish, Some(&store)));
        assert_eq!(store.read(SETTING, ""), "pl");
        assert!(use_in("AUTO", translations(), &spanish, Some(&store)));
        assert_eq!((current().as_str(), automatic()), ("es", true));
        assert_eq!(store.read(SETTING, ""), "auto");
        assert!(use_in("en", translations(), &spanish, None));
        store.remove_key();
    }

    #[test]
    fn english_by_default() {
        assert_eq!(render(&Message::Plain("x".into())), "x");
    }
}
