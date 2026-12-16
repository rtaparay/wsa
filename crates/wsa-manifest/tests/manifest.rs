// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Manifest parsing and validation against manifests laid out as `package-release.sh` writes them.

use serde_json::{Value as J, json};
use wsa_manifest::{
    ComponentKind, ManifestError, MemberType, ParseOptions, Sha256Digest, parse, parse_with, resolve_url,
};

const X64: &str = include_str!("fixtures/manifest-x64.json");
const ARM64: &str = include_str!("fixtures/manifest-arm64.json");
const URL: &str = "https://github.com/rtaparay/wsa/releases/download/components/manifest.json";
const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn x64() -> ParseOptions {
    ParseOptions {
        source_url: URL.into(),
        arch: "x64".into(),
    }
}

fn fixture() -> J {
    serde_json::from_str(X64).unwrap()
}

fn parse_json(v: &J) -> Result<wsa_manifest::Manifest, ManifestError> {
    parse_with(serde_json::to_string_pretty(v).unwrap().as_bytes(), &x64())
}

fn with_component(edit: impl FnOnce(&mut serde_json::Map<String, J>)) -> Result<wsa_manifest::Manifest, ManifestError> {
    let mut v = fixture();
    edit(v["components"][0].as_object_mut().unwrap());
    parse_json(&v)
}

#[test]
fn x64_release_as_packaged() {
    let m = parse_with(X64.as_bytes(), &x64()).unwrap();
    assert_eq!(m.name, "WSA-Rust");
    assert_eq!(m.version, "15.0.20261212.3");
    assert_eq!(m.android, "Android 15");
    assert_eq!(m.variant, "Google Play");
    assert_eq!(m.arch, "x64");
    assert_eq!(m.min_windows_build, 22000);
    assert_eq!(m.source, URL);
    assert_eq!(m.raw, X64.as_bytes());
    assert!(!m.official);
    assert!(m.app.is_none());
    let ksu = m.kernelsu.as_ref().unwrap();
    assert_eq!((ksu.tag.as_str(), ksu.version), ("v3.4.2", 33355));

    let ids: Vec<_> = m.components.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "system",
            "system_ext",
            "product",
            "vendor",
            "kernel",
            "initrd",
            "windows",
            "metadata",
            "userdata",
            "wsapatch"
        ]
    );
    let system = m.find("system").unwrap();
    assert_eq!(system.kind, ComponentKind::Disk);
    assert_eq!(system.target, "system.vhdx");
    assert_eq!(
        system.url,
        "https://github.com/rtaparay/wsa/releases/download/components/system.vhdx.zst"
    );
    assert_eq!(system.packed_size, 431_234_567);
    assert_eq!(system.size, 1_085_665_280);
    assert!(system.sha256.is_some());
    assert!(!system.optional);
    assert_eq!(system.version, "15.0.20261212.3");

    let windows = m.find("windows").unwrap();
    assert_eq!(windows.kind, ComponentKind::Archive);
    assert_eq!(windows.target, ".");
    assert!(windows.sha256.is_none());
    let kernel = m.find("kernel").unwrap();
    assert_eq!(
        (kernel.kind, kernel.target.as_str()),
        (ComponentKind::File, "Tools/kernel")
    );
    assert!(m.find("wsapatch").unwrap().optional);
    assert!(m.find("nothing").is_none());
}

#[test]
fn arm64_release_with_absolute_urls() {
    let opts = ParseOptions {
        source_url: "https://kvc.pl/android-arm64/manifest.json".into(),
        arch: "arm64".into(),
    };
    let m = parse_with(ARM64.as_bytes(), &opts).unwrap();
    assert_eq!(m.arch, "arm64");
    assert!(m.kernelsu.is_none());
    assert_eq!(m.components.len(), 9);
    // Absolute URLs (--base-url) are kept as they are.
    assert_eq!(
        m.components[0].url,
        "https://github.com/rtaparay/wsa/releases/download/components/system.vhdx.zst"
    );
    // ...and an x64 build refuses it.
    let e = parse_with(ARM64.as_bytes(), &x64()).unwrap_err();
    assert_eq!(
        e,
        ManifestError::OtherArch {
            version: "15.0.20261212.3".into(),
            arch: "arm64".into(),
            expected: "x64".into()
        }
    );
    assert!(e.to_string().contains("is built for arm64, this WSA-Rust for x64"));
    // Case does not matter.
    let mut v: J = serde_json::from_str(ARM64).unwrap();
    v["arch"] = json!("ARM64");
    assert!(parse_with(v.to_string().as_bytes(), &opts).is_ok());
}

