// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSA-Rust.exe lng-check [file]` on the built-in English table:
//!
//!   cargo run -p wsa-lang --example lng-check -- resources/language/es.lng
//!
//! Without a file it checks every .lng in resources/language (WSA-Rust.exe checks the language
//! folder next to itself). Same lines and exit code as the C++ command: 1 when a file has unknown
//! ids or broken placeholders. Like the console of WSA-Rust.exe, a redirected stdout on Windows
//! gets CRLF line ends.
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use wsa_lang::{English, LangFile, Report, check, check_exit_code, code_from_path, language_file_code};

fn main() {
    let english = English::builtin();
    let reports: Vec<Report> = match std::env::args_os().nth(1) {
        // A file that cannot be read gives no report (and exit code 0), as in WSA-Rust.exe.
        Some(arg) => {
            let path = PathBuf::from(arg);
            read(&path)
                .map(|f| check(&path.to_string_lossy(), &f, english))
                .into_iter()
                .collect()
        }
        None => {
            let folder = language_folder();
            let mut names: Vec<_> = std::fs::read_dir(&folder)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                        .map(|e| e.file_name())
                        .filter(|name| language_file_code(Path::new(name)).is_some())
                        .collect()
                })
                .unwrap_or_default();
            names.sort_by_cached_key(|n| n.to_string_lossy().to_uppercase()); // NTFS directory order
            names
                .iter()
                .filter_map(|name| {
                    let path = folder.join(name);
                    read(&path).map(|f| check(&path.to_string_lossy(), &f, english))
                })
                .collect()
        }
    };
    let end = if cfg!(windows) && !std::io::stdout().is_terminal() {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = std::io::stdout().lock();
    for report in &reports {
        let _ = write!(out, "{}{end}", report.line());
    }
    let _ = out.flush();
    std::process::exit(check_exit_code(&reports));
}

fn read(path: &Path) -> Option<LangFile> {
    let bytes = std::fs::read(path).ok()?;
    Some(LangFile::parse_bytes(&code_from_path(path), &bytes))
}

fn language_folder() -> PathBuf {
    let relative = Path::new("resources").join("language");
    if relative.is_dir() {
        return relative;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("resources")
        .join("language")
}
