// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Tests against the real resources and the C++ reference (legacy/).
use std::path::{Path, PathBuf};
use wsa_lang::*;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn real_files() -> Vec<(String, LangFile)> {
    let folder = root().join("resources").join("language");
    let mut names: Vec<_> = std::fs::read_dir(&folder)
        .expect("resources/language")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| language_file_code(Path::new(n)).is_some())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let bytes = std::fs::read(folder.join(&n)).unwrap();
            let file = LangFile::parse_bytes(&code_from_path(Path::new(&n)), &bytes);
            (n, file)
        })
        .collect()
}

/// The `L"..."` literals of a C++ expression, concatenated, with \n \" \\ resolved.
fn cpp_literal(source: &str, start: &str, end: &str) -> String {
    let from = source.find(start).unwrap_or_else(|| panic!("{start} not in source")) + start.len();
    let body = &source[from..from + source[from..].find(end).unwrap()];
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next().unwrap() {
                    'n' => out.push('\n'),
                    other => out.push(other), // \" and \\
                },
                c => out.push(c),
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// English table
// ---------------------------------------------------------------------------------------------

#[test]
fn english_table_has_every_stringtable_entry() {
    let rc = std::fs::read_to_string(root().join("resources/lang/en.rc")).unwrap();
    let mut inside = false;
    let mut entries = 0;
    for line in rc.lines() {
        let line = line.split("//").next().unwrap().trim();
        match line {
            "BEGIN" => inside = true,
            "END" => inside = false,
            _ if inside && line.starts_with("IDS_") => entries += 1,
            _ => {}
        }
    }
    assert!(entries > 600, "en.rc has {entries} entries");
    assert_eq!(English::builtin().len(), entries);
    let header = std::fs::read_to_string(root().join("resources/resource.h")).unwrap();
    let defines = header
        .lines()
        .filter(|l| l.trim_start().starts_with("#define IDS_"))
        .count();
    assert_eq!(defines, entries);
}

#[test]
fn english_ids_and_rc_escapes() {
    assert_eq!(ids::IDS_UNKNOWN, 10002);
    assert_eq!(ids::IDS_OK, 10003);
    let en = English::builtin();
    assert_eq!(en.get(ids::IDS_OK), Some("OK"));
    assert_eq!(en.get(ids::IDS_ERROR_FORMAT), Some("{}: {} (code {})"));
    assert_eq!(en.get(ids::IDS_MI_CHANGE_FOLDER), Some("Change install folder…"));
    // \\ in en.rc is one backslash, \n a line feed.
    assert!(en.get(ids::IDS_LOG_SETTINGS_REMOVED).unwrap().contains("(HKCU\\{})"));
    assert!(
        en.get(ids::IDS_APPS_FOLDER_BAD)
            .unwrap()
            .contains(" without \\ / : * ?")
    );
    assert!(
        en.get(ids::IDS_APK_DETAILS)
            .unwrap()
            .starts_with("Package: {0}\nVersion: {1}\nSize: {2}")
    );
    assert!(en.iter().all(|(_, t)| !t.contains("\\n")));
    assert_eq!(en.text(1), "#1");
    assert_eq!(id_name(ids::IDS_OK), Some("IDS_OK"));
    let ids: Vec<u32> = en.ids().collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
}

// ---------------------------------------------------------------------------------------------
// Real language files
// ---------------------------------------------------------------------------------------------

#[test]
fn every_real_language_file_parses_and_checks_clean() {
    let files = real_files();
    assert_eq!(files.len(), 20);
    let en = English::builtin();
    for (name, file) in &files {
        assert!(file.diagnostics.is_empty(), "{name}: {:?}", file.diagnostics);
        assert!(file.has_name, "{name} has no #name");
        assert!(!file.meta.locales.is_empty(), "{name} has no #locale");
        assert!(
            file.strings.len() >= en.len() - 5,
            "{name}: {} strings",
            file.strings.len()
        );
        let report = check(name, file, en);
        assert!(
            report.unknown.is_empty() && report.placeholders.is_empty(),
            "{}",
            report.line()
        );
    }
}

#[test]
fn real_headers() {
    let files = real_files();
    let meta = |code: &str| {
        files
            .iter()
            .find(|(_, f)| f.code() == code)
            .map(|(_, f)| f.meta.clone())
            .unwrap()
    };
    assert_eq!(meta("pl").name, "Polski");
    assert_eq!(meta("pt").locales, ["pt", "pt-br", "pt-pt"]);
    assert!(meta("zh-cn").locales.contains(&"zh-hans".to_owned()));
    assert!(meta("zh-tw").locales.contains(&"zh-hant".to_owned()));
}

// ---------------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------------

#[test]
fn parse_headers_comments_bom_and_crlf() {
    let text = "\u{feff}#name=Test\r\n#locale=pt_BR, PT ,,\r\n# comment\r\n\r\n10003=Hello\r\n10004=a=b\r\n";
    let f = LangFile::parse_with_code("Xx", text);
    assert_eq!(f.code(), "xx");
    assert_eq!(f.name(), "Test");
    assert_eq!(f.meta.locales, ["pt-br", "pt"]);
    assert_eq!(f.get(10003), Some("Hello"));
    assert_eq!(f.get(10004), Some("a=b"));
    assert_eq!(f.strings[&10003].line, 5);
    assert!(f.diagnostics.is_empty());
}

#[test]
fn parse_without_name_uses_code_and_reports_bad_lines() {
    let text = "#name=\nnoequals\n=x\n1234567890=too long\nIDS_OK=name\n5=first\n5=second\n6=\n";
    let f = LangFile::parse_with_code("de", text);
    assert_eq!(f.name(), "de");
    assert!(!f.has_name);
    assert_eq!(f.get(5), Some("second"));
    assert_eq!(f.get(6), None); // empty = missing
    assert!(f.strings.contains_key(&6));
    use Diagnostic::*;
    use SkipReason::*;
    assert_eq!(
        f.diagnostics,
        [
            Skipped {
                line: 2,
                reason: NoEquals
            },
            Skipped {
                line: 3,
                reason: EmptyKey
            },
            Skipped {
                line: 4,
                reason: KeyTooLong
            },
            Skipped {
                line: 5,
                reason: NotNumeric
            },
            Duplicate {
                line: 7,
                id: 5,
                first: 6
            },
        ]
    );
}

#[test]
fn escapes() {
    assert_eq!(unescape(r"a\nb\rc\td\\e"), "a\nb\rc\td\\e");
    assert_eq!(unescape(r"\q \"), r"\q \"); // unknown escapes and a trailing backslash stay
    assert_eq!(unescape(r"\\n"), r"\n");
    assert_eq!(escape("a\nb\rc\td\\e"), r"a\nb\rc\td\\e");
    for s in ["x\\ny", "\\", "\n\n", "{0}\t{1}", "ünï\\cødé"] {
        assert_eq!(unescape(&escape(s)), s);
    }
    let f = LangFile::parse("1=line\\none\n");
    assert_eq!(f.get(1), Some("line\none"));
}

#[test]
fn file_names() {
    assert_eq!(language_file_code(Path::new("PT-BR.LNG")).as_deref(), Some("pt-br"));
    assert_eq!(language_file_code(Path::new("dir/zh-cn.lng")).as_deref(), Some("zh-cn"));
    assert_eq!(language_file_code(Path::new("en.lng")), None);
    assert_eq!(language_file_code(Path::new("de.txt")), None);
    assert_eq!(language_file_code(Path::new("a b.lng")), None);
    assert_eq!(language_file_code(Path::new("abcdefghijklmnopq.lng")), None);
    assert!(valid_code("sr_latn") && !valid_code("..") && !valid_code(""));
}

// ---------------------------------------------------------------------------------------------
// Placeholders
// ---------------------------------------------------------------------------------------------

#[test]
fn placeholder_rules() {
    // Automatic fields: trailing ones may be left out, none added.
    assert!(compatible_fields("{}: {} (code {})", "{}: {}"));
    assert!(compatible_fields("Language: {}", "Idioma"));
    assert!(!compatible_fields("Language: {}", "{} {}"));
    // Numbered fields may move; {1} is always passed with numbered patterns.
    assert!(compatible_fields("Sending to Android: {0} of {1}", "{1} / {0}"));
    assert!(compatible_fields("the {0}", "{1}: ..."));
    assert!(!compatible_fields("the {0}", "{2}"));
    assert!(!compatible_fields("{0} of {1}", "{0} {1} {2}"));
    // Mixing automatic and numbered fields is malformed, as in std::format.
    assert!(!compatible_fields("{} of {}", "{} {1}"));
    // Malformed translations and new format specs.
    assert!(!compatible_fields("{}", "{"));
    assert!(!compatible_fields("{}", "x } y"));
    assert!(!compatible_fields("{}", "{name}"));
    assert!(!compatible_fields("{}", "{:>5}"));
    assert!(compatible_fields("{:>5}", "{:>5}"));
    assert!(compatible_fields("a", "{{literal}}"));
    // The C++ rule counts values, not their order: numbering automatic fields is accepted.
    assert!(compatible_fields("{} {}", "{1} {0}"));
}

#[test]
fn parse_fields_counts() {
    let f = parse_fields("{0}, {1:x} and {{ }} {12}");
    assert_eq!(
        (f.automatic, f.indexed.clone(), f.specs.clone(), f.valid),
        (0, vec![0, 1, 12], vec![":x".into()], true)
    );
    assert!(!parse_fields("{} {0}").valid);
    assert_eq!(parse_fields("{99999999999}").indexed, [u32::MAX as usize]);
}

#[test]
fn format_substitution() {
    assert_eq!(format_pattern("{} of {}", &[&1, &"two"]).unwrap(), "1 of two");
    assert_eq!(format_pattern("{1} / {0}", &[&"a", &"b"]).unwrap(), "b / a");
    assert_eq!(format_pattern("{{{}}} {:}", &[&"x", &5]).unwrap(), "{x} 5");
    assert_eq!(format_pattern("{1}", &[&"lower", &"Upper", &"extra"]).unwrap(), "Upper");
    assert_eq!(format_pattern("{} {0}", &[&1]), Err(FormatError::MixedIndexing));
    assert_eq!(format_pattern("{0} {}", &[&1]), Err(FormatError::MixedIndexing));
    assert_eq!(format_pattern("{} {}", &[&1]), Err(FormatError::MissingArgument(1)));
    assert_eq!(format_pattern("a } b", &[]), Err(FormatError::UnmatchedClose(2)));
    assert!(matches!(format_pattern("{", &[]), Err(FormatError::Malformed(0))));
    assert!(matches!(
        format_pattern("{01}", &[&1, &2]),
        Err(FormatError::Malformed(0))
    ));
    assert!(matches!(
        format_pattern("{:>5}", &[&1]),
        Err(FormatError::UnsupportedSpec(_))
    ));
}

// ---------------------------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------------------------

#[test]
fn catalog_falls_back_per_string() {
    let en = English::new([(1, "One"), (2, "Two {}"), (3, "{0} and {1}"), (4, "Bad {")]);
    let file = LangFile::parse_with_code("pl", "1=Jeden\n2=Dwa {} {}\n3=\n4=Zły {\n");
    let c = Catalog::new(&en, file);
    assert_eq!(c.code(), "pl");
    assert_eq!(c.get(1), "Jeden");
    assert_eq!(c.get(3), "{0} and {1}"); // empty translation
    assert_eq!(c.get(9), "#9");
    assert_eq!(c.format(2, &[&"x"]), "Two x"); // broken translation -> English
    assert_eq!(c.format(3, &[&"a", &"A"]), "a and A");
    assert_eq!(c.format(4, &[]), "Zły {"); // both broken -> the pattern
    let e = Catalog::english_only(&en);
    assert_eq!((e.code(), e.get(1).as_ref()), ("en", "One"));
}

// ---------------------------------------------------------------------------------------------
// Language choice
// ---------------------------------------------------------------------------------------------

#[test]
fn selection_with_real_files() {
    let files: Vec<LangFileMeta> = real_files().into_iter().map(|(_, f)| f.meta).collect();
    let pick = |preferred: &[&str]| select_language(preferred, &files).map(|f| f.code.as_str());
    assert_eq!(pick(&["pt-PT"]), Some("pt"));
    assert_eq!(pick(&["pt-BR"]), Some("pt"));
    assert_eq!(pick(&["zh-Hant"]), Some("zh-tw"));
    assert_eq!(pick(&["zh-HK"]), Some("zh-tw"));
    assert_eq!(pick(&["zh-Hans-SG"]), Some("zh-cn"));
    assert_eq!(pick(&["zh-SG"]), Some("zh-cn"));
    assert_eq!(pick(&["de-AT"]), Some("de"));
    assert_eq!(pick(&["fa-IR"]), Some("fa"));
    assert_eq!(pick(&["fil-PH"]), None);
    assert_eq!(pick(&["fil-PH", "pl-PL"]), Some("pl"));
    assert_eq!(pick(&["en-GB", "pl-PL"]), None); // English first: English
    assert_eq!(pick(&[]), None);
}

#[test]
fn selection_by_file_name() {
    let meta = |code: &str, locales: &[&str]| LangFileMeta {
        code: code.into(),
        name: code.into(),
        locales: locales.iter().map(|s| s.to_string()).collect(),
    };
    // Declared tags win over file names; the tag is tried before its primary language.
    let files = [meta("pt", &[]), meta("pt-br", &[]), meta("brasil", &["pt-br"])];
    assert_eq!(select_language(&["pt-BR"], &files).unwrap().code, "brasil");
    assert_eq!(select_language(&["pt-PT"], &files).unwrap().code, "pt");
    // ISO 639-2 and the Windows abbreviation.
    let files = [meta("por", &[]), meta("plk", &[])];
    assert_eq!(select_language(&["pt-BR"], &files).unwrap().code, "por");
    assert_eq!(select_language(&["pl-PL"], &files), None);
    let windows = |tag: &str| LocaleAliases {
        iso639_2: Some("pol".into()),
        abbreviation: (tag == "pl-PL").then(|| "PLK".into()),
    };
    assert_eq!(select_language_with(&["pl-PL"], &files, windows).unwrap().code, "plk");
}

#[test]
fn resolving_a_request() {
    let files: Vec<LangFile> = real_files().into_iter().map(|(_, f)| f).collect();
    let r = resolve("auto", &["pt-PT"], &files);
    assert_eq!((r.code.as_str(), r.automatic, r.ok), ("pt", true, true));
    let r = resolve("", &["sw"], &files);
    assert_eq!((r.code.as_str(), r.automatic, r.ok), ("en", true, true));
    let r = resolve("PL", &[], &files);
    assert_eq!((r.code.as_str(), r.automatic, r.ok), ("pl", false, true));
    let r = resolve("xx", &[], &files);
    assert_eq!((r.code.as_str(), r.ok), ("en", false));
    assert!(!resolve("..\\pl", &[], &files).ok);
    assert!(resolve("en", &[], &files).ok);
}

// ---------------------------------------------------------------------------------------------
// lng-check and the language menu
// ---------------------------------------------------------------------------------------------

#[test]
fn check_report() {
    let en = English::new([(1, "One"), (2, "Two {}"), (3, "Three"), (4, "{0} four")]);
    let file = LangFile::parse_with_code("t", "#name=Test\n9=old\n4={1} cztery\n2={} {}\n8=x\n1=Jeden\n");
    let r = check("language\\t.lng", &file, &en);
    assert_eq!(r.missing, [3]);
    assert_eq!(r.unknown, [8, 9]);
    assert_eq!(r.placeholders, [2]);
    assert_eq!(
        (r.language.translated, r.language.total, r.language.coverage()),
        (3, 4, 75)
    );
    assert_eq!(
        r.line(),
        "language\\t.lng (Test): 75% translated, 1 missing, 2 unknown, 1 broken placeholders"
    );
    assert!(r.failed());
    assert_eq!(check_exit_code(std::slice::from_ref(&r)), 1);
    assert_eq!(check_exit_code(&[]), 0);
    let r = check("a.lng", &LangFile::parse_with_code("a", "1=x\n"), &en);
    assert_eq!(r.language.coverage(), 25);
    assert!(!r.failed()); // missing strings alone do not fail
}

#[test]
fn check_line_matches_the_cpp_format_string() {
    let cli = root().join("legacy/src/app/Cli.cpp");
    let Ok(source) = std::fs::read_to_string(cli) else {
        return;
    };
    let command = &source[source
        .find("args.command == L\"lng-check\"")
        .expect("lng-check in Cli.cpp")..];
    let pattern = cpp_literal(command, "con.Line(std::format(", ", r.file");
    let en = English::new([(1, "a"), (2, "b"), (3, "c")]);
    let r = check("x.lng", &LangFile::parse_with_code("x", "#name=Ex\n1=a\n7=z\n"), &en);
    let expected = format_pattern(
        &pattern,
        &[
            &r.file,
            &r.language.name,
            &r.language.coverage(),
            &r.missing.len(),
            &r.unknown.len(),
            &r.placeholders.len(),
        ],
    )
    .unwrap();
    assert_eq!(r.line(), expected);
    assert_eq!(
        r.line(),
        "x.lng (Ex): 33% translated, 2 missing, 1 unknown, 0 broken placeholders"
    );
}

#[test]
fn language_menu() {
    let en = English::new([(1, "a"), (2, "b")]);
    let files = [
        LangFile::parse_with_code("pl", "#name=polski\n1=x\n2=\n"),
        LangFile::parse_with_code("de", "#name=Deutsch\n1=x\n2=y\n3=z\n"),
    ];
    let list = available(&files, &en);
    let names: Vec<&str> = list.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["English", "Deutsch", "polski"]);
    assert_eq!(
        list.iter().map(LanguageInfo::coverage).collect::<Vec<_>>(),
        [100, 100, 50]
    );
    assert_eq!(list[0].locales, ["en"]);
    let menu = available(
        &real_files().into_iter().map(|(_, f)| f).collect::<Vec<_>>(),
        English::builtin(),
    );
    let names: Vec<&str> = menu.iter().take(5).map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["English", "Bahasa Indonesia", "Čeština", "Deutsch", "Español"]);
}

// ---------------------------------------------------------------------------------------------
// lng-export
// ---------------------------------------------------------------------------------------------

#[test]
fn export_header_is_the_cpp_text() {
    let text = root().join("legacy/src/support/Text.cpp");
    let Ok(source) = std::fs::read_to_string(text) else {
        return;
    };
    // The one intended difference: the product is WSA-Rust (2026-12-13), the C++ says WSA-Next.
    let cpp = cpp_literal(&source, "out << Narrow(", ");").replace("WSA-Next", "WSA-Rust");
    assert_eq!(EXPORT_HEADER, cpp);
}

#[test]
fn export_golden() {
    let en = English::new([(10003, "OK"), (10002, "unknown"), (5, "a\\b\nc\td"), (6, "")]);
    let out = export(&en);
    let expected = String::from(EXPORT_HEADER) + "5=a\\\\b\\nc\\td\n10002=unknown\n10003=OK\n";
    assert_eq!(out, expected);
    assert!(out.starts_with("# WSA-Rust language file. Translate the text after '=', keep the numbers"));
    assert!(EXPORT_HEADER.ends_with("#name=English\n#locale=en\n\n"));
    assert_eq!(EXPORT_HEADER.lines().count(), 11);
}

#[test]
fn export_of_builtin_table_round_trips() {
    let en = English::builtin();
    let out = export(en);
    assert!(!out.contains('\r') && !out.starts_with('\u{feff}'));
    let body: Vec<&str> = out[EXPORT_HEADER.len()..].lines().collect();
    assert_eq!(body.len(), en.len());
    assert_eq!(body[0], format!("{}=unknown", ids::IDS_UNKNOWN));
    let file = LangFile::parse_with_code("en-template", &out);
    assert!(file.diagnostics.is_empty());
    assert_eq!(file.name(), "English");
    assert_eq!(file.meta.locales, ["en"]);
    for (id, text) in en.iter() {
        assert_eq!(file.get(id), Some(text));
    }
    let r = check("en.lng", &file, en);
    assert_eq!(
        r.line(),
        "en.lng (English): 100% translated, 0 missing, 0 unknown, 0 broken placeholders"
    );
}
