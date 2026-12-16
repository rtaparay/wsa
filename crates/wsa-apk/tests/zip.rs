// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The ZIP reader against archives written here, sound and damaged.

mod common;

use std::io::Cursor;

use common::{Entry, Lcg, ZipOptions, deflated, stored, zip, zip_with};
use wsa_apk::{Error, Limits, Method, ZipArchive, ZipDefect};

fn open(bytes: &[u8]) -> wsa_apk::Result<ZipArchive<Cursor<&[u8]>>> {
    ZipArchive::from_bytes(bytes)
}

fn defect<T: std::fmt::Debug>(r: wsa_apk::Result<T>) -> ZipDefect {
    match r {
        Err(Error::Zip(d)) => d,
        other => panic!("expected a ZIP defect, got {other:?}"),
    }
}

fn read_all(z: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> wsa_apk::Result<Vec<u8>> {
    let e = z.find(name).cloned().expect(name);
    z.read(&e, u64::MAX)
}

#[test]
fn stored_and_deflated_entries() {
    let text = b"hello hello hello hello hello".repeat(100);
    let bytes = zip(&[
        stored("a.txt", b"plain".to_vec()),
        deflated("dir/b.txt", text.clone()),
        stored("empty", vec![]),
    ]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(z.entries().len(), 3);
    assert_eq!(z.skipped_entries(), 0);
    let b = z.find("dir/b.txt").unwrap().clone();
    assert_eq!(b.method, Method::Deflated);
    assert_eq!(b.size, text.len() as u64);
    assert!(b.compressed_size < b.size);
    assert_eq!(read_all(&mut z, "a.txt").unwrap(), b"plain");
    assert_eq!(read_all(&mut z, "dir/b.txt").unwrap(), text);
    assert_eq!(read_all(&mut z, "empty").unwrap(), b"");
    let mut copied = Vec::new();
    assert_eq!(z.copy(&b, &mut copied).unwrap(), text.len() as u64);
    assert_eq!(copied, text);
    assert!(z.find("missing").is_none());
    // A limit below the size.
    assert!(matches!(z.read(&b, 10), Err(Error::TooBig { entry }) if entry == "dir/b.txt"));
}

#[test]
fn deflated_empty_entry() {
    let bytes = zip(&[deflated("e", vec![])]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(read_all(&mut z, "e").unwrap(), b"");
}

#[test]
fn large_entry_streams_in_pieces() {
    // More than one 256 KiB piece each way.
    let mut rng = Lcg(7);
    let data: Vec<u8> = (0..700_000).map(|_| (rng.next() % 7) as u8).collect();
    let bytes = zip(&[deflated("big", data.clone()), stored("raw", data.clone())]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(read_all(&mut z, "big").unwrap(), data);
    let raw = z.find("raw").unwrap().clone();
    let mut out = Vec::new();
    z.copy(&raw, &mut out).unwrap();
    assert_eq!(out, data);
}

#[test]
fn zip64_records() {
    let bytes = zip_with(
        &[stored("a", b"one".to_vec()), deflated("b", b"two two two".to_vec())],
        &ZipOptions {
            zip64: true,
            ..ZipOptions::default()
        },
    );
    let mut z = open(&bytes).unwrap();
    assert_eq!(z.entries().len(), 2);
    assert_eq!(read_all(&mut z, "a").unwrap(), b"one");
    assert_eq!(read_all(&mut z, "b").unwrap(), b"two two two");
}

#[test]
fn zip64_locator_missing() {
    let mut bytes = zip_with(
        &[stored("a", b"one".to_vec())],
        &ZipOptions {
            zip64: true,
            ..ZipOptions::default()
        },
    );
    let end = bytes.len() - 22;
    bytes[end - 20] ^= 0xFF; // the locator's signature
    assert_eq!(defect(open(&bytes)), ZipDefect::BadZip64);
}

#[test]
fn end_record_signature_inside_comment() {
    // A comment that holds a fake end record: only the record whose comment reaches the end counts.
    let mut comment = vec![0x50, 0x4b, 0x05, 0x06];
    comment.extend_from_slice(&[0xFF; 18]);
    comment.extend_from_slice(b"trailing");
    let bytes = zip_with(
        &[stored("a", b"x".to_vec())],
        &ZipOptions {
            comment,
            ..ZipOptions::default()
        },
    );
    let mut z = open(&bytes).unwrap();
    assert_eq!(read_all(&mut z, "a").unwrap(), b"x");
}

#[test]
fn signing_block_gap_before_directory() {
    let bytes = zip_with(
        &[stored("a", b"x".to_vec())],
        &ZipOptions {
            gap: 4096,
            ..ZipOptions::default()
        },
    );
    let mut z = open(&bytes).unwrap();
    assert_eq!(read_all(&mut z, "a").unwrap(), b"x");
}

#[test]
fn too_small_and_no_end_record() {
    assert_eq!(defect(open(b"")), ZipDefect::TooSmall);
    assert_eq!(defect(open(b"PK\x05\x06")), ZipDefect::TooSmall);
    assert_eq!(defect(open(&[0u8; 100])), ZipDefect::NoEndRecord);
    let bytes = zip(&[stored("a", b"x".to_vec())]);
    // Cut the end record short.
    assert_eq!(defect(open(&bytes[..bytes.len() - 1])), ZipDefect::NoEndRecord);
}

#[test]
fn truncated_central_directory() {
    let bytes = zip(&[stored("a", b"x".to_vec()), stored("b", b"y".to_vec())]);
    // Keep the end record but drop the bytes before it: the directory points outside.
    let end = bytes[bytes.len() - 22..].to_vec();
    let mut cut = bytes[..40].to_vec();
    cut.extend_from_slice(&end);
    assert_eq!(defect(open(&cut)), ZipDefect::DirectoryOutOfBounds);
}

#[test]
fn corrupt_central_header() {
    let mut bytes = zip(&[stored("a", b"x".to_vec())]);
    let central = bytes.len() - 22 - (46 + 1);
    assert_eq!(&bytes[central..central + 4], b"PK\x01\x02");
    bytes[central] = b'X';
    assert_eq!(defect(open(&bytes)), ZipDefect::BadCentralHeader);
}

#[test]
fn entry_count_larger_than_directory() {
    let bytes = zip_with(
        &[stored("a", b"x".to_vec())],
        &ZipOptions {
            count_override: Some(500),
            ..ZipOptions::default()
        },
    );
    assert_eq!(defect(open(&bytes)), ZipDefect::BadCentralHeader);
}

#[test]
fn too_many_entries() {
    let entries: Vec<Entry> = (0..3).map(|i| stored(format!("f{i}"), vec![])).collect();
    let bytes = zip(&entries);
    let limits = Limits {
        max_entries: 2,
        ..Limits::DEFAULT
    };
    assert_eq!(
        defect(ZipArchive::with_limits(Cursor::new(&bytes), limits)),
        ZipDefect::TooManyEntries
    );
    assert!(
        ZipArchive::with_limits(
            Cursor::new(&bytes),
            Limits {
                max_entries: 3,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
}

#[test]
fn directory_too_large() {
    let bytes = zip(&[stored("a", vec![])]);
    let limits = Limits {
        max_central_directory: 10,
        ..Limits::DEFAULT
    };
    assert_eq!(
        defect(ZipArchive::with_limits(Cursor::new(&bytes), limits)),
        ZipDefect::DirectoryTooLarge
    );
}

#[test]
fn zip_bomb_ratio() {
    // 64 MiB of zeros deflate to ~64 KiB: a ratio deflate can reach, refused by a lower cap.
    let zeros = vec![0u8; 64 << 20];
    let bytes = zip(&[deflated("bomb", zeros)]);
    let strict = Limits {
        max_ratio: 100,
        ..Limits::DEFAULT
    };
    let mut z = ZipArchive::with_limits(Cursor::new(bytes.as_slice()), strict).unwrap();
    let e = z.find("bomb").unwrap().clone();
    assert_eq!(defect(z.read(&e, u64::MAX)), ZipDefect::CompressionRatio);
    assert_eq!(defect(z.copy(&e, &mut std::io::sink())), ZipDefect::CompressionRatio);
    // The use's own limit stops it before any unpacking.
    let mut z = open(&bytes).unwrap();
    assert!(matches!(z.read(&e, 16 << 20), Err(Error::TooBig { .. })));
}

#[test]
fn declared_size_beyond_deflate_ratio() {
    // A few compressed bytes that claim 512 MiB: no deflate stream can, so nothing is allocated.
    let mut e = deflated("liar", b"tiny".to_vec());
    e.size_override = Some(512 << 20);
    let bytes = zip(&[e]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "liar")), ZipDefect::CompressionRatio);
}

#[test]
fn declared_size_over_max_inflated() {
    let mut e = deflated("huge", b"tiny".to_vec());
    e.size_override = Some(0xFFFF_FFF0);
    let bytes = zip(&[e]);
    let mut z = open(&bytes).unwrap();
    assert!(matches!(read_all(&mut z, "huge"), Err(Error::TooBig { .. })));
}

#[test]
fn unpacks_to_more_or_less_than_declared() {
    let data = vec![7u8; 10_000];
    let mut more = deflated("more", data.clone());
    more.size_override = Some(5_000);
    more.crc_override = Some(0);
    let mut less = deflated("less", data);
    less.size_override = Some(20_000);
    let bytes = zip(&[more, less]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "more")), ZipDefect::BadDeflate);
    assert_eq!(defect(read_all(&mut z, "less")), ZipDefect::BadDeflate);
}

#[test]
fn corrupt_and_truncated_deflate() {
    let mut bad = deflated("bad", b"x".to_vec());
    bad.raw_data = Some(vec![0xFF; 32]); // block type 3: invalid
    let mut cut = deflated("cut", b"abcdefgh".repeat(1000));
    let full = miniz_oxide::deflate::compress_to_vec(&cut.data, 6);
    cut.raw_data = Some(full[..full.len() / 2].to_vec());
    let bytes = zip(&[bad, cut]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "bad")), ZipDefect::BadDeflate);
    assert_eq!(defect(read_all(&mut z, "cut")), ZipDefect::BadDeflate);
}

#[test]
fn crc_mismatch() {
    let mut s = stored("s", b"stored".to_vec());
    s.crc_override = Some(1);
    let mut d = deflated("d", b"deflated".to_vec());
    d.crc_override = Some(1);
    let bytes = zip(&[s, d]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "s")), ZipDefect::CrcMismatch);
    assert_eq!(defect(read_all(&mut z, "d")), ZipDefect::CrcMismatch);
    let lax = Limits {
        verify_crc: false,
        ..Limits::DEFAULT
    };
    let mut z = ZipArchive::with_limits(Cursor::new(bytes.as_slice()), lax).unwrap();
    assert_eq!(read_all(&mut z, "d").unwrap(), b"deflated");
}