#[test]
fn x64_manifest_refused_by_arm64_build() {
    let opts = ParseOptions {
        arch: "arm64".into(),
        ..ParseOptions::default()
    };
    assert!(matches!(
        parse_with(X64.as_bytes(), &opts),
        Err(ManifestError::OtherArch { .. })
    ));
}

#[test]
fn default_parse_uses_the_host_arch_and_keeps_urls_relative() {
    let text = X64.replace(
        "\"variant\": \"Google Play\",",
        &format!(
            "\"variant\": \"Google Play\", \"arch\": \"{}\",",
            wsa_manifest::HOST_ARCH
        ),
    );
    let m = parse(text.as_bytes()).unwrap();
    assert_eq!(m.source, "");
    assert_eq!(m.components[0].url, "system.vhdx.zst");
}

#[test]
fn bom_and_crlf_are_accepted() {
    let text = format!("\u{FEFF}{}", X64.replace('\n', "\r\n"));
    assert!(parse_with(text.as_bytes(), &x64()).is_ok());
}

#[test]
fn defaults() {
    let text = format!(
        r#"{{"format": 1, "version": "1.2", "components": [
            {{"id": "a", "kind": "file", "target": "a.bin", "url": "a.zst", "packedSize": 0, "packedSha256": "{HEX_A}"}}]}}"#
    );
    let m = parse_with(text.as_bytes(), &x64()).unwrap();
    assert_eq!(m.name, "WSA-Rust");
    assert_eq!(
        (m.android.as_str(), m.variant.as_str(), m.arch.as_str()),
        ("", "", "x64")
    );
    assert_eq!(m.min_windows_build, 0);
    let c = &m.components[0];
    assert_eq!((c.size, c.optional, c.version.as_str()), (0, false, "1.2"));
    assert_eq!(c.packed_size, 0);
    assert!(c.sha256.is_none());
}

#[test]
fn wrong_types_read_as_defaults() {
    let m = with_component(|c| {
        c.insert("size".into(), json!("12"));
        c.insert("optional".into(), json!(1));
        c.insert("version".into(), json!(7));
        c.insert("sha256".into(), json!(5));
    })
    .unwrap();
    let c = &m.components[0];
    assert_eq!((c.size, c.optional, c.version.as_str()), (0, false, "15.0.20261212.3"));
    assert!(c.sha256.is_none());
    let mut v = fixture();
    v["name"] = json!(3);
    v["minWindowsBuild"] = json!(-1);
    let m = parse_json(&v).unwrap();
    assert_eq!((m.name.as_str(), m.min_windows_build), ("WSA-Rust", 0));
    v["minWindowsBuild"] = json!(u64::MAX);
    assert_eq!(parse_json(&v).unwrap().min_windows_build, u32::MAX);
}

#[test]
fn upper_case_digests_are_accepted() {
    let m = with_component(|c| {
        c.insert("packedSha256".into(), json!(HEX_A.to_uppercase()));
        c.insert("sha256".into(), json!(HEX_A.to_uppercase()));
    })
    .unwrap();
    assert_eq!(m.components[0].packed_sha256.to_hex(), HEX_A);
    assert_eq!(m.components[0].sha256, Some(Sha256Digest::from_hex(HEX_A).unwrap()));
}

#[test]
fn rejects_what_is_not_a_manifest() {
    assert!(matches!(parse_with(b"", &x64()), Err(ManifestError::Json(_))));
    assert!(matches!(parse_with(b"{", &x64()), Err(ManifestError::Json(_))));
    assert!(matches!(parse_with(b"[]", &x64()), Err(ManifestError::NotAnObject)));
    assert!(matches!(parse_with(b"\"x\"", &x64()), Err(ManifestError::NotAnObject)));
    // Duplicate members: two readers must not see two manifests in the same signed bytes.
    let dup = X64.replacen("\"format\": 1,", "\"format\": 1, \"version\": \"0.0.1\",", 1);
    assert!(matches!(
        parse_with(dup.as_bytes(), &x64()),
        Err(ManifestError::Json(_))
    ));
}

