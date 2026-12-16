// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Unpacking files and archives through the std::fs sink, the size bounds, the digests, the tar
//! path rules and the switch.

mod common;

use common::{Tar, TempDir, compress, sample};
use sha2::{Digest, Sha256};
use std::fs;
use wsa_manifest::Sha256Digest;
use wsa_unpack::{
    FileExpectation, FsSink, SafeRelPath, Sink, SwitchPlan, TarEntryKind, TarReader, UnpackError, unpack_archive,
    unpack_file, unpack_tar,
};

fn sha(data: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(data).into())
}

fn target(path: &str) -> SafeRelPath {
    SafeRelPath::from_target(path).unwrap()
}

// --- Single files --------------------------------------------------------------------------

#[test]
fn file_is_staged_then_switched() {
    let dir = TempDir::new("file");
    fs::create_dir_all(dir.path().join("Tools")).unwrap();
    fs::write(dir.path().join("Tools/kernel"), b"old kernel").unwrap();
    let data = sample(1 << 20);
    let mut sink = FsSink::new(dir.path());
    let expect = FileExpectation {
        size: Some(data.len() as u64),
        sha256: Some(sha(&data)),
    };
    let report = unpack_file(&compress(&data)[..], &mut sink, &target("Tools/kernel"), &expect).unwrap();
    assert_eq!(report.bytes, data.len() as u64);
    assert_eq!(report.sha256, sha(&data));
    // Nothing replaced yet.
    assert_eq!(fs::read(dir.path().join("Tools/kernel")).unwrap(), b"old kernel");
    assert_eq!(fs::read(dir.path().join("Tools/kernel.new")).unwrap(), data);
    let mut staged = sink.into_staged();
    assert_eq!(staged.pending(), [target("Tools/kernel")]);
    staged.commit().unwrap();
    assert_eq!(fs::read(dir.path().join("Tools/kernel")).unwrap(), data);
    assert_eq!(dir.files(), ["Tools/kernel"]);
    assert!(staged.pending().is_empty());
}

#[test]
fn file_without_expectations() {
    let dir = TempDir::new("noexpect");
    let mut sink = FsSink::new(dir.path());
    let report = unpack_file(
        &compress(b"abc")[..],
        &mut sink,
        &target("a.bin"),
        &FileExpectation::default(),
    )
    .unwrap();
    assert_eq!((report.bytes, report.sha256), (3, sha(b"abc")));
}

#[test]
fn file_larger_than_the_manifest_says() {
    let dir = TempDir::new("toolarge");
    let data = sample(100_000);
    let mut sink = FsSink::new(dir.path());
    let expect = FileExpectation {
        size: Some(99_999),
        sha256: None,
    };
    let e = unpack_file(&compress(&data)[..], &mut sink, &target("system.vhdx"), &expect).unwrap_err();
    assert!(matches!(e, UnpackError::TooLarge { limit: 99_999 }), "{e:?}");
    assert!(dir.files().is_empty(), "{:?}", dir.files());
    assert!(sink.staged().pending().is_empty());
}

#[test]
fn file_smaller_than_the_manifest_says() {
    let dir = TempDir::new("small");
    let mut sink = FsSink::new(dir.path());
    let expect = FileExpectation {
        size: Some(10),
        sha256: None,
    };
    let e = unpack_file(&compress(b"short")[..], &mut sink, &target("a"), &expect).unwrap_err();
    assert!(
        matches!(
            e,
            UnpackError::SizeMismatch {
                actual: 5,
                expected: 10
            }
        ),
        "{e:?}"
    );
    assert!(dir.files().is_empty());
}

#[test]
fn file_with_another_digest() {
    let dir = TempDir::new("digest");
    let data = sample(5000);
    let mut sink = FsSink::new(dir.path());
    let expect = FileExpectation {
        size: Some(5000),
        sha256: Some(sha(b"something else")),
    };
    let e = unpack_file(&compress(&data)[..], &mut sink, &target("vendor.vhdx"), &expect).unwrap_err();
    assert!(matches!(e, UnpackError::DigestMismatch), "{e:?}");
    assert!(dir.files().is_empty());
}