#[test]
fn overlapping_entries() {
    // Two directory records for the same bytes (the "overlapping files" zip bomb).
    let mut twin = stored("b", b"x".to_vec());
    twin.offset_override = Some(0);
    let bytes = zip(&[stored("a", b"x".to_vec()), twin]);
    assert_eq!(defect(open(&bytes)), ZipDefect::OverlappingEntries);

    // An entry whose compressed size runs into the next one.
    let mut long = stored("a", b"x".to_vec());
    long.compressed_override = Some(40);
    long.size_override = Some(40);
    let bytes = zip(&[long, stored("b", b"y".to_vec())]);
    assert_eq!(defect(open(&bytes)), ZipDefect::OverlappingEntries);

    // A local header that sits inside the central directory.
    let mut inside = stored("a", b"x".to_vec());
    inside.offset_override = Some(32);
    let bytes = zip(&[inside]);
    assert_eq!(defect(open(&bytes)), ZipDefect::OverlappingEntries);
}

#[test]
fn duplicate_names() {
    let bytes = zip(&[
        stored("AndroidManifest.xml", b"1".to_vec()),
        stored("AndroidManifest.xml", b"2".to_vec()),
    ]);
    assert_eq!(defect(open(&bytes)), ZipDefect::DuplicateName);
}