#[test]
fn rejects_bad_format() {
    for format in [json!(2), json!(0), json!("1"), json!(1.0), json!(-1), J::Null] {
        let mut v = fixture();
        v["format"] = format.clone();
        assert_eq!(parse_json(&v).unwrap_err(), ManifestError::Format, "{format}");
    }
    let mut v = fixture();
    v.as_object_mut().unwrap().remove("format");
    assert_eq!(parse_json(&v).unwrap_err(), ManifestError::Format);
    assert_eq!(ManifestError::Format.to_string(), "The release needs a newer WSA-Rust.");
}

#[test]
fn rejects_missing_version() {
    for version in [None, Some(json!(15)), Some(J::Null)] {
        let mut v = fixture();
        match version {
            Some(x) => v["version"] = x,
            None => drop(v.as_object_mut().unwrap().remove("version")),
        }
        assert_eq!(
            parse_json(&v).unwrap_err(),
            ManifestError::Missing {
                key: "version",
                ty: MemberType::Text
            }
        );
    }
}

#[test]
fn rejects_missing_component_fields_in_cpp_order() {
    for key in ["id", "kind", "target", "url", "packedSha256"] {
        let e = with_component(|c| drop(c.remove(key))).unwrap_err();
        assert_eq!(
            e,
            ManifestError::Missing {
                key,
                ty: MemberType::Text
            }
        );
        let e = with_component(|c| drop(c.insert(key.into(), json!(1)))).unwrap_err();
        assert!(
            matches!(
                e,
                ManifestError::Missing {
                    ty: MemberType::Text,
                    ..
                }
            ),
            "{key}: {e}"
        );
    }
    // The first missing one is named.
    let e = with_component(|c| {
        c.remove("url");
        c.remove("kind");
    })
    .unwrap_err();
    assert_eq!(
        e,
        ManifestError::Missing {
            key: "kind",
            ty: MemberType::Text
        }
    );
    assert_eq!(
        e.to_string(),
        "The release manifest is not valid: \"kind\" (text) is missing"
    );
    // A component that is not an object misses its id.
    let mut v = fixture();
    v["components"][0] = json!("system");
    assert_eq!(
        parse_json(&v).unwrap_err(),
        ManifestError::Missing {
            key: "id",
            ty: MemberType::Text
        }
    );
}

#[test]
fn rejects_bad_packed_size() {
    for size in [
        None,
        Some(json!(-1)),
        Some(json!(1.5)),
        Some(json!("10")),
        Some(json!(1e30)),
    ] {
        let e = with_component(|c| match size {
            Some(s) => drop(c.insert("packedSize".into(), s)),
            None => drop(c.remove("packedSize")),
        })
        .unwrap_err();
        assert_eq!(
            e,
            ManifestError::Missing {
                key: "packedSize",
                ty: MemberType::Number
            }
        );
    }
    // Larger than u64: as absent.
    let text = X64.replacen("\"packedSize\": 431234567", "\"packedSize\": 18446744073709551616", 1);
    assert_eq!(
        parse_with(text.as_bytes(), &x64()).unwrap_err(),
        ManifestError::Missing {
            key: "packedSize",
            ty: MemberType::Number
        }
    );
    let text = X64.replacen("\"packedSize\": 431234567", "\"packedSize\": 18446744073709551615", 1);
    assert_eq!(
        parse_with(text.as_bytes(), &x64()).unwrap().components[0].packed_size,
        u64::MAX
    );
}

#[test]
fn huge_or_odd_unpacked_size_reads_as_unknown() {
    let text = X64.replacen("\"size\": 1085665280", "\"size\": 99999999999999999999999", 1);
    assert_eq!(parse_with(text.as_bytes(), &x64()).unwrap().components[0].size, 0);
    let text = X64.replacen("\"size\": 1085665280", "\"size\": -5", 1);
    assert_eq!(parse_with(text.as_bytes(), &x64()).unwrap().components[0].size, 0);
}