#[test]
fn file_from_damaged_or_cut_stream() {
    let dir = TempDir::new("damaged");
    let packed = compress(&sample(50_000));
    let mut sink = FsSink::new(dir.path());
    let e = unpack_file(
        &packed[..packed.len() - 10],
        &mut sink,
        &target("a"),
        &FileExpectation::default(),
    )
    .unwrap_err();
    assert!(matches!(e, UnpackError::ZstdTruncated), "{e:?}");
    assert!(dir.files().is_empty());
}

#[test]
fn expectation_from_a_component() {
    let text = format!(
        r#"{{"format": 1, "version": "1", "components": [{{"id": "k", "kind": "file", "target": "Tools/kernel", "url": "k.zst",
            "packedSize": 1, "packedSha256": "{}", "size": 3, "sha256": "{}"}},
           {{"id": "w", "kind": "archive", "target": ".", "url": "w.zst", "packedSize": 1, "packedSha256": "{}"}}]}}"#,
        "a".repeat(64),
        sha(b"abc"),
        "b".repeat(64)
    );
    let opts = wsa_manifest::ParseOptions {
        source_url: String::new(),
        arch: "x64".into(),
    };
    let m = wsa_manifest::parse_with(text.as_bytes(), &opts).unwrap();
    assert_eq!(
        FileExpectation::of(&m.components[0]),
        FileExpectation {
            size: Some(3),
            sha256: Some(sha(b"abc"))
        }
    );
    assert_eq!(
        FileExpectation::of(&m.components[1]),
        FileExpectation {
            size: None,
            sha256: None
        }
    );
    assert!(SafeRelPath::from_target(&m.components[1].target).unwrap().is_root());
}

#[test]
fn uncommitted_files_are_deleted() {
    let dir = TempDir::new("drop");
    {
        let mut sink = FsSink::new(dir.path());
        unpack_file(
            &compress(b"x")[..],
            &mut sink,
            &target("a/b.bin"),
            &FileExpectation::default(),
        )
        .unwrap();
        assert_eq!(dir.files(), ["a/b.bin.new"]);
    }
    assert!(dir.files().is_empty());
}

#[test]
fn staged_sets_combine_and_commit_together() {
    let dir = TempDir::new("combine");
    let mut first = FsSink::new(dir.path());
    unpack_file(
        &compress(b"1")[..],
        &mut first,
        &target("one"),
        &FileExpectation::default(),
    )
    .unwrap();
    let mut second = FsSink::new(dir.path());
    unpack_file(
        &compress(b"2")[..],
        &mut second,
        &target("two"),
        &FileExpectation::default(),
    )
    .unwrap();
    let mut staged = first.into_staged();
    staged.append(second.into_staged()).unwrap();
    assert_eq!(dir.files(), ["one.new", "two.new"]);
    staged.commit().unwrap();
    assert_eq!(dir.files(), ["one", "two"]);
}

// --- Archives ------------------------------------------------------------------------------

fn windows_tar() -> Vec<u8> {
    let long = format!("WsaClient/{}/deep.dll", "x".repeat(120));
    Tar::new()
        .dir("./")
        .file("./AppxManifest.xml", b"<Package/>")
        .dir("./WsaClient/")
        .file("./WsaClient/WsaClient.exe", &sample(70_000))
        .header(b"empty.txt", b'0', 0, Some(b""))
        .header(b"inside.txt", b'0', 4, Some(b"WsaClient/ustar"))
        .data(b"ustr")
        .pax(&[("path", long.as_bytes()), ("mtime", b"1719792000")])
        .header(b"short-name-replaced", b'0', 3, Some(b""))
        .data(b"pax")
        .long_name(b"Licenses/GNU-long-name.txt")
        .header(b"short", b'0', 3, None)
        .data(b"gnu")
        .header(b"././@global", b'g', 11, Some(b""))
        .data(b"11 a=bcdef\n")
        .end()
        .build()
}

