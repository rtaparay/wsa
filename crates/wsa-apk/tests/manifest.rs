// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The binary-XML manifest parser and the resources.arsc string lookup.

mod common;

use common::{
    ATTR_LABEL, ATTR_VERSION_CODE, ATTR_VERSION_CODE_MAJOR, Axml, Label, Lcg, Node, ResVal, Val, arsc, attr, manifest,
};
use wsa_apk::{Error, parse_manifest, resource_string};

#[test]
fn utf16_manifest() {
    let info = parse_manifest(&manifest("com.example.app").encode()).unwrap();
    assert_eq!(info.package, "com.example.app");
    assert_eq!(info.split, "");
    assert_eq!(info.version_code, 42);
    assert_eq!(info.version_name, "1.2.3");
    assert_eq!(info.label, "My App");
    assert_eq!(info.label_resource, 0);
    assert_eq!(info.min_sdk, Some(24));
    assert_eq!(info.target_sdk, Some(35));
}

#[test]
fn utf8_manifest_with_split_and_label_resource() {
    let mut m = manifest("com.example.app").split("config.x86_64");
    m.utf8 = true;
    m.label = Label::Resource(0x7f01_0000);
    let info = parse_manifest(&m.encode()).unwrap();
    assert_eq!(info.split, "config.x86_64");
    assert_eq!(info.label, "");
    assert_eq!(info.label_resource, 0x7f01_0000);
}

#[test]
fn non_ascii_label() {
    let m = manifest("pl.app").label(Label::Text("Zażółć gęślą".into()));
    assert_eq!(parse_manifest(&m.encode()).unwrap().label, "Zażółć gęślą");
}

#[test]
fn version_code_major() {
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start(
                "manifest".into(),
                vec![
                    attr("package", 0, Val::Str("a.b".into())),
                    attr("versionCode", ATTR_VERSION_CODE, Val::Int(7)),
                    attr("versionCodeMajor", ATTR_VERSION_CODE_MAJOR, Val::Int(2)),
                ],
            ),
            Node::End("manifest".into()),
        ],
    };
    assert_eq!(parse_manifest(&axml.encode()).unwrap().version_code, (2 << 32) | 7);
}

#[test]
fn attributes_by_name_without_resource_ids() {
    // Old or hand-made manifests: versionCode/versionName/label without a resource map entry.
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start(
                "manifest".into(),
                vec![
                    attr("package", 0, Val::Str("x.y".into())),
                    attr("versionCode", 0, Val::Int(9)),
                    attr("versionName", 0, Val::Str("9.0".into())),
                ],
            ),
            Node::Start("application".into(), vec![attr("label", 0, Val::Str("Named".into()))]),
            Node::End("application".into()),
            Node::End("manifest".into()),
        ],
    };
    let info = parse_manifest(&axml.encode()).unwrap();
    assert_eq!(
        (info.version_code, info.version_name.as_str(), info.label.as_str()),
        (9, "9.0", "Named")
    );
}

#[test]
fn label_only_from_application_at_depth_two() {
    // A label on an activity (depth 3) is not the app's.
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start("manifest".into(), vec![attr("package", 0, Val::Str("x.y".into()))]),
            Node::Start(
                "permission".into(),
                vec![attr("label", ATTR_LABEL, Val::Str("Not it".into()))],
            ),
            Node::End("permission".into()),
            Node::End("manifest".into()),
        ],
    };
    assert_eq!(parse_manifest(&axml.encode()).unwrap().label, "");
}

#[test]
fn not_axml() {
    assert!(matches!(parse_manifest(b""), Err(Error::BadManifest)));
    assert!(matches!(
        parse_manifest(b"<?xml version=\"1.0\"?><manifest/>"),
        Err(Error::BadManifest)
    ));
    let mut bytes = manifest("a.b").encode();
    bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes()); // longer than the data
    assert!(matches!(parse_manifest(&bytes), Err(Error::BadManifest)));
}

#[test]
fn no_package() {
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start(
                "manifest".into(),
                vec![attr("versionCode", ATTR_VERSION_CODE, Val::Int(1))],
            ),
            Node::End("manifest".into()),
        ],
    };
    assert!(matches!(parse_manifest(&axml.encode()), Err(Error::BadManifest)));
    // A root that is not <manifest>.
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start("other".into(), vec![attr("package", 0, Val::Str("a.b".into()))]),
            Node::End("other".into()),
        ],
    };
    assert!(matches!(parse_manifest(&axml.encode()), Err(Error::BadManifest)));
}

#[test]
fn truncated_axml() {
    let bytes = manifest("com.example.app").encode();
    for len in 0..bytes.len() {
        // Never a panic; a cut that keeps the package may still parse.
        if let Ok(info) = parse_manifest(&bytes[..len]) {
            assert_eq!(info.package, "com.example.app");
        }
    }
}

#[test]
fn string_index_out_of_range() {
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start(
                "manifest".into(),
                vec![
                    attr("package", 0, Val::Str("a.b".into())),
                    attr("versionName", 0, Val::RawIndex(9999)),
                ],
            ),
            Node::End("manifest".into()),
        ],
    };
    let info = parse_manifest(&axml.encode()).unwrap();
    assert_eq!(info.version_name, "");
    let axml = Axml {
        utf8: false,
        nodes: vec![
            Node::Start("manifest".into(), vec![attr("package", 0, Val::RawIndex(u32::MAX - 1))]),
            Node::End("manifest".into()),
        ],
    };
    assert!(matches!(parse_manifest(&axml.encode()), Err(Error::BadManifest)));
}

