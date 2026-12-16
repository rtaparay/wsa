// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What must not change in a Setup, and the parts that stand on their own. Nothing here installs, signs
//! with the real key or writes outside a temporary folder.

use super::build::{Variable, classify, dependencies, names_path, own_crates};
use super::languages::{Manufacturer, Texts, for_code_page};
use super::msi::{versions, windows_status::Status};
use super::pe::Pe;
use super::receipt::Json;
use super::setup::{self, Contents, InstalledFile, UPGRADE_CODE, WSA_NEXT_UPGRADE_CODE};
use super::sign::{Keys, run_script, script_command};
use super::wizard::Wizard;
use super::{Platform, guid, languages, pictures, repository, zip};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use wsa_manifest::json;
use wsa_win::msi::{Database, OpenMode};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wsa-xtask-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(data: &[u8]) -> String {
    wsa_manifest::Sha256Digest(Sha256::digest(data).into()).to_hex()
}

// --- What an installed WSA-Rust depends on -------------------------------------------------------------

/// These IDs are in Setups people have installed: a different one would leave files behind or remove
/// files in use on the next update. Values from the package `scripts/build_msi.ps1` made.
#[test]
fn component_ids_are_the_ones_already_installed() {
    let id = |name: &str| guid::of_name(UPGRADE_CODE, name).unwrap();
    assert_eq!(id("file:WSA-Rust.exe"), "{D5BD679D-B4ED-BB5D-96B8-91E50CACB03F}");
    assert_eq!(id("shortcut:startmenu"), "{FBB881B3-00DE-3354-B235-DC04BCB77506}");
    assert_eq!(id("shortcut:desktop"), "{FD15C888-6E04-A952-9C22-F1958FC91B9B}");
    assert_eq!(id("filetypes:android-apps"), "{15449B71-3B5D-C358-B533-A6D24A368822}");
    assert_eq!(id("file:ar.lng"), "{B2AD7340-9F52-9E58-8A4A-1A23B61E6EEE}");
    assert_eq!(id("file:zh-cn.lng"), "{2401D795-8676-6551-BC1A-72723735ADE4}");
    assert_eq!(
        guid::of_name(WSA_NEXT_UPGRADE_CODE, "file:WSA-Next.exe").unwrap(),
        "{3D55B8B1-4EA4-FA5D-B210-3B52A3473A99}"
    );
}

