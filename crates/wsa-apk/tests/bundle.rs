// WSA-Next © 2026 Marek Wesołowski - wesmar
//! APK, APKS/APKM and XAPK files: what goes in, and what `apk-info` prints.

mod common;

use std::io::Cursor;

use common::{Label, ResVal, ZipOptions, arsc, deflated, manifest, stored, zip, zip_with};
use wsa_apk::{Bundle, BundleInfo, Error, HostArch, Limits, ZipDefect, apk_info_text, inspect};

const PKG: &str = "com.example.game";

fn info(bytes: &[u8], arch: HostArch) -> wsa_apk::Result<BundleInfo> {
    inspect(Cursor::new(bytes), arch)
}

fn names(info: &BundleInfo) -> Vec<(&str, Option<&str>, bool)> {
    info.parts
        .iter()
        .map(|p| (p.name.as_str(), p.entry.as_deref(), p.obb))
        .collect()
}

fn split_apk(split: &str, extra: Vec<common::Entry>) -> Vec<u8> {
    manifest(PKG).split(split).apk(extra)
}

fn lib(abi: &str) -> common::Entry {
    deflated(format!("lib/{abi}/libgame.so"), b"\x7fELF".repeat(64))
}

#[test]
fn plain_apk() {
    let apk = manifest(PKG).apk(vec![]);
    let i = info(&apk, HostArch::X86_64).unwrap();
    assert_eq!(i.label, "My App");
    assert_eq!(i.package, PKG);
    assert_eq!(i.version_name, "1.2.3");
    assert_eq!(i.version_code, 42);
    assert_eq!(i.min_sdk, Some(24));
    assert_eq!(i.target_sdk, Some(35));
    assert_eq!(names(&i), [("base.apk", None, false)]);
    assert_eq!(i.parts[0].size, apk.len() as u64);
    assert_eq!(
        (i.apk_count(), i.obb_count(), i.total_bytes()),
        (1, 0, apk.len() as u64)
    );
    assert!(i.native_abis.is_empty());
}

#[test]
fn apk_info_text_matches_the_cli() {
    let apk = manifest(PKG).apk(vec![]);
    let i = info(&apk, HostArch::X86_64).unwrap();
    let expected = format!(
        "Name      My App\nPackage   {PKG}\nVersion   1.2.3 (42)\n  {:<40} {:>12}  (the file)\n",
        "base.apk",
        wsa_apk::format_bytes(apk.len() as u64)
    );
    assert_eq!(apk_info_text(&i), expected);

    let xapk = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("main.obb", vec![0u8; 2 << 20]),
        stored(
            "manifest.json",
            br#"{"split_apks":[{"file":"base.apk"}],"expansions":[{"file":"main.obb","install_path":"Android/obb/x/main.3.x.obb"}]}"#.to_vec(),
        ),
    ]);
    let i = info(&xapk, HostArch::X86_64).unwrap();
    let text = apk_info_text(&i);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[4], format!("  {:<40} {:>12}  main.obb", "main.3.x.obb", "2.0 MB"));
}

#[test]
fn label_from_resources_arsc() {
    let id = 0x7f01_0000;
    let table = arsc(&[(*b"en", ResVal::Str("From Table".into()))], &[]);
    let apk = manifest(PKG)
        .label(Label::Resource(id))
        .apk(vec![stored("resources.arsc", table)]);
    assert_eq!(info(&apk, HostArch::X86_64).unwrap().label, "From Table");
    // A damaged table leaves the package name.
    let apk = manifest(PKG)
        .label(Label::Resource(id))
        .apk(vec![stored("resources.arsc", b"junk".to_vec())]);
    assert_eq!(info(&apk, HostArch::X86_64).unwrap().label, PKG);
}

#[test]
fn label_falls_back_to_package() {
    let apk = manifest(PKG).label(Label::None).apk(vec![]);
    assert_eq!(info(&apk, HostArch::X86_64).unwrap().label, PKG);
    let apk = manifest(PKG).label(Label::Text("@string/app_name".into())).apk(vec![]);
    assert_eq!(info(&apk, HostArch::X86_64).unwrap().label, PKG);
}

fn bundletool_apks() -> Vec<u8> {
    zip(&[
        stored("toc.pb", b"toc".to_vec()),
        stored("splits/base-master.apk", manifest(PKG).apk(vec![])),
        deflated(
            "splits/base-x86_64.apk",
            split_apk("config.x86_64", vec![lib("x86_64")]),
        ),
        stored(
            "splits/base-arm64_v8a.apk",
            split_apk("config.arm64_v8a", vec![lib("arm64-v8a")]),
        ),
        stored(
            "splits/base-armeabi_v7a.apk",
            split_apk("config.armeabi_v7a", vec![lib("armeabi-v7a")]),
        ),
        stored("splits/base-xxhdpi.apk", split_apk("config.xxhdpi", vec![])),
        stored(
            "splits/feature-config.x86_64.apk",
            split_apk("feature.config.x86_64", vec![]),
        ),
        stored("standalones/standalone-x86.apk", manifest(PKG).apk(vec![])),
        stored("universal.apk", manifest(PKG).apk(vec![])),
    ])
}