#[test]
fn archive_as_packaged() {
    let dir = TempDir::new("archive");
    let mut sink = FsSink::new(dir.path());
    let tar = windows_tar();
    let report = unpack_archive(&compress(&tar)[..], &mut sink, &SafeRelPath::root(), None).unwrap();
    assert_eq!(report.files, 6);
    assert_eq!(report.bytes, 10 + 70_000 + 4 + 3 + 3);
    assert_eq!(
        report.top_level.iter().map(String::as_str).collect::<Vec<_>>(),
        ["AppxManifest.xml", "Licenses", "WsaClient", "empty.txt"]
    );
    let mut staged = sink.into_staged();
    staged.commit().unwrap();
    let long = format!("WsaClient/{}/deep.dll", "x".repeat(120));
    let mut expected = vec![
        "AppxManifest.xml".to_owned(),
        "Licenses/GNU-long-name.txt".to_owned(),
        "WsaClient/WsaClient.exe".to_owned(),
        "WsaClient/ustar/inside.txt".to_owned(),
        long.clone(),
        "empty.txt".to_owned(),
    ];
    expected.sort();
    assert_eq!(dir.files(), expected);
    assert_eq!(fs::read(dir.path().join(&long)).unwrap(), b"pax");
    assert_eq!(fs::read(dir.path().join("empty.txt")).unwrap(), b"");
}

#[test]
fn archive_into_a_subfolder() {
    let dir = TempDir::new("sub");
    let mut sink = FsSink::new(dir.path());
    let tar = Tar::new().dir("d").file("d/f.txt", b"x").end().build();
    let report = unpack_tar(&tar[..], &mut sink, &target("Extra/Pack"), None).unwrap();
    assert_eq!(report.top_level.iter().collect::<Vec<_>>(), ["d"]);
    sink.into_staged().commit().unwrap();
    assert_eq!(dir.files(), ["Extra/Pack/d/f.txt"]);
}

#[test]
fn archive_size_bound_is_for_all_files_together() {
    let tar = Tar::new().file("a", &[1; 600]).file("b", &[2; 600]).end().build();
    let dir = TempDir::new("bound");
    let mut sink = FsSink::new(dir.path());
    assert_eq!(
        unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), Some(1200))
            .unwrap()
            .bytes,
        1200
    );
    drop(sink);
    let mut sink = FsSink::new(dir.path());
    let e = unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), Some(1199)).unwrap_err();
    assert!(matches!(e, UnpackError::TooLarge { limit: 1199 }), "{e:?}");
    drop(sink);
    assert!(dir.files().is_empty(), "{:?}", dir.files());
}

fn tar_error(tar: &[u8]) -> UnpackError {
    let dir = TempDir::new("attack");
    let mut sink = FsSink::new(dir.path());
    let e = unpack_tar(tar, &mut sink, &SafeRelPath::root(), None).unwrap_err();
    drop(sink);
    // Nothing escapes and nothing stays behind.
    assert!(dir.files().is_empty(), "{:?}", dir.files());
    e
}

#[test]
fn path_attacks_are_refused() {
    for name in [
        &b"../x"[..],
        b"a/../../x",
        b"..\\x",
        b"a\\..\\..\\x",
        b"C:\\Windows\\x",
        b"C:x",
        b"c:/x",
        b"\\\\?\\C:\\x",
        b"file:stream",
        b"CON",
        b"con",
        b"nul.txt",
        b"dir/NUL",
        b"a/COM1.log",
        b"LPT9",
        b"COM\xC2\xB9",
        b"conin$",
        b"name.",
        b"name ",
        b"dir./x",
        b"a\x01b",
        b"tab\tname",
        b"a*b",
        b"what?",
        b"a<b>",
        b"pipe|x",
        b"quote\"x",
        b"\xFF\xFEnot-utf8",
    ] {
        let tar = Tar::new().header(name, b'0', 1, Some(b"")).data(b"x").end().build();
        let e = tar_error(&tar);
        assert!(
            matches!(e, UnpackError::TarUnsafePath(_)),
            "{}: {e:?}",
            String::from_utf8_lossy(name)
        );
        // Folders too.
        let tar = Tar::new().header(name, b'5', 0, Some(b"")).end().build();
        assert!(
            matches!(tar_error(&tar), UnpackError::TarUnsafePath(_)),
            "{}",
            String::from_utf8_lossy(name)
        );
    }
}