#[test]
fn rejects_bad_kind() {
    for kind in ["DISK", "tar", "", "dir"] {
        let e = with_component(|c| drop(c.insert("kind".into(), json!(kind)))).unwrap_err();
        assert_eq!(
            e,
            ManifestError::UnknownKind {
                kind: kind.into(),
                id: "system".into()
            }
        );
    }
}

#[test]
fn rejects_bad_digests() {
    for sha in [
        "",
        "abc",
        &HEX_A[..63],
        &format!("{HEX_A}a"),
        &HEX_A.replacen('a', "g", 1),
        &HEX_A.replacen('a', " ", 1),
    ] {
        let e = with_component(|c| drop(c.insert("packedSha256".into(), json!(sha)))).unwrap_err();
        assert_eq!(e, ManifestError::BadPackedSha256 { id: "system".into() }, "{sha:?}");
    }
    for sha in ["abc", &HEX_A[..63], &HEX_A.replacen('a', "z", 1)] {
        let e = with_component(|c| drop(c.insert("sha256".into(), json!(sha)))).unwrap_err();
        assert_eq!(e, ManifestError::BadSha256 { id: "system".into() }, "{sha:?}");
    }
    // An empty sha256 is no sha256.
    assert!(
        with_component(|c| drop(c.insert("sha256".into(), json!(""))))
            .unwrap()
            .components[0]
            .sha256
            .is_none()
    );
}

#[test]
fn rejects_unsafe_targets() {
    for target in [
        "",
        ".",
        "..",
        "../system.vhdx",
        "Tools/../../x",
        "/system.vhdx",
        "\\system.vhdx",
        "C:\\Windows\\x",
        "C:x",
        "\\\\?\\C:\\x",
        "\\\\server\\share\\x",
        "Tools//kernel",
        "Tools/",
        "./kernel",
        "CON",
        "nul.txt",
        "Tools/COM1",
        "lpt9.log",
        "x*",
        "x?",
        "x|y",
        "x<y",
        "x>y",
        "x\"y",
        "kernel.",
        "kernel ",
        "file:stream",
    ] {
        let e = with_component(|c| drop(c.insert("target".into(), json!(target)))).unwrap_err();
        assert_eq!(e, ManifestError::UnsafeTarget(target.into()), "{target:?}");
    }
    // "." only for an archive.
    let ok = with_component(|c| {
        c.insert("kind".into(), json!("archive"));
        c.insert("target".into(), json!("."));
    });
    assert!(ok.is_ok());
    let e = with_component(|c| {
        c.insert("kind".into(), json!("archive"));
        c.insert("target".into(), json!(".."));
    });
    assert_eq!(e.unwrap_err(), ManifestError::UnsafeTarget("..".into()));
    // An archive into a subfolder.
    let ok = with_component(|c| {
        c.insert("kind".into(), json!("archive"));
        c.insert("target".into(), json!("WsaClient\\extra"));
    });
    assert!(ok.is_ok());
}

#[test]
fn rejects_duplicate_and_missing_components() {
    let mut v = fixture();
    let first = v["components"][0].clone();
    v["components"].as_array_mut().unwrap().push(first);
    assert_eq!(
        parse_json(&v).unwrap_err(),
        ManifestError::DuplicateComponent("system".into())
    );
    for components in [json!([]), json!({}), json!("system"), J::Null] {
        let mut v = fixture();
        v["components"] = components;
        assert_eq!(parse_json(&v).unwrap_err(), ManifestError::NoComponents);
    }
    let mut v = fixture();
    v.as_object_mut().unwrap().remove("components");
    assert_eq!(parse_json(&v).unwrap_err(), ManifestError::NoComponents);
}