#[test]
fn apks_from_bundletool_on_x64() {
    let i = info(&bundletool_apks(), HostArch::X86_64).unwrap();
    assert_eq!(
        names(&i),
        [
            ("base.apk", Some("splits/base-master.apk"), false),
            ("split_config.x86_64.apk", Some("splits/base-x86_64.apk"), false),
            ("split_config.xxhdpi.apk", Some("splits/base-xxhdpi.apk"), false),
            (
                "split_feature.config.x86_64.apk",
                Some("splits/feature-config.x86_64.apk"),
                false
            ),
        ]
    );
    assert_eq!(i.native_abis, ["x86_64"]);
}

#[test]
fn apks_from_bundletool_on_arm64() {
    let i = info(&bundletool_apks(), HostArch::Arm64).unwrap();
    assert_eq!(
        names(&i),
        [
            ("base.apk", Some("splits/base-master.apk"), false),
            ("split_config.arm64_v8a.apk", Some("splits/base-arm64_v8a.apk"), false),
            ("split_config.xxhdpi.apk", Some("splits/base-xxhdpi.apk"), false),
        ]
    );
}

#[test]
fn arm_only_splits_on_x64_take_arm64() {
    let apks = zip(&[
        stored("splits/base-master.apk", manifest(PKG).apk(vec![])),
        stored("splits/base-armeabi_v7a.apk", split_apk("config.armeabi_v7a", vec![])),
        stored("splits/base-arm64_v8a.apk", split_apk("config.arm64_v8a", vec![])),
    ]);
    let i = info(&apks, HostArch::X86_64).unwrap();
    assert_eq!(i.parts[1].name, "split_config.arm64_v8a.apk");
    assert_eq!(i.parts.len(), 2);
}

#[test]
fn apks_from_sai_top_level_only() {
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        deflated("split_config.x86.apk", split_apk("config.x86", vec![])),
        stored("split_config.en.APK", split_apk("config.en", vec![])),
        stored("extra/other.apk", manifest("com.other").apk(vec![])),
        stored("icon.png", b"png".to_vec()),
    ]);
    let i = info(&apks, HostArch::X86_64).unwrap();
    assert_eq!(
        names(&i),
        [
            ("base.apk", Some("base.apk"), false),
            ("split_config.x86.apk", Some("split_config.x86.apk"), false),
            ("split_config.en.apk", Some("split_config.en.APK"), false),
        ]
    );
}

#[test]
fn duplicate_splits_go_in_once() {
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("a.apk", split_apk("config.de", vec![])),
        stored("b.apk", split_apk("config.de", vec![])),
    ]);
    assert_eq!(info(&apks, HostArch::X86_64).unwrap().parts.len(), 2);
}

#[test]
fn xapk_with_expansions() {
    let json = r#"{
        "package_name": "com.example.game", "name": "Json Name",
        "split_apks": [{"file": "com.example.game.apk", "id": "base"}, {"file": "config.x86_64.apk"}, {"file": "missing.apk"}],
        "expansions": [
            {"file": "Android/obb/com.example.game/main.7.com.example.game.obb", "install_location": "EXTERNAL_STORAGE",
             "install_path": "Android/obb/com.example.game/main.7.com.example.game.obb"},
            {"file": "patch.obb", "install_path": "Android\\obb\\com.example.game\\patch.7.com.example.game.obb"},
            {"file": "Android/obb/com.example.game/main.7.com.example.game.obb"},
            {"file": "../escape.obb", "install_path": "x/escape.obb"},
            {"file": "dots.obb", "install_path": "x/..."}
        ]
    }"#;
    let xapk = zip(&[
        stored("manifest.json", json.as_bytes().to_vec()),
        stored("icon.png", b"png".to_vec()),
        deflated("com.example.game.apk", manifest(PKG).label(Label::None).apk(vec![])),
        stored("config.x86_64.apk", split_apk("config.x86_64", vec![])),
        stored("config.arm64_v8a.apk", split_apk("config.arm64_v8a", vec![])),
        stored(
            "Android/obb/com.example.game/main.7.com.example.game.obb",
            vec![1u8; 1000],
        ),
        deflated("patch.obb", vec![2u8; 5000]),
        stored("../escape.obb", b"no".to_vec()),
        stored("dots.obb", b"no".to_vec()),
    ]);
    let i = info(&xapk, HostArch::X86_64).unwrap();
    assert_eq!(i.label, "Json Name");
    assert_eq!(
        names(&i),
        [
            ("base.apk", Some("com.example.game.apk"), false),
            ("split_config.x86_64.apk", Some("config.x86_64.apk"), false),
            (
                "main.7.com.example.game.obb",
                Some("Android/obb/com.example.game/main.7.com.example.game.obb"),
                true
            ),
            ("patch.7.com.example.game.obb", Some("patch.obb"), true),
        ]
    );
    assert_eq!((i.apk_count(), i.obb_count()), (2, 2));
    assert_eq!(i.parts[2].size, 1000);
    assert_eq!(i.parts[3].size, 5000);

    // The parts' bytes.
    let mut b = Bundle::open(Cursor::new(xapk.as_slice()), HostArch::X86_64).unwrap();
    let parts = b.info().parts.clone();
    let mut obb = Vec::new();
    assert_eq!(b.copy_part(&parts[3], &mut obb).unwrap(), 5000);
    assert_eq!(obb, vec![2u8; 5000]);
    let mut split = Vec::new();
    b.copy_part(&parts[1], &mut split).unwrap();
    assert_eq!(split, split_apk("config.x86_64", vec![]));
}