#[test]
fn path_attacks_through_long_names_are_refused() {
    let tar = Tar::new()
        .pax(&[("path", b"../../evil.dll")])
        .file("harmless", b"x")
        .end()
        .build();
    assert!(matches!(tar_error(&tar), UnpackError::TarUnsafePath(p) if p == "../../evil.dll"));
    let tar = Tar::new()
        .long_name(b"C:\\evil.dll")
        .header(b"harmless", b'0', 1, None)
        .data(b"x")
        .end()
        .build();
    assert!(matches!(tar_error(&tar), UnpackError::TarUnsafePath(_)));
    let tar = Tar::new()
        .header(b"x", b'0', 1, Some(b"../up"))
        .data(b"x")
        .end()
        .build();
    assert!(matches!(tar_error(&tar), UnpackError::TarUnsafePath(p) if p == "../up/x"));
}

#[test]
fn absolute_paths_stay_inside_like_the_cpp() {
    // The C++ dropped empty elements, so a leading separator does not leave the folder.
    let dir = TempDir::new("abs");
    let mut sink = FsSink::new(dir.path());
    let tar = Tar::new()
        .file("/etc/passwd", b"1")
        .file("\\\\server\\share\\x", b"2")
        .file("a//b/./c", b"3")
        .file("\\\\.\\PhysicalDrive0", b"4")
        .end()
        .build();
    let report = unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), None).unwrap();
    assert_eq!(report.files, 4);
    sink.into_staged().commit().unwrap();
    assert_eq!(dir.files(), ["PhysicalDrive0", "a/b/c", "etc/passwd", "server/share/x"]);
}

#[test]
fn links_and_special_entries_are_refused() {
    for kind in *b"123467KSDMVA" {
        let tar = Tar::new().header(b"link", kind, 0, Some(b"")).end().build();
        assert!(
            matches!(tar_error(&tar), UnpackError::TarEntryType(k) if k == kind),
            "{}",
            kind as char
        );
    }
    // The path is checked first.
    let tar = Tar::new().header(b"../link", b'2', 0, Some(b"")).end().build();
    assert!(matches!(tar_error(&tar), UnpackError::TarUnsafePath(_)));
}

#[test]
fn file_needs_a_name() {
    for name in [&b"./"[..], b"/", b"", b"././"] {
        let tar = Tar::new().header(name, b'0', 1, Some(b"")).data(b"x").end().build();
        assert!(matches!(tar_error(&tar), UnpackError::TarUnsafePath(_)), "{name:?}");
    }
}

#[test]
fn damaged_archives() {
    let good = Tar::new().file("a.txt", b"hello").end().build();
    let mut bad = good.clone();
    bad[0] ^= 1;
    assert!(matches!(tar_error(&bad), UnpackError::TarChecksum));
    // Cut inside the header, inside the content.
    assert!(matches!(tar_error(&good[..100]), UnpackError::TarTruncated));
    assert!(matches!(tar_error(&good[..514]), UnpackError::TarTruncated));
    // An extended header above 1 MiB.
    let tar = Tar::new().header(b"pax", b'x', (1 << 20) + 1, Some(b"")).end().build();
    assert!(matches!(tar_error(&tar), UnpackError::TarExtendedHeader));
    // A record cut short.
    let tar = Tar::new().header(b"pax", b'x', 100, Some(b"")).build();
    assert!(matches!(tar_error(&tar), UnpackError::TarTruncated));
}

#[test]
fn archive_ends_cleanly_without_zero_blocks_or_padding() {
    let mut tar = Tar::new().file("a.txt", b"hello").build();
    let dir = TempDir::new("noend");
    let mut sink = FsSink::new(dir.path());
    assert_eq!(
        unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), None)
            .unwrap()
            .files,
        1
    );
    drop(sink);
    // Padding cut short at the end: as the C++, not an error.
    tar.truncate(512 + 5 + 3);
    let mut sink = FsSink::new(dir.path());
    assert_eq!(
        unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), None)
            .unwrap()
            .files,
        1
    );
}