#[test]
fn app_entry() {
    let mut v = fixture();
    v["app"] = json!({"version": "0.4.3", "url": "WSA-Rust.msi", "size": 1568768, "sha256": HEX_A.to_uppercase(), "minimum": "0.4.0"});
    let m = parse_json(&v).unwrap();
    let app = m.app.unwrap();
    assert_eq!(app.version, "0.4.3");
    assert_eq!(
        app.url,
        "https://github.com/rtaparay/wsa/releases/download/components/WSA-Rust.msi"
    );
    assert_eq!(app.size, 1_568_768);
    assert_eq!(app.sha256.to_hex(), HEX_A);
    assert_eq!(app.minimum.as_deref(), Some("0.4.0"));

    v["app"]["minimum"] = json!("");
    assert_eq!(parse_json(&v).unwrap().app.unwrap().minimum, None);

    // Incomplete entries are left out; the release stays usable.
    for (key, bad) in [
        ("version", json!("")),
        ("version", json!(1)),
        ("url", json!("")),
        ("size", json!(0)),
        ("size", json!(-1)),
        ("size", json!("1")),
        ("sha256", json!("abc")),
        ("sha256", json!(null)),
    ] {
        let mut w = v.clone();
        w["app"][key] = bad;
        assert!(parse_json(&w).unwrap().app.is_none(), "{key}");
    }
    let mut w = v.clone();
    w["app"] = json!(["0.4.3"]);
    assert!(parse_json(&w).unwrap().app.is_none());
}

#[test]
fn kernelsu_entry() {
    let cases = [
        (json!({"tag": "v3.4.2", "version": 33355}), true),
        (json!({"tag": "v1", "version": 1}), true),
        (json!({"tag": "v", "version": 1}), false),
        (json!({"tag": "3.4.2", "version": 1}), false),
        (json!({"tag": "v3.4-rc1", "version": 1}), false),
        (json!({"tag": "v3/../x", "version": 1}), false),
        (json!({"tag": format!("v{}", "1".repeat(30)), "version": 1}), true),
        (json!({"tag": format!("v{}", "1".repeat(31)), "version": 1}), false),
        (json!({"tag": "v3.4.2", "version": 0}), false),
        (json!({"tag": "v3.4.2", "version": 4294967296u64}), false),
        (json!({"tag": "v3.4.2", "version": 4294967295u64}), true),
        (json!({"tag": "v3.4.2"}), false),
        (json!("v3.4.2 33355"), false),
    ];
    for (ksu, ok) in cases {
        let mut v = fixture();
        v["kernelsu"] = ksu.clone();
        assert_eq!(parse_json(&v).unwrap().kernelsu.is_some(), ok, "{ksu}");
    }
}

#[test]
fn url_resolution() {
    let base = "https://h.example/a/b/manifest.json?x=1#frag";
    assert_eq!(resolve_url(base, "x.zst"), "https://h.example/a/b/x.zst");
    assert_eq!(resolve_url(base, "/root/x.zst"), "https://h.example/root/x.zst");
    assert_eq!(resolve_url(base, "http://other/x.zst"), "http://other/x.zst");
    assert_eq!(resolve_url(base, "sub/x.zst"), "https://h.example/a/b/sub/x.zst");
    // Quirks kept from the C++: a base without a path loses its host...
    assert_eq!(resolve_url("https://h.example", "/x"), "https:///x");
    assert_eq!(resolve_url("https://h.example", "x"), "https://x");
    assert_eq!(resolve_url("a/b/manifest.json", "x.zst"), "a/b/x.zst");
    assert_eq!(resolve_url("a/b/manifest.json", "/x.zst"), "a/b//x.zst");
    assert_eq!(resolve_url("", "x.zst"), "x.zst");
    // ...and a base without any '/' is used whole.
    assert_eq!(resolve_url("manifest.json", "x"), "manifest.jsonx");
}

#[test]
fn serializes_like_the_manifest() {
    let m = parse_with(X64.as_bytes(), &x64()).unwrap();
    let v: J = serde_json::to_value(&m).unwrap();
    assert_eq!(
        v["components"][0]["packedSha256"],
        fixture()["components"][0]["packedSha256"]
    );
    assert_eq!(v["components"][6]["kind"], "archive");
    assert!(v["components"][6].get("sha256").is_none());
    assert_eq!(v["minWindowsBuild"], 22000);
    assert!(v.get("raw").is_none());
}
