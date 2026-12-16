// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Golden tests of the help (`HelpRows` and `HelpText` of `legacy/src/app/Cli.cpp`).
//!
//! 1. The rows: the C++ table is read from `legacy/src/app/Cli.cpp` at test time (its
//!    `title(...)`, `line(...)`, `heading(...)` and `command(...)` calls, the string literals
//!    concatenated, the `std::format` fields filled with the C++ values) and compared with
//!    [`help_rows`] after exactly the intended differences of the Rust app's identity:
//!    - the product name: every `WSA-Next` reads `WSA-Rust` (also `WSA-Next.exe`, `WSA-Next
//!      Setup`, `WSA-Next.msi` and the folder `LocalCache\WSA-Next data before restore`), and the
//!      local source `http://localhost/wsa-next` reads `http://localhost/wsa-rust`;
//!    - the default install folder of `--dir`: `C:\Program Files\WSA` instead of
//!      `C:\Program Files\WSA-Next`;
//!    - the version in the title.
//!
//!    Any other change on either side fails. `legacy/` is not in the repository: without a local
//!    copy of it these two tests have nothing to compare and return at once.
//! 2. The layout: `tests/golden/help-*.txt` were produced by the C++ `WrapWords`, `Justify` and
//!    `HelpText`, cut out of Cli.cpp unchanged and compiled with MSVC (`cl /std:c++latest`), over
//!    the Rust rows (dumped by the ignored test `dump_rows`). [`help_text_of`] must give the same
//!    bytes at every width and in colour.

use std::path::{Path, PathBuf};
use wsa_cli::help::{HelpKind, HelpRow, help_rows, help_text, help_text_of};
use wsa_cli::{APP_VERSION, Capture, Context, PreviewBackend, run_with};

const RUST_FOLDER: &str = r"C:\Program Files\WSA";
const CPP_FOLDER: &str = r"C:\Program Files\WSA-Next";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The C++ string literals (`L"..."`) in `text`, unescaped, concatenated.
fn literals(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == 'L' && chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => match chars.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(other) => out.push(other),
                        None => {}
                    },
                    _ => out.push(c),
                }
            }
        }
    }
    out
}

/// Splits `args` (the inside of a call) at its top-level commas, string literals respected.
fn split_args(args: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start, mut in_string, mut escaped) = (0i32, 0usize, false, false);
    for (i, c) in args.char_indices() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&args[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&args[start..]);
    parts
}

/// One argument of a row: a literal (or literals), or `std::format(L"...", values...)` with the
/// C++ values of `Config::kAppTitle`, `kAppVersion`, `kExeName` and `Core::DefaultFolder()`.
fn value(arg: &str, cpp_version: &str) -> String {
    let arg = arg.trim();
    let Some(inner) = arg.strip_prefix("std::format(").and_then(|a| a.strip_suffix(')')) else {
        return literals(arg);
    };
    let parts = split_args(inner);
    let mut text = literals(parts[0]);
    for field in &parts[1..] {
        let field = match field.trim() {
            "Config::kAppTitle" => "WSA-Next",
            "Config::kAppVersion" => cpp_version,
            "Config::kExeName" => "WSA-Next.exe",
            "Core::DefaultFolder().wstring()" => CPP_FOLDER,
            other => panic!("unknown format field {other}"),
        };
        text = text.replacen("{}", field, 1);
    }
    text
}

/// `HelpRows()` as the C++ source defines it; `None` without a local `legacy/`.
fn cpp_rows() -> Option<(Vec<HelpRow>, String)> {
    if !repo().join("legacy").is_dir() {
        eprintln!("no legacy/ here: not compared with the C++");
        return None;
    }
    let config = read(&repo().join("legacy/src/support/Config.h"));
    let version = config
        .lines()
        .find(|l| l.contains("kAppVersion[] = L\""))
        .map(literals)
        .expect("kAppVersion in Config.h");
    let source = read(&repo().join("legacy/src/app/Cli.cpp"));
    let start = source
        .find("std::vector<HelpRow> HelpRows() {")
        .expect("HelpRows in Cli.cpp");
    let body_start = start + source[start..].find("return {").expect("return {") + "return {".len();
    let body_end = body_start + source[body_start..].find("\n    };").expect("end of HelpRows");
    let body = &source[body_start..body_end];
    let mut rows = Vec::new();
    for call in split_args(body) {
        let call = call.trim();
        if call.is_empty() {
            continue;
        }
        let open = call.find('(').expect("a call");
        let (name, args) = (&call[..open], &call[open + 1..call.len() - 1]);
        let args = split_args(args);
        let kind = match name {
            "title" => HelpKind::Title,
            "line" => HelpKind::Text,
            "heading" => HelpKind::Heading,
            "command" => HelpKind::Command,
            other => panic!("unknown row kind {other}"),
        };
        let (command, text) = if kind == HelpKind::Command {
            (value(args[0], &version), value(args[1], &version))
        } else {
            (String::new(), value(args[0], &version))
        };
        rows.push(HelpRow { kind, command, text });
    }
    Some((rows, version))
}