#[test]
fn what_follows_the_end_is_not_unpacked_but_the_stream_is_checked() {
    let mut tar = Tar::new().file("a.txt", b"hello").end().build();
    tar.extend(Tar::new().file("../../after-end", b"x").build());
    let dir = TempDir::new("after");
    let mut sink = FsSink::new(dir.path());
    let packed = compress(&tar);
    assert_eq!(
        unpack_archive(&packed[..], &mut sink, &SafeRelPath::root(), None)
            .unwrap()
            .files,
        1
    );
    drop(sink);
    // A compressed stream cut after the archive's end still fails.
    let packed = compress(&Tar::new().file("a.txt", b"hello").end().build());
    let mut sink = FsSink::new(dir.path());
    let e = unpack_archive(&packed[..packed.len() - 2], &mut sink, &SafeRelPath::root(), None).unwrap_err();
    assert!(matches!(e, UnpackError::ZstdTruncated), "{e:?}");
}

#[test]
fn duplicate_files_are_refused() {
    let tar = Tar::new().file("a.txt", b"1").file("a.txt", b"2").end().build();
    assert!(matches!(tar_error(&tar), UnpackError::StagingConflict(p) if p == "a.txt"));
    // Windows compares names without case.
    let tar = Tar::new().file("Dir/A.TXT", b"1").file("dir/a.txt", b"2").end().build();
    assert!(matches!(tar_error(&tar), UnpackError::StagingConflict(_)));
    // A file named like another one's staged copy, either order.
    let tar = Tar::new().file("a", b"1").file("a.new", b"2").end().build();
    assert!(matches!(tar_error(&tar), UnpackError::StagingConflict(_)));
    let tar = Tar::new().file("a.new", b"2").file("a", b"1").end().build();
    assert!(matches!(tar_error(&tar), UnpackError::StagingConflict(_)));
    // Folders may repeat.
    let dir = TempDir::new("dirs");
    let mut sink = FsSink::new(dir.path());
    let tar = Tar::new().dir("d").dir("d/").dir("D").file("d/x", b"1").end().build();
    assert_eq!(
        unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), None)
            .unwrap()
            .files,
        1
    );
}

#[test]
fn tar_reader_entries() {
    let tar = windows_tar();
    let mut reader = TarReader::new(&tar[..]);
    let mut kinds = Vec::new();
    while let Some(entry) = reader.next_entry().unwrap() {
        kinds.push((entry.path.to_string(), entry.kind, entry.size));
    }
    assert!(reader.ended());
    assert_eq!(kinds[0], (".".to_owned(), TarEntryKind::Directory, 0));
    assert_eq!(kinds[1], ("AppxManifest.xml".to_owned(), TarEntryKind::File, 10));
    assert_eq!(kinds.len(), 8);
}

#[test]
fn pax_size_overrides_the_header() {
    let tar = Tar::new()
        .pax(&[("size", b"5")])
        .header(b"f", b'0', 0, Some(b""))
        .data(b"12345")
        .end()
        .build();
    let dir = TempDir::new("paxsize");
    let mut sink = FsSink::new(dir.path());
    assert_eq!(
        unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), None)
            .unwrap()
            .bytes,
        5
    );
}

// --- Paths and the switch plan -------------------------------------------------------------

#[test]
fn targets_become_paths() {
    assert_eq!(target("Tools/kernel").parts(), ["Tools", "kernel"]);
    assert_eq!(target("Tools\\initrd.img").to_string(), "Tools/initrd.img");
    assert!(target(".").is_root());
    for bad in ["", "..", "../x", "C:\\x", "/x", "a/./b", "nul", "a\u{1}b"] {
        assert!(SafeRelPath::from_target(bad).is_none(), "{bad:?}");
    }
    assert_eq!(target("a/b").staged().to_string(), "a/b.new");
    assert_eq!(target("a/b").parent().to_string(), "a");
    assert_eq!(SafeRelPath::root().staged(), SafeRelPath::root());
}