/// Offset of the string pool chunk (right after the 8-byte XML header).
const POOL: usize = 8;

#[test]
fn huge_string_count() {
    let mut bytes = manifest("a.b").encode();
    bytes[POOL + 8..POOL + 12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(parse_manifest(&bytes), Err(Error::BadManifest)));
}

#[test]
fn huge_string_lengths() {
    // Every string claims 0x7FFF_FFFF units (the two-unit length form): all read as empty.
    let mut bytes = manifest("a.b").encode();
    let count = u32::from_le_bytes(bytes[POOL + 8..POOL + 12].try_into().unwrap()) as usize;
    let starts = u32::from_le_bytes(bytes[POOL + 20..POOL + 24].try_into().unwrap()) as usize;
    for i in 0..count {
        let off = POOL + 28 + i * 4;
        let s = POOL + starts + u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        bytes[s..s + 2].copy_from_slice(&0xFFFFu16.to_le_bytes());
    }
    assert!(matches!(parse_manifest(&bytes), Err(Error::BadManifest)));
}

#[test]
fn huge_attribute_count() {
    // The manifest element claims 65535 attributes of 20 bytes, far past its chunk.
    let mut bytes = manifest("a.b").encode();
    let pool_size = u32::from_le_bytes(bytes[POOL + 4..POOL + 8].try_into().unwrap()) as usize;
    let map = POOL + pool_size;
    let map_size = u32::from_le_bytes(bytes[map + 4..map + 8].try_into().unwrap()) as usize;
    let element = map + map_size;
    assert_eq!(u16::from_le_bytes([bytes[element], bytes[element + 1]]), 0x0102);
    bytes[element + 16 + 12..element + 16 + 14].copy_from_slice(&0xFFFFu16.to_le_bytes());
    let start = std::time::Instant::now();
    let _ = parse_manifest(&bytes);
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn random_mutations() {
    let bytes = manifest("com.example.app").label(Label::Resource(0x7f01_0000)).encode();
    let mut rng = Lcg(3);
    for _ in 0..5000 {
        let mut m = bytes.clone();
        for _ in 0..(1 + rng.next() % 6) {
            let at = rng.next() as usize % m.len();
            m[at] = rng.next() as u8;
        }
        let _ = parse_manifest(&m);
    }
}

#[test]
fn resource_string_prefers_default_then_english() {
    let id = 0x7f01_0000;
    let table = arsc(
        &[
            (*b"de", ResVal::Str("Deutsch".into())),
            (*b"en", ResVal::Str("English".into())),
        ],
        &[],
    );
    assert_eq!(resource_string(&table, id), "English");
    let table = arsc(
        &[
            (*b"de", ResVal::Str("Deutsch".into())),
            ([0, 0], ResVal::Str("Default".into())),
            (*b"en", ResVal::Str("English".into())),
        ],
        &[],
    );
    assert_eq!(resource_string(&table, id), "Default");
    let table = arsc(&[(*b"fr", ResVal::Str("Français".into()))], &[]);
    assert_eq!(resource_string(&table, id), "Français");
    // Another package, type or entry.
    assert_eq!(resource_string(&table, 0x7e01_0000), "");
    assert_eq!(resource_string(&table, 0x7f02_0000), "");
    assert_eq!(resource_string(&table, 0x7f01_0005), "");
    assert_eq!(resource_string(b"not a table", id), "");
}

#[test]
fn resource_references() {
    // Entry 0 -> entry 1 -> "Target".
    let table = arsc(
        &[([0, 0], ResVal::Ref(0x7f01_0001))],
        &[(1, ResVal::Str("Target".into()))],
    );
    assert_eq!(resource_string(&table, 0x7f01_0000), "Target");
    // A reference to itself, and a cycle of two.
    let table = arsc(&[([0, 0], ResVal::Ref(0x7f01_0000))], &[]);
    assert_eq!(resource_string(&table, 0x7f01_0000), "");
    let table = arsc(&[([0, 0], ResVal::Ref(0x7f01_0001))], &[(1, ResVal::Ref(0x7f01_0000))]);
    assert_eq!(resource_string(&table, 0x7f01_0000), "");
}

#[test]
fn many_configurations_with_references_stay_bounded() {
    // 300 configurations that each point at entry 1, which itself has 300 configurations pointing
    // back: the C++ walked this exponentially; the lookup here gives up within its budget.
    let configs: Vec<([u8; 2], ResVal)> = (0..300)
        .map(|i| ([b'a' + (i % 26) as u8, b'q'], ResVal::Ref(0x7f01_0001)))
        .collect();
    let more: Vec<(u16, ResVal)> = vec![(1, ResVal::Ref(0x7f01_0000))];
    let table = arsc(&configs, &more);
    let start = std::time::Instant::now();
    assert_eq!(resource_string(&table, 0x7f01_0000), "");
    assert!(start.elapsed().as_secs() < 10);
}

#[test]
fn truncated_and_mutated_arsc() {
    let table = arsc(
        &[
            (*b"en", ResVal::Str("English".into())),
            ([0, 0], ResVal::Ref(0x7f01_0001)),
        ],
        &[(1, ResVal::Str("T".into()))],
    );
    for len in 0..table.len() {
        let _ = resource_string(&table[..len], 0x7f01_0000);
    }
    let mut rng = Lcg(5);
    for _ in 0..3000 {
        let mut m = table.clone();
        for _ in 0..(1 + rng.next() % 4) {
            let at = rng.next() as usize % m.len();
            m[at] = rng.next() as u8;
        }
        let _ = resource_string(&m, 0x7f01_0000);
    }
}