#[test]
fn unsafe_names_are_left_out() {
    let bytes = zip(&[
        stored("../evil.apk", b"x".to_vec()),
        stored("/abs.apk", b"x".to_vec()),
        stored("C:/win.apk", b"x".to_vec()),
        stored("a/../../b.apk", b"x".to_vec()),
        stored(b"bad\xFFutf8", b"x".to_vec()),
        stored("ok.apk", b"x".to_vec()),
    ]);
    let z = open(&bytes).unwrap();
    let names: Vec<&str> = z.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["ok.apk"]);
    assert_eq!(z.skipped_entries(), 5);
    assert!(z.find("../evil.apk").is_none());
}

#[test]
fn encrypted_and_unknown_methods_are_left_out() {
    let mut enc = stored("enc", b"x".to_vec());
    enc.flags = 1;
    let mut bz = stored("bzip2", b"x".to_vec());
    bz.method_override = Some(12);
    let bytes = zip(&[enc, bz, stored("plain", b"x".to_vec())]);
    let z = open(&bytes).unwrap();
    assert_eq!(z.entries().len(), 1);
    assert_eq!(z.skipped_entries(), 2);
}

#[test]
fn local_header_name_mismatch() {
    let mut e = stored("AndroidManifest.xml", b"x".to_vec());
    e.local_name = Some(b"AndroidManifest.xmm".to_vec());
    let bytes = zip(&[e]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(
        defect(read_all(&mut z, "AndroidManifest.xml")),
        ZipDefect::BadLocalHeader
    );
}

#[test]
fn bad_local_signature() {
    let mut bytes = zip(&[stored("a", b"x".to_vec())]);
    bytes[0] = 0;
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "a")), ZipDefect::BadLocalHeader);
}

