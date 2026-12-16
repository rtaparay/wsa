// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Planning: what to download against the installed state, the `app` entry's `minimum`, and the
//! check of an installed release's files.

use std::collections::HashSet;
use wsa_manifest::{
    FileDigest, InstalledState, Manifest, ParseOptions, PlanOptions, ReleaseState, app_too_old, newer_app, parse_with,
    plan, release_newer_than_installed, release_older_than_installed, verify_components,
};

const X64: &str = include_str!("fixtures/manifest-x64.json");

fn manifest() -> Manifest {
    parse_with(
        X64.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap()
}

/// The state after installing every non-optional component of `m`.
fn installed(m: &Manifest) -> InstalledState {
    let mut state = InstalledState {
        version: m.version.clone(),
        ..InstalledState::default()
    };
    for c in m.components.iter().filter(|c| !c.optional) {
        state.components.insert(c.id.clone(), c.packed_sha256.to_hex());
    }
    state
}

fn all_files(m: &Manifest) -> HashSet<String> {
    let mut files: HashSet<String> = m.components.iter().map(|c| c.target.clone()).collect();
    files.insert("./AppxManifest.xml".into());
    files
}

fn needed<'m>(p: &wsa_manifest::Plan<'m>) -> Vec<&'m str> {
    p.items
        .iter()
        .filter(|i| i.needed)
        .map(|i| i.component.id.as_str())
        .collect()
}

#[test]
fn fresh_install_downloads_everything_but_optional() {
    let m = manifest();
    let p = plan(&m, &InstalledState::default(), &PlanOptions::default(), |_| false);
    assert_eq!(p.items.len(), 9);
    assert!(p.items.iter().all(|i| i.needed));
    assert!(!p.items.iter().any(|i| i.component.id == "wsapatch"));
    let packed: u64 = m.components.iter().filter(|c| !c.optional).map(|c| c.packed_size).sum();
    let size: u64 = m.components.iter().filter(|c| !c.optional).map(|c| c.size).sum();
    assert_eq!((p.download_bytes, p.disk_bytes), (packed, size));
    assert!(!p.older);
    assert!(!p.up_to_date());
}

#[test]
fn unchanged_components_are_skipped() {
    let m = manifest();
    let files = all_files(&m);
    let p = plan(&m, &installed(&m), &PlanOptions::default(), |f| files.contains(f));
    assert!(p.up_to_date());
    assert_eq!((p.download_bytes, p.disk_bytes), (0, 0));
    assert!(p.download_order().is_empty());
}

#[test]
fn changed_component_is_downloaded() {
    let m = manifest();
    let files = all_files(&m);
    let mut state = installed(&m);
    state.components.insert("system".into(), "0".repeat(64));
    let p = plan(&m, &state, &PlanOptions::default(), |f| files.contains(f));
    assert_eq!(needed(&p), ["system"]);
    let system = m.find("system").unwrap();
    assert_eq!((p.download_bytes, p.disk_bytes), (system.packed_size, system.size));
}

#[test]
fn digest_compare_is_textual_like_the_cpp() {
    // The state keeps what the installer wrote (lower case); an upper-case entry is "different".
    let m = manifest();
    let files = all_files(&m);
    let mut state = installed(&m);
    let upper = m.find("kernel").unwrap().packed_sha256.to_hex().to_uppercase();
    state.components.insert("kernel".into(), upper);
    assert_eq!(
        needed(&plan(&m, &state, &PlanOptions::default(), |f| files.contains(f))),
        ["kernel"]
    );
}

#[test]
fn missing_file_is_downloaded_again() {
    let m = manifest();
    let mut files = all_files(&m);
    files.remove("Tools/kernel");
    let p = plan(&m, &installed(&m), &PlanOptions::default(), |f| files.contains(f));
    assert_eq!(needed(&p), ["kernel"]);
}