#[test]
fn switch_plan() {
    let mut plan = SwitchPlan::new();
    plan.add(target("system.vhdx")).unwrap();
    plan.add(target("Tools/kernel")).unwrap();
    let renames: Vec<_> = plan
        .renames()
        .map(|(from, to)| (from.to_string(), to.to_string()))
        .collect();
    assert_eq!(
        renames,
        [
            ("system.vhdx.new".into(), "system.vhdx".into()),
            ("Tools/kernel.new".into(), "Tools/kernel".to_owned())
        ]
    );
    assert!(matches!(
        plan.add(target("SYSTEM.VHDX")),
        Err(UnpackError::StagingConflict(_))
    ));
    assert!(matches!(
        plan.add(target("Tools/kernel.new")),
        Err(UnpackError::StagingConflict(_))
    ));
    assert!(matches!(
        plan.add(SafeRelPath::root()),
        Err(UnpackError::StagingConflict(_))
    ));
    let mut other = SwitchPlan::new();
    other.add(target("system.vhdx")).unwrap();
    assert!(plan.clone().append(other).is_err());
    assert_eq!(plan.len(), 2);
}

#[test]
fn commit_stops_at_the_first_failure_and_goes_on_later() {
    let dir = TempDir::new("partial");
    let mut sink = FsSink::new(dir.path());
    for name in ["a", "b", "c"] {
        unpack_file(
            &compress(name.as_bytes())[..],
            &mut sink,
            &target(name),
            &FileExpectation::default(),
        )
        .unwrap();
    }
    // "b" cannot be renamed: its .new is gone.
    fs::remove_file(dir.path().join("b.new")).unwrap();
    let mut staged = sink.into_staged();
    assert!(staged.commit().is_err());
    assert_eq!(staged.pending(), [target("b"), target("c")]);
    assert_eq!(dir.files(), ["a", "c.new"]);
    fs::write(dir.path().join("b.new"), b"b").unwrap();
    staged.commit().unwrap();
    assert_eq!(dir.files(), ["a", "b", "c"]);
}

#[test]
fn custom_sink_sees_checked_paths_only() {
    #[derive(Default)]
    struct Recorder {
        dirs: Vec<String>,
        files: Vec<(String, Vec<u8>)>,
        abandoned: Vec<String>,
    }
    impl Sink for Recorder {
        type File = Vec<u8>;
        fn create_dir(&mut self, path: &SafeRelPath) -> std::io::Result<()> {
            self.dirs.push(path.to_string());
            Ok(())
        }
        fn create_file(&mut self, _: &SafeRelPath) -> std::io::Result<Vec<u8>> {
            Ok(Vec::new())
        }
        fn finish_file(&mut self, path: &SafeRelPath, file: Vec<u8>) -> std::io::Result<()> {
            self.files.push((path.to_string(), file));
            Ok(())
        }
        fn abandon_file(&mut self, path: &SafeRelPath, _: Vec<u8>) {
            self.abandoned.push(path.to_string());
        }
    }
    let mut sink = Recorder::default();
    let tar = Tar::new()
        .dir("./")
        .dir("d")
        .file("d/x", b"1")
        .file("y", &[7; 2000])
        .end()
        .build();
    unpack_tar(&tar[..], &mut sink, &SafeRelPath::root(), Some(1500)).unwrap_err();
    assert_eq!(sink.dirs, ["d"]);
    assert_eq!(sink.files, [("d/x".to_owned(), b"1".to_vec())]);
    assert_eq!(sink.abandoned, ["y"]);
}

#[test]
fn staged_sets_that_conflict_do_not_combine() {
    let dir = TempDir::new("conflict");
    let mut first = FsSink::new(dir.path());
    unpack_file(
        &compress(b"1")[..],
        &mut first,
        &target("same"),
        &FileExpectation::default(),
    )
    .unwrap();
    let mut second = FsSink::new(dir.path().join("other"));
    unpack_file(
        &compress(b"x")[..],
        &mut second,
        &target("x"),
        &FileExpectation::default(),
    )
    .unwrap();
    let mut staged = first.into_staged();
    // Another root.
    assert!(staged.append(second.into_staged()).is_err());
    let mut third = FsSink::new(dir.path());
    unpack_file(
        &compress(b"2")[..],
        &mut third,
        &target("SAME.new"),
        &FileExpectation::default(),
    )
    .unwrap();
    assert!(matches!(
        staged.append(third.into_staged()),
        Err(UnpackError::StagingConflict(_))
    ));
    // The refused set deleted its own file; the first one is intact.
    assert_eq!(dir.files(), ["same.new"]);
    assert_eq!(staged.pending(), [target("same")]);
}