#[test]
fn xapk_with_bad_json_falls_back_to_the_apks_it_holds() {
    let xapk = zip(&[
        stored("manifest.json", b"{not json".to_vec()),
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("split_config.x86.apk", split_apk("config.x86", vec![])),
    ]);
    let i = info(&xapk, HostArch::X86_64).unwrap();
    assert_eq!(i.parts.len(), 2);
    assert_eq!(i.label, "My App");
}

#[test]
fn copy_part_of_plain_apk_is_the_file() {
    let apk = manifest(PKG).apk(vec![]);
    let mut b = Bundle::open(Cursor::new(apk.clone()), HostArch::X86_64).unwrap();
    let part = b.info().parts[0].clone();
    let mut out = Vec::new();
    assert_eq!(b.copy_part(&part, &mut out).unwrap(), apk.len() as u64);
    assert_eq!(out, apk);
}

#[test]
fn no_base() {
    let apks = zip(&[stored("splits/x.apk", split_apk("config.x86_64", vec![]))]);
    assert!(matches!(info(&apks, HostArch::X86_64), Err(Error::NoBase)));
    // Neither a manifest nor any APK.
    let other = zip(&[stored("readme.txt", b"hi".to_vec())]);
    assert!(matches!(info(&other, HostArch::X86_64), Err(Error::NoBase)));
}

#[test]
fn split_of_another_app() {
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("intruder.apk", manifest("com.evil").split("config.de").apk(vec![])),
    ]);
    let e = info(&apks, HostArch::X86_64).unwrap_err();
    assert!(matches!(&e, Error::OtherPackage { entry, package } if entry == "intruder.apk" && package == "com.evil"));
    assert_eq!(e.to_string(), "intruder.apk belongs to another app (com.evil).");
}

#[test]
fn inner_apk_errors_name_the_entry() {
    let broken = zip(&[stored("AndroidManifest.xml", b"not axml".to_vec())]);
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("split.apk", broken),
    ]);
    let e = info(&apks, HostArch::X86_64).unwrap_err();
    assert_eq!(
        e.to_string(),
        "split.apk: The app's AndroidManifest.xml cannot be read."
    );
    let no_manifest = zip(&[stored("classes.dex", b"x".to_vec())]);
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("x.apk", no_manifest),
    ]);
    assert_eq!(
        info(&apks, HostArch::X86_64).unwrap_err().to_string(),
        "x.apk: The file holds no Android app (no AndroidManifest.xml)."
    );
    // An inner file that is not a ZIP: the open error, as in the C++ (no entry name).
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("y.apk", b"garbage".to_vec()),
    ]);
    let e = info(&apks, HostArch::X86_64).unwrap_err();
    assert_eq!(e.zip_defect(), Some(ZipDefect::TooSmall));
}