#[test]
fn stored_size_mismatch() {
    let mut e = stored("a", b"xy".to_vec());
    e.size_override = Some(1);
    let bytes = zip(&[e]);
    let mut z = open(&bytes).unwrap();
    assert_eq!(defect(read_all(&mut z, "a")), ZipDefect::StoredSizeMismatch);
}

#[test]
fn nested_stored_archive() {
    let inner = zip(&[deflated("inside.txt", b"nested nested nested".to_vec())]);
    let outer = zip(&[stored("x.txt", b"x".to_vec()), stored("inner.apk", inner)]);
    let mut z = open(&outer).unwrap();
    let e = z.find("inner.apk").unwrap().clone();
    let mut nested = z.open_stored(&e).unwrap();
    let i = nested.find("inside.txt").unwrap().clone();
    assert_eq!(nested.read(&i, 1 << 20).unwrap(), b"nested nested nested");
    // A deflated entry cannot be opened in place.
    let d = zip(&[deflated("inner.apk", b"zz".to_vec())]);
    let mut z = open(&d).unwrap();
    let e = z.find("inner.apk").unwrap().clone();
    assert!(z.open_stored(&e).is_err());
}

#[test]
fn copy_to_failing_writer() {
    struct Fails;
    impl std::io::Write for Fails {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("canceled"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let bytes = zip(&[stored("a", b"x".to_vec()), deflated("b", b"y".repeat(10))]);
    let mut z = open(&bytes).unwrap();
    for name in ["a", "b"] {
        let e = z.find(name).unwrap().clone();
        assert!(matches!(z.copy(&e, &mut Fails), Err(Error::Io(_))));
    }
}

#[test]
fn every_truncation_and_mutation_is_handled() {
    let bytes = zip_with(
        &[
            stored("a", b"alpha".to_vec()),
            deflated("b/c", b"beta beta beta".repeat(20)),
        ],
        &ZipOptions {
            comment: b"c".to_vec(),
            ..ZipOptions::default()
        },
    );
    let touch = |data: &[u8]| {
        if let Ok(mut z) = ZipArchive::from_bytes(data) {
            for e in z.entries().to_vec() {
                let _ = z.read(&e, 1 << 20);
                let _ = z.copy(&e, &mut std::io::sink());
            }
        }
    };
    for len in 0..bytes.len() {
        touch(&bytes[..len]);
    }
    let mut rng = Lcg(1);
    for _ in 0..3000 {
        let mut m = bytes.clone();
        for _ in 0..(1 + rng.next() % 4) {
            let at = rng.next() as usize % m.len();
            m[at] = rng.next() as u8;
        }
        touch(&m);
    }
}