#[test]
fn windows_part_needs_its_package_manifest() {
    let m = manifest();
    let mut files = all_files(&m);
    files.remove("./AppxManifest.xml");
    let p = plan(&m, &installed(&m), &PlanOptions::default(), |f| files.contains(f));
    assert_eq!(needed(&p), ["windows"]);
}

#[test]
fn other_archives_count_as_present() {
    let text = X64.replace("\"id\": \"windows\"", "\"id\": \"extras\"");
    let m = parse_with(
        text.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap();
    let mut files = all_files(&m);
    files.remove("./AppxManifest.xml");
    let p = plan(&m, &installed(&m), &PlanOptions::default(), |f| files.contains(f));
    assert!(p.up_to_date());
}

#[test]
fn optional_component_only_when_windows_needs_it() {
    let m = manifest();
    let files = all_files(&m);
    let state = installed(&m);
    let p = plan(&m, &state, &PlanOptions { needs_patch: true }, |f| files.contains(f));
    assert_eq!(needed(&p), ["wsapatch"]);
    // Installed already: skipped like any other.
    let mut state = state;
    state
        .components
        .insert("wsapatch".into(), m.find("wsapatch").unwrap().packed_sha256.to_hex());
    assert!(plan(&m, &state, &PlanOptions { needs_patch: true }, |f| files.contains(f)).up_to_date());
    // An optional component other than wsapatch is never planned.
    let text = X64.replace("\"id\": \"wsapatch\"", "\"id\": \"other\"");
    let m = parse_with(
        text.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap();
    let p = plan(
        &m,
        &InstalledState::default(),
        &PlanOptions { needs_patch: true },
        |_| false,
    );
    assert!(!p.items.iter().any(|i| i.component.id == "other"));
}

#[test]
fn older_release() {
    let m = manifest();
    let mut state = installed(&m);
    state.version = "15.0.20261212.4".into();
    assert!(release_older_than_installed(&m, &state));
    assert!(plan(&m, &state, &PlanOptions::default(), |_| true).older);
    assert!(!release_newer_than_installed(&m, &state));
    state.version = "15.0.20261212".into();
    assert!(!release_older_than_installed(&m, &state));
    assert!(release_newer_than_installed(&m, &state));
    // Nothing installed: neither.
    let state = InstalledState::default();
    assert!(!release_older_than_installed(&m, &state));
    assert!(!release_newer_than_installed(&m, &state));
}

#[test]
fn download_order_is_johnsons_rule() {
    let m = manifest();
    let p = plan(&m, &InstalledState::default(), &PlanOptions::default(), |_| false);
    let order: Vec<_> = p.download_order().iter().map(|c| c.id.as_str()).collect();
    // a = packed / 25e6, b = size / 400e6. The nearly empty metadata and userdata disks download
    // faster than they unpack (a <= b): first, by increasing a. The rest last, by decreasing b.
    assert_eq!(
        order,
        [
            "metadata",
            "userdata",
            "product",
            "system",
            "vendor",
            "windows",
            "system_ext",
            "kernel",
            "initrd"
        ]
    );
}

#[test]
fn download_order_puts_quick_downloads_first() {
    // A job that unpacks longer than it downloads (a > b false -> a <= b) goes first.
    let text = r#"{"format": 1, "version": "1", "components": [
        {"id": "big", "kind": "disk", "target": "big.vhdx", "url": "b", "packedSize": 1000000000, "size": 2000000000,
         "packedSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
        {"id": "sparse2", "kind": "disk", "target": "s2.vhdx", "url": "s", "packedSize": 2000, "size": 4000000000,
         "packedSha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
        {"id": "sparse1", "kind": "disk", "target": "s1.vhdx", "url": "s", "packedSize": 1000, "size": 4000000000,
         "packedSha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}]}"#;
    let m = parse_with(
        text.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap();
    let p = plan(&m, &InstalledState::default(), &PlanOptions::default(), |_| false);
    let order: Vec<_> = p.download_order().iter().map(|c| c.id.as_str()).collect();
    assert_eq!(order, ["sparse1", "sparse2", "big"]);
}

fn with_app(minimum: Option<&str>) -> Manifest {
    let app = match minimum {
        Some(min) => format!(
            r#""app": {{"version": "0.5.0", "url": "WSA-Rust.msi", "size": 10, "sha256": "{}", "minimum": "{min}"}},"#,
            "d".repeat(64)
        ),
        None => format!(
            r#""app": {{"version": "0.5.0", "url": "WSA-Rust.msi", "size": 10, "sha256": "{}"}},"#,
            "d".repeat(64)
        ),
    };
    let text = X64.replacen("\"minWindowsBuild\"", &format!("{app}\n  \"minWindowsBuild\""), 1);
    parse_with(
        text.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap()
}

#[test]
fn minimum_app_version() {
    assert!(!app_too_old(&manifest(), "0.0.1")); // no app entry
    assert!(!app_too_old(&with_app(None), "0.0.1")); // no minimum
    let m = with_app(Some("0.4.3"));
    assert!(app_too_old(&m, "0.4.2"));
    assert!(app_too_old(&m, "0.3.99"));
    assert!(!app_too_old(&m, "0.4.3"));
    assert!(!app_too_old(&m, "0.4.3.0"));
    assert!(!app_too_old(&m, "0.10.0"));
    assert!(!app_too_old(&with_app(Some("")), "0.0.1"));
}

#[test]
fn newer_app_needs_an_official_manifest_and_build() {
    let mut m = with_app(None);
    assert!(newer_app(&m, "0.4.3", true).is_none()); // not official
    m.official = true;
    assert_eq!(newer_app(&m, "0.4.3", true).unwrap().version, "0.5.0");
    assert!(newer_app(&m, "0.4.3", false).is_none()); // a build from the sources
    assert!(newer_app(&m, "0.5.0", true).is_none());
    assert!(newer_app(&m, "0.6", true).is_none());
}

#[test]
fn installed_release_check() {
    let m = manifest();
    let digest_of = |target: &str| {
        let c = m.components.iter().find(|c| c.target == target).unwrap();
        FileDigest::Digest(c.sha256.unwrap().to_hex())
    };
    let exists_all = |_: &str| true;
    // wsapatch is optional and listed with its sha256: checked when present...
    assert_eq!(verify_components(&m, exists_all, digest_of), ReleaseState::Official);
    // ...skipped when absent.
    assert_eq!(
        verify_components(&m, |t| t != "WSAPatch.exe", digest_of),
        ReleaseState::Official
    );
    // A changed disk.
    let changed = |t: &str| {
        if t == "vendor.vhdx" {
            FileDigest::Digest("0".repeat(64))
        } else {
            digest_of(t)
        }
    };
    assert_eq!(verify_components(&m, exists_all, changed), ReleaseState::Modified);
    // Unreadable.
    let unreadable = |t: &str| {
        if t == "Tools/kernel" {
            FileDigest::Unreadable
        } else {
            digest_of(t)
        }
    };
    assert_eq!(verify_components(&m, exists_all, unreadable), ReleaseState::Modified);
    // Canceled.
    assert_eq!(
        verify_components(&m, exists_all, |_| FileDigest::Canceled),
        ReleaseState::Unknown
    );
    // A release from before the digests.
    let old = X64.replacen("\"sha256\"", "\"sha256_\"", 1);
    let old = parse_with(
        old.as_bytes(),
        &ParseOptions {
            source_url: String::new(),
            arch: "x64".into(),
        },
    )
    .unwrap();
    assert_eq!(
        verify_components(&old, exists_all, |_| FileDigest::Unreadable),
        ReleaseState::Unsigned
    );
    assert_eq!(ReleaseState::Missing as u32, 5);
}