#[test]
fn guids_and_sha1() {
    assert_eq!(guid::text(guid::bytes(UPGRADE_CODE).unwrap()), UPGRADE_CODE);
    assert_eq!(guid::bytes(UPGRADE_CODE).unwrap()[..4], [0x04, 0x62, 0x09, 0x82]);
    assert!(guid::bytes("{1234}").is_err());
    let hex = |message: &[u8]| -> String { guid::sha1(message).iter().map(|b| format!("{b:02x}")).collect() };
    assert_eq!(hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    // The length just fits, and just does not fit, in the last block.
    assert_eq!(hex(&[b'a'; 55]), "c1c8bbdc22796e28c0e15163d20899b65621d65a");
    assert_eq!(hex(&[b'a'; 56]), "c2db330f6083854c99d4b5bfb6e8f29f201be699");
    assert_eq!(hex(&[b'a'; 64]), "0098ba824b5c16427bd7a1122a5a442a25ec644d");
}

/// Windows Installer takes the whole database and every transform, for both processors.
#[test]
fn a_package_holds_its_identity_and_every_language() {
    let folder = Folder::new("package");
    let root = repository().unwrap();
    let texts = Texts::read(&root.join("installer\\msi-strings.json")).unwrap();
    let license = setup::license_rtf("MIT License\r\n\r\nCopyright © a\r\nb {c}\r\n");
    assert!(
        license.ends_with("\\b MIT License\\b0\\par Copyright \\u169? a b \\{c\\}\\par}"),
        "{license}"
    );
    let manufacturer = Manufacturer::new("Wesołowski".to_owned()).unwrap();
    assert_eq!(manufacturer.plain, "Wesolowski");
    let data = folder.file("data", "data");
    let file = |key: &str, directory, name: &str, version: Option<&str>| InstalledFile {
        key: key.to_owned(),
        component: format!("Comp{key}"),
        directory,
        name: name.to_owned(),
        source: data.clone(),
        size: 4,
        version: version.map(str::to_owned),
    };
    let files = [
        file("WsaRustExe", "AppFolder", "WSA-Rust.exe", Some("0.5.0.0")),
        file("Lng_ar", "LanguageFolder", "ar.lng", None),
    ];
    for platform in [Platform::X64, Platform::Arm64] {
        let wizard = Wizard::new(platform, license.clone());
        let msi = folder.0.join("t.msi");
        let contents = Contents {
            platform,
            files: &files,
            product_version: "0.5.0",
            texts: &texts,
            wizard: &wizard,
            manufacturer: &manufacturer,
            icon: &data,
            dialog_picture: &data,
            banner_picture: &data,
            cabinet: &data,
        };
        setup::write(&msi, &contents).unwrap();
        let ids = languages::embed(&msi, &folder.0, &texts, &wizard, &manufacturer).unwrap();
        setup::set_languages(&msi, platform, &ids).unwrap();

        let db = Database::open(&msi, OpenMode::ReadOnly).unwrap();
        let one = |sql: &str| db.rows(sql).unwrap().concat().join("|");
        assert_eq!(
            one("SELECT `Value` FROM `Property` WHERE `Property` = 'UpgradeCode'"),
            UPGRADE_CODE
        );
        assert_eq!(
            one("SELECT `FileName`, `Version`, `Language`, `Sequence` FROM `File` WHERE `File` = 'WsaRustExe'"),
            "WSA-Rust.exe|0.5.0.0|1033|1"
        );
        // Only the x64 package asks for the processor.
        let native = db
            .rows("SELECT `Property` FROM `AppSearch` WHERE `Property` = 'NATIVEARCH'")
            .unwrap();
        assert_eq!(native.len(), usize::from(platform == Platform::X64));
        assert!(ids.starts_with(&[1033, 1025, 3073, 14337, 1029]), "{ids:?}");
        let mut storages = db.rows("SELECT `Name` FROM `_Storages`").unwrap().concat();
        let mut wanted: Vec<String> = ids[1..].iter().map(u32::to_string).collect();
        storages.sort();
        wanted.sort();
        assert_eq!(storages, wanted);
    }
}

#[test]
fn the_insert_statements_follow_the_schema() {
    let (sql, columns) = setup::insert("FeatureComponents").unwrap();
    assert_eq!(columns, 2);
    assert_eq!(
        sql,
        "INSERT INTO `FeatureComponents` (`Feature_`,`Component_`) VALUES (?,?)"
    );
    assert_eq!(setup::insert("Control").unwrap().1, 12);
    assert!(setup::insert("Missing").is_err());
}

#[test]
fn the_summary_names_platform_and_languages() {
    assert_eq!(setup::template(Platform::X64, &[1033, 1045]), "x64;1033,1045");
    assert_eq!(setup::template(Platform::Arm64, &[1033]), "Arm64;1033");
}

/// The pictures GDI+ drew for the script from the same icon.
#[test]
fn the_pictures_are_the_ones_the_script_drew() {
    let icon = fs::read(repository().unwrap().join("resources\\icon.ico")).unwrap();
    assert_eq!(
        digest(&icon),
        "e0ff15853d8d30669b71faed697c0bc585d13c00490bf4ad4c4c7f14e760cb10",
        "a new icon"
    );
    let (dialog, banner) = (pictures::dialog(&icon).unwrap(), pictures::banner(&icon).unwrap());
    assert_eq!(
        digest(&dialog),
        "41386a160a53eb74d1ad32a03c40e9d85d11fbb9cb392aaa1c8863c37c6604f7"
    );
    assert_eq!(
        digest(&banner),
        "99c2a1f8ba231491ec6ad9a895c535ea07458c1ce4ddaa5f36694a65d16fbdc1"
    );
    assert!(pictures::banner(b"\0\0\x01\0\x01\0").is_err());
    assert!(pictures::banner(b"").is_err());
}

#[test]
fn versions_have_three_or_four_numbers() {
    assert_eq!(versions("0.5.0.0").unwrap(), ("0.5.0.0".to_owned(), "0.5.0".to_owned()));
    assert_eq!(versions("1.02.3").unwrap(), ("1.2.3".to_owned(), "1.2.3".to_owned()));
    for bad in ["", "1.2", "1.2.x", "1.2.3.4.5", "1..3"] {
        assert!(versions(bad).is_err(), "{bad}");
    }
}

// --- Translations --------------------------------------------------------------------------------------

#[test]
fn letters_a_code_page_lacks_are_taken_apart_or_refused() {
    let convert = |text: &str, page| for_code_page(text, page, "xx/Key");
    assert_eq!(convert("Zakończ", 1250).unwrap(), "Zakończ");
    // cp1258 has "ă" and the dot below, not the letter with both; and "ê" with a mark after it.
    assert_eq!(convert("đặt", 1258).unwrap(), "đă\u{323}t");
    assert_eq!(convert("tiếng", 1258).unwrap(), "tiê\u{301}ng");
    assert_eq!(convert("a\u{30A}", 1252).unwrap(), "å");
    let refused = convert("x한", 1252).unwrap_err().to_string();
    assert_eq!(refused, "xx/Key: '한' does not exist in code page 1252.");
}

#[test]
fn strings_must_be_complete_and_english_plain() {
    let folder = Folder::new("strings");
    let read = |text: &str| {
        let path = folder.file("strings.json", text);
        Texts::read(&path).map(|t| t.languages.len()).map_err(|e| e.to_string())
    };
    let languages = r#""languages": { "fa": { "lcids": [1065], "codepage": 1256, "replace": { "ی": "ي" } } }"#;
    let good = format!(r#"{{ {languages}, "strings": {{ "en": {{ "A": "a" }}, "fa": {{ "A": "ی" }} }} }}"#);
    assert_eq!(read(&good), Ok(1));
    let texts = Texts::read(&folder.0.join("strings.json")).unwrap();
    assert_eq!(texts.languages[0].text("A").unwrap(), "ي");
    let lacks =
        format!(r#"{{ {languages}, "strings": {{ "en": {{ "A": "a", "B": "b" }}, "fa": {{ "A": "ی", "B": "" }} }} }}"#);
    assert_eq!(read(&lacks), Err("msi-strings.json: fa lacks B.".to_owned()));
    let accent = format!(r#"{{ {languages}, "strings": {{ "en": {{ "A": "é" }}, "fa": {{ "A": "ی" }} }} }}"#);
    assert!(read(&accent).unwrap_err().contains("en/A"));
    assert!(read("{}").is_err());
}

// --- The build -----------------------------------------------------------------------------------------

#[test]
fn the_inner_cargo_sees_no_variable_that_changes_the_result() {
    for name in [
        "CARGO",
        "CARGO_MANIFEST_DIR",
        "CARGO_PKG_NAME",
        "RUSTUP_TOOLCHAIN",
        "cargo_target_dir",
        "OUT_DIR",
    ] {
        assert_eq!(classify(name), Variable::Drop, "{name}");
    }
    for name in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
        "CARGO_PROFILE_RELEASE_LTO",
        "CARGO_BUILD_TARGET",
        "RUSTC_WRAPPER",
        "Rustc",
    ] {
        assert_eq!(classify(name), Variable::Ignore, "{name}");
    }
    for name in [
        "PATH",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "CARGO_HTTP_PROXY",
        "CARGO_NET_OFFLINE",
        "CARGO_TERM_COLOR",
    ] {
        assert_eq!(classify(name), Variable::Keep, "{name}");
    }
}

#[test]
fn only_crates_of_the_repository_the_app_needs_are_inputs() {
    let package = |name: &str, source: &str| {
        format!(
            r#"{{ "id": "{name}", "name": "{name}", "source": {source}, "manifest_path": "C:\\r\\{name}\\Cargo.toml" }}"#
        )
    };
    let dep = |name: &str, kind: &str| format!(r#"{{ "pkg": "{name}", "dep_kinds": [{{ "kind": {kind} }}] }}"#);
    let node = |id: &str, deps: &[String]| format!(r#"{{ "id": "{id}", "deps": [{}] }}"#, deps.join(","));
    let text = format!(
        r#"{{ "packages": [{}], "resolve": {{ "nodes": [{}] }} }}"#,
        [
            package("wsa-platform", "null"),
            package("core", "null"),
            package("tools", "null"),
            package("test-only", "null"),
            package("build-only", "null"),
            package("serde", "\"registry\""),
        ]
        .join(","),
        [
            node(
                "wsa-platform",
                &[
                    dep("core", "null"),
                    dep("test-only", "\"dev\""),
                    dep("build-only", "\"build\"")
                ]
            ),
            node("core", &[dep("serde", "null"), dep("wsa-platform", "\"dev\"")]),
            node("tools", &[]),
            node("test-only", &[]),
            node("build-only", &[]),
            node("serde", &[]),
        ]
        .join(",")
    );
    let folders = own_crates(&json::parse(text.as_bytes()).unwrap()).unwrap();
    let wanted = ["wsa-platform", "core", "build-only"].map(|name| PathBuf::from(format!("C:\\r\\{name}")));
    assert_eq!(folders, wanted);
    assert!(own_crates(&json::parse(b"{}").unwrap()).is_err());
}

#[test]
fn dep_info_lines_keep_spaces_in_names() {
    let line = r"C:\a b\x.exe: C:\r\src\main.rs C:\r\with\ space\a.rs C:\r\b.rs";
    assert_eq!(
        dependencies(line),
        [r"C:\r\src\main.rs", r"C:\r\with space\a.rs", r"C:\r\b.rs"]
    );
    assert!(dependencies(r"C:\x.exe: ").is_empty());
}

#[test]
fn paths_are_found_however_they_are_written() {
    let folder = r"C:\Users\Someone";
    let utf16 = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    for found in [
        b"..c:\\users\\SOMEONE\\x".to_vec(),
        b"C:/Users/Someone/".to_vec(),
        utf16("xC:\\Users\\someone"),
        [b"!".as_slice(), &utf16("c:/users/Someone")].concat(),
    ] {
        assert!(names_path(&found, folder), "{found:?}");
    }
    assert!(!names_path(b"C:\\Users\\Somebody", folder));
    assert!(!names_path(b"", folder));
}

#[test]
fn the_receipt_is_written_as_before() {
    let document = Json::Object(vec![
        ("a", Json::Bool(true)),
        ("b", Json::texts(["C:\\x", "\"\t\u{1}ł"])),
        ("c", Json::List(vec![])),
        ("d", Json::List(vec![Json::Object(vec![("n", Json::Number(7))])])),
    ]);
    let text = "{\r\n  \"a\": true,\r\n  \"b\": [\r\n    \"C:\\\\x\",\r\n    \"\\\"\\t\\u0001ł\"\r\n  ],\r\n  \"c\": [],\r\n  \
                \"d\": [\r\n    {\r\n      \"n\": 7\r\n    }\r\n  ]\r\n}\r\n";
    assert_eq!(document.document(), text);
    assert!(json::parse(text.as_bytes()).is_ok());
}

#[test]
fn executables_are_read_with_care() {
    // A program of Windows: 64-bit, with its version.
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let bytes = fs::read(windows.join("System32\\makecab.exe")).unwrap();
    let pe = Pe::new(&bytes).unwrap();
    let hardening = pe.hardening().unwrap();
    assert!(hardening.aslr && hardening.dep && hardening.control_flow_guard && hardening.no_writable_code);
    assert!(
        hardening.imports.contains(&"Cabinet.dll".to_owned()),
        "{:?}",
        hardening.imports
    );
    assert_eq!(pe.version_text("CompanyName").unwrap(), "Microsoft Corporation");
    assert!(pe.version_text("Nothing").is_err());

    assert!(Pe::new(b"MZ").is_err());
    assert!(Pe::new(&[0; 4096]).is_err());
    // Cut or damaged anywhere: an error, never a panic.
    for cut in (0..bytes.len().min(4096)).step_by(7) {
        let _ = Pe::new(&bytes[..cut]).and_then(|pe| pe.hardening());
        let mut damaged = bytes.clone();
        damaged[cut] ^= 0xFF;
        let _ = Pe::new(&damaged).and_then(|pe| Ok((pe.hardening()?, pe.version_text("FileVersion")?)));
    }
}

// --- The zip and the signatures --------------------------------------------------------------------------

#[test]
fn the_zip_holds_the_files() {
    let folder = Folder::new("zip");
    let long = "text ".repeat(5000);
    let files = [
        ("language/ar.lng".to_owned(), folder.file("ar.lng", &long)),
        ("empty".to_owned(), folder.file("empty", "")),
    ];
    let path = folder.0.join("t.zip");
    zip::write(&path, &files).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.len() < 2000);
    let mut archive = wsa_apk::ZipArchive::from_bytes(&bytes).unwrap();
    let entries = archive.entries().to_vec();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["language/ar.lng", "empty"]);
    assert_eq!(archive.read(&entries[0], 1 << 20).unwrap(), long.as_bytes());
    assert!(archive.read(&entries[1], 1 << 20).unwrap().is_empty());
}

#[test]
fn dos_times() {
    let day = |days: u64, second: u64| zip::dos_fields(days * 86_400 + second);
    let date = |year: u16, month: u16, day: u16| ((year - 1980) << 9) | (month << 5) | day;
    // Days since 1601-01-01.
    assert_eq!(day(155_556, 0), (0, date(2026, 11, 25)));
    assert_eq!(
        day(155_575, 13 * 3600 + 5 * 60 + 59),
        ((13 << 11) | (5 << 5) | 29, date(2026, 12, 14))
    );
    assert_eq!(day(145_790, 0).1, date(2000, 2, 29));
    assert_eq!(day(145_791, 0).1, date(2000, 3, 1));
    assert_eq!(day(0, 0), (0, date(1980, 1, 1)));
}

#[test]
fn signature_statuses() {
    // Signed through a catalog of Windows, not in the file.
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let status = Status::of(&windows.join("System32\\makecab.exe"));
    assert_eq!(status.name(), "NotSigned");
    assert_eq!(Status::from_code(0), Status::Valid);
    assert_eq!(Status::from_code(0x8009_6010), Status::HashMismatch);
    assert_eq!(Status::from_code(0x800B_0109), Status::UnknownError); // the test root is not trusted
}

#[test]
fn the_test_signer_never_gets_the_password_from_here() {
    let folder = Folder::new("keys");
    let missing = Keys::of(&folder.0).unwrap_err().to_string();
    assert!(missing.contains("firma-codigo"), "{missing}");
    folder.file("leaf.pfx", "key");
    folder.file("leaf.pass.dpapi", "SECRET");
    let command = Keys::of(&folder.0)
        .unwrap()
        .signer("pwsh.exe", Path::new("C:\\x '$(y)'.exe"));
    let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let env = format!("{:?}", command.get_envs().collect::<Vec<_>>());
    assert!(!args.concat().contains("SECRET") && !env.contains("SECRET"));
    // The file's name is data: it is in the environment, not in the code.
    assert!(!args.concat().contains("$(y)") && env.contains("$(y)"));
}

/// A stand-in for the signing program: a script that writes down what it was given.
#[test]
fn signing_programs_get_the_package() {
    let args = |command: std::process::Command| -> Vec<String> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    };
    let msi = Path::new("C:\\out\\WSA-Rust.msi");
    let script = args(script_command("pwsh.exe", Path::new("C:\\s\\Sign.PS1"), msi));
    assert_eq!(
        script,
        [
            "pwsh.exe",
            "-NoProfile",
            "-File",
            "C:\\s\\Sign.PS1",
            "-File",
            "C:\\out\\WSA-Rust.msi"
        ]
    );
    let program = args(script_command("pwsh.exe", Path::new("C:\\s\\sign.exe"), msi));
    assert_eq!(program, ["C:\\s\\sign.exe", "C:\\out\\WSA-Rust.msi"]);

    let folder = Folder::new("sign script");
    let file = folder.file("a b.msi", "package");
    let good = folder.file(
        "good.ps1",
        "param([string]$File)\nSet-Content -LiteralPath \"$File.sig\" -Value 'signed'\n",
    );
    run_script(&good, &file).unwrap();
    assert!(folder.0.join("a b.msi.sig").is_file());
    let bad = folder.file("bad.ps1", "param([string]$File)\nexit 3\n");
    assert!(run_script(&bad, &file).is_err());
    let batch = folder.file("sign.cmd", "@copy %1 \"%~1.bat\" >nul\r\n");
    run_script(&batch, &file).unwrap();
    assert!(folder.0.join("a b.msi.bat").is_file());
}