/// The intended differences (see the module docs), applied to a C++ row.
fn as_rust(row: &HelpRow, cpp_version: &str) -> HelpRow {
    let change = |s: &str| {
        s.replace(
            &format!("WSA-Next {cpp_version} -"),
            &format!("WSA-Rust {APP_VERSION} -"),
        )
        .replace(CPP_FOLDER, RUST_FOLDER)
        .replace("WSA-Next", "WSA-Rust")
        .replace("localhost/wsa-next", "localhost/wsa-rust")
    };
    HelpRow {
        kind: row.kind,
        command: change(&row.command),
        text: change(&row.text),
    }
}

#[test]
fn rows_match_the_cpp_table_with_the_intended_differences() {
    let Some((cpp, version)) = cpp_rows() else {
        return;
    };
    let rust = help_rows(RUST_FOLDER);
    assert!(cpp.len() > 70, "parsed only {} C++ rows", cpp.len());
    for (i, (c, r)) in cpp.iter().zip(&rust).enumerate() {
        assert_eq!(&as_rust(c, &version), r, "row {i}");
    }
    assert_eq!(cpp.len(), rust.len(), "row count");
}

#[test]
fn only_the_intended_rows_differ_from_the_cpp() {
    let Some((cpp, _)) = cpp_rows() else {
        return;
    };
    let rust = help_rows(RUST_FOLDER);
    let differing: Vec<&str> = cpp
        .iter()
        .zip(&rust)
        .filter(|(c, r)| c != r)
        .map(|(c, _)| {
            if c.command.is_empty() {
                c.text.as_str()
            } else {
                c.command.as_str()
            }
        })
        .collect();
    let expected_prefixes = [
        "WSA-Next ", // title: version and name
        "Usage: WSA-Next.exe",
        "install",
        "uninstall",
        "uninstall --all",
        "apps-in-windows [on|off]",
        "restore <folder> --yes",
        "msi stop-hosts | msi uninstall <SID> [--all]",
        "--source <s>",
        "--dir <folder>",
    ];
    assert_eq!(differing.len(), expected_prefixes.len(), "{differing:#?}");
    for (d, e) in differing.iter().zip(expected_prefixes) {
        assert!(d.starts_with(e), "{d} vs {e}");
    }
}

/// A golden file, LF line ends, with the title's version (0.5.0 when the files were made; the
/// title is never wrapped) replaced by this build's.
fn golden(name: &str) -> String {
    read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name))
        .replace("\r\n", "\n")
        .replacen("WSA-Rust 0.5.0 - ", &format!("WSA-Rust {APP_VERSION} - "), 1)
}

#[test]
fn layout_matches_the_cpp_formatter() {
    let rows = help_rows(RUST_FOLDER);
    for width in [100, 120, 200, 80, 72, 73, 60, 40, 10] {
        assert_eq!(
            help_text_of(&rows, width, false),
            golden(&format!("help-{width}.txt")),
            "width {width}"
        );
    }
    for width in [100, 50] {
        assert_eq!(
            help_text_of(&rows, width, true),
            golden(&format!("help-{width}-color.txt")),
            "colour, width {width}"
        );
    }
}

fn ctx() -> Context {
    Context {
        default_folder: RUST_FOLDER.to_owned(),
        language_folder: PathBuf::from("."),
        physical_memory: || Some(16 << 30),
        com: false,
    }
}

fn run(words: &[&str]) -> (i32, Capture) {
    let mut c = Capture::new();
    let argv: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    let code = run_with(&mut c, &PreviewBackend, &argv, &ctx());
    (code, c)
}

#[test]
fn help_aliases_print_the_100_column_help_when_redirected() {
    let expected = golden("help-100.txt");
    for alias in [
        "help", "--help", "-help", "-h", "-?", "/?", "/h", "/help", "/HELP", "-H",
    ] {
        let (code, c) = run(&[alias, "ignored", "--bogus"]);
        assert_eq!(code, 0, "{alias}");
        assert_eq!(c.out, expected, "{alias}");
        assert!(c.err.is_empty());
    }
    assert_eq!(help_text(100, false, RUST_FOLDER), expected);
}

#[test]
fn console_width_and_colour_are_used() {
    let mut c = Capture::new();
    c.columns = 50;
    c.color = true;
    assert_eq!(run_with(&mut c, &PreviewBackend, &["-h".to_owned()], &ctx()), 0);
    assert_eq!(c.out, golden("help-50-color.txt"));
}

/// Writes the Rust rows for the C++ harness that makes `tests/golden` (see the module docs):
/// `WSA_HELP_ROWS=<file> cargo test -p wsa-cli --test help -- --ignored dump_rows`.
#[test]
#[ignore = "tool: dumps the rows for regenerating the golden files"]
fn dump_rows() {
    let path = std::env::var("WSA_HELP_ROWS").expect("WSA_HELP_ROWS");
    let mut out = String::new();
    for row in help_rows(RUST_FOLDER) {
        let kind = match row.kind {
            HelpKind::Title => 'T',
            HelpKind::Heading => 'H',
            HelpKind::Command => 'C',
            HelpKind::Text => 'X',
        };
        out.push_str(&format!("{kind}\t{}\t{}\n", row.command, row.text));
    }
    std::fs::write(path, out).unwrap();
}