#[test]
fn arm64_needs_arm64_code() {
    // Only x86-64 native code: refused on ARM64, fine on x64.
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored(
            "split_config.x86_64.apk",
            split_apk("config.x86_64", vec![lib("x86_64")]),
        ),
    ]);
    assert!(matches!(info(&apks, HostArch::Arm64), Err(Error::NoArm64)));
    assert!(info(&apks, HostArch::X86_64).is_ok());
    // A plain APK with x86 libraries only.
    let apk = manifest(PKG).apk(vec![lib("x86")]);
    let e = info(&apk, HostArch::Arm64).unwrap_err();
    assert_eq!(
        e.to_string(),
        "This app has no native code for ARM64. Choose a package that includes arm64-v8a."
    );
    // With arm64-v8a libraries, or with no native code at all.
    let apk = manifest(PKG).apk(vec![lib("x86"), lib("arm64-v8a")]);
    assert_eq!(info(&apk, HostArch::Arm64).unwrap().native_abis, ["x86", "arm64-v8a"]);
    assert!(info(&manifest(PKG).apk(vec![]), HostArch::Arm64).is_ok());
    // An ABI split without libraries counts as that ABI's code.
    let apks = zip(&[
        stored("base.apk", manifest(PKG).apk(vec![])),
        stored("split_config.arm64_v8a.apk", split_apk("config.arm64_v8a", vec![])),
    ]);
    assert!(info(&apks, HostArch::Arm64).is_ok());
}

#[test]
fn not_native_libraries_are_ignored() {
    let apk = manifest(PKG).apk(vec![
        stored("lib/x86/readme.txt", b"x".to_vec()),
        stored("lib//libx.so", b"x".to_vec()),
        stored("lib/x86/sub/libx.so", b"x".to_vec()),
        stored("assets/lib/x86/libx.so", b"x".to_vec()),
    ]);
    assert!(info(&apk, HostArch::Arm64).unwrap().native_abis.is_empty());
}

#[test]
fn damaged_files() {
    assert_eq!(
        info(b"", HostArch::X86_64).unwrap_err().zip_defect(),
        Some(ZipDefect::TooSmall)
    );
    let e = info(&[0u8; 64], HostArch::X86_64).unwrap_err();
    assert_eq!(
        e.to_string(),
        "The file is not an Android app or it is damaged (not a readable ZIP archive)."
    );
    let apk = manifest(PKG).apk(vec![]);
    for len in 0..apk.len() {
        let _ = info(&apk[..len], HostArch::X86_64);
    }
}

#[test]
fn nested_zip_bomb() {
    // A deflated inner APK that claims far more than deflate can produce.
    let mut bomb = deflated("bomb.apk", manifest(PKG).apk(vec![]));
    bomb.size_override = Some(900 << 20);
    let apks = zip(&[stored("base.apk", manifest(PKG).apk(vec![])), bomb]);
    assert_eq!(
        info(&apks, HostArch::X86_64).unwrap_err().zip_defect(),
        Some(ZipDefect::CompressionRatio)
    );
}

#[test]
fn unpack_budget() {
    let apks = zip(&[
        deflated("base.apk", manifest(PKG).apk(vec![])),
        deflated("split_config.de.apk", split_apk("config.de", vec![])),
    ]);
    let tight = Limits {
        max_total_inflated: 1000,
        ..Limits::DEFAULT
    };
    let e = Bundle::open_with_limits(Cursor::new(&apks), HostArch::X86_64, tight).unwrap_err();
    // Here the inner APK fits and its manifest crosses the budget.
    assert!(
        matches!(&e, Error::InnerApk { entry, source } if entry == "base.apk" && matches!(**source, Error::BudgetExceeded { .. })),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "base.apk: AndroidManifest.xml is compressed and too large to unpack here."
    );
    assert!(Bundle::open_with_limits(Cursor::new(&apks), HostArch::X86_64, Limits::DEFAULT).is_ok());
}

#[test]
fn manifest_json_too_big() {
    let xapk = zip(&[
        stored("manifest.json", vec![b' '; 100]),
        stored("base.apk", manifest(PKG).apk(vec![])),
    ]);
    let small = Limits {
        max_json: 10,
        ..Limits::DEFAULT
    };
    let e = Bundle::open_with_limits(Cursor::new(&xapk), HostArch::X86_64, small).unwrap_err();
    assert_eq!(
        e.to_string(),
        "manifest.json is compressed and too large to unpack here."
    );
}

#[test]
fn zip64_container() {
    let apks = zip_with(
        &[
            stored("base.apk", manifest(PKG).apk(vec![])),
            stored("split_config.x86.apk", split_apk("config.x86", vec![])),
        ],
        &ZipOptions {
            zip64: true,
            ..ZipOptions::default()
        },
    );
    assert_eq!(info(&apks, HostArch::X86_64).unwrap().parts.len(), 2);
}

#[test]
fn open_path_reads_a_file() {
    let dir = std::env::temp_dir().join(format!("wsa-apk-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("app.apk");
    let apk = manifest(PKG).apk(vec![]);
    std::fs::write(&path, &apk).unwrap();
    let b = Bundle::open_path(&path, HostArch::X86_64).unwrap();
    assert_eq!(b.info().package, PKG);
    drop(b);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(
        Bundle::open_path(dir.join("missing.apk"), HostArch::X86_64),
        Err(Error::Io(_))
    ));
}
