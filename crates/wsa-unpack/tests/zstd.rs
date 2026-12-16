// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The zstd decoder: round trips, frames, window limits, damaged and cut input.

mod common;

use common::{Block, compress, frame, sample, skippable};
use std::io::Read;
use wsa_unpack::{MAX_WINDOW_SIZE, ProgressReader, UnpackError, ZstdDecoder};

fn decode(data: &[u8]) -> Result<Vec<u8>, UnpackError> {
    decode_with(data, MAX_WINDOW_SIZE)
}

fn decode_with(data: &[u8], max_window: u64) -> Result<Vec<u8>, UnpackError> {
    let mut out = Vec::new();
    ZstdDecoder::with_max_window(data, max_window).read_to_end(&mut out)?;
    Ok(out)
}

#[test]
fn window_constants_are_long_31() {
    assert_eq!(MAX_WINDOW_SIZE, 2 * 1024 * 1024 * 1024);
    assert_eq!(wsa_unpack::MAX_WINDOW_LOG, 31);
}

#[test]
fn round_trip() {
    for len in [0usize, 1, 511, 4096, 3 << 20] {
        let data = sample(len);
        let packed = compress(&data);
        assert_eq!(decode(&packed).unwrap(), data, "{len}");
    }
}

#[test]
fn small_reads() {
    let data = sample(300_000);
    let packed = compress(&data);
    let mut decoder = ZstdDecoder::new(&packed[..]);
    let mut out = Vec::new();
    let mut buf = [0u8; 7];
    loop {
        let n = decoder.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    assert_eq!(out, data);
    assert_eq!(decoder.frames(), 1);
    assert_eq!(decoder.read(&mut buf).unwrap(), 0);
}

#[test]
fn libzstd_empty_frame_with_checksum() {
    // What `zstd` (libzstd) writes for empty input: single segment, content size 0, checksum
    // 0x51D8E999 (low 32 bits of XXH64 of nothing).
    let bytes = [
        0x28, 0xB5, 0x2F, 0xFD, 0x24, 0x00, 0x01, 0x00, 0x00, 0x99, 0xE9, 0xD8, 0x51,
    ];
    assert_eq!(decode(&bytes).unwrap(), b"");
    let mut bad = bytes;
    bad[12] ^= 1;
    assert!(matches!(decode(&bad), Err(UnpackError::Zstd(m)) if m.contains("checksum")));
}

#[test]
fn concatenated_and_skippable_frames() {
    let (a, b) = (sample(70_000), b"second frame".to_vec());
    let mut packed = compress(&a);
    packed.extend(skippable(b"metadata the decoder skips"));
    packed.extend(compress(&b));
    packed.extend(frame(
        Some(0x50),
        None,
        &[Block::Rle(b'z', 1000), Block::Raw(b"!")],
        None,
    ));
    let mut expected = a;
    expected.extend(&b);
    expected.extend(std::iter::repeat_n(b'z', 1000));
    expected.push(b'!');
    let mut decoder = ZstdDecoder::new(&packed[..]);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).unwrap();
    assert_eq!(out, expected);
    assert_eq!(decoder.frames(), 4);
}

#[test]
fn checksum_mismatch_is_detected() {
    let mut packed = compress(&sample(10_000));
    let last = packed.len() - 1;
    packed[last] ^= 0x40;
    let e = decode(&packed).unwrap_err();
    assert!(matches!(&e, UnpackError::Zstd(m) if m.contains("checksum")), "{e}");
}

#[test]
fn damaged_data_is_detected() {
    let data = sample(50_000);
    let packed = compress(&data);
    // Flip bytes after the header: either the decoder or the checksum catches it.
    for at in [8, packed.len() / 3, packed.len() / 2, packed.len() - 6] {
        let mut bad = packed.clone();
        bad[at] ^= 0xA5;
        match decode(&bad) {
            Ok(out) => panic!("damage at {at} not detected ({} bytes)", out.len()),
            Err(UnpackError::Zstd(_) | UnpackError::ZstdTruncated) => {}
            Err(e) => panic!("damage at {at}: unexpected {e:?}"),
        }
    }
}

#[test]
fn not_zstd() {
    assert!(matches!(
        decode(b"PK\x03\x04 not zstd at all"),
        Err(UnpackError::Zstd(_))
    ));
    // Trailing garbage after a good frame.
    let mut packed = compress(b"hello");
    packed.extend_from_slice(b"garbage!");
    assert!(matches!(decode(&packed), Err(UnpackError::Zstd(_))));
}

#[test]
fn empty_input_ends_too_early() {
    assert!(matches!(decode(b""), Err(UnpackError::ZstdTruncated)));
}

#[test]
fn every_cut_ends_too_early() {
    let packed = compress(&sample(20_000));
    for cut in 1..packed.len() {
        match decode(&packed[..cut]) {
            Err(UnpackError::ZstdTruncated) => {}
            other => panic!("cut at {cut} of {}: {other:?}", packed.len()),
        }
    }
    let skip = skippable(b"0123456789");
    assert!(matches!(
        decode(&skip[..skip.len() - 1]),
        Err(UnpackError::ZstdTruncated)
    ));
}

#[test]
fn window_limit() {
    // Descriptor: exponent << 3 | mantissa, window = 2^(10 + exponent) * (1 + mantissa / 8).
    let one_mib = frame(Some(10 << 3), None, &[Block::Raw(b"ok")], None);
    assert_eq!(decode_with(&one_mib, 1 << 20).unwrap(), b"ok");
    let two_mib = frame(Some(11 << 3), None, &[Block::Raw(b"no")], None);
    match decode_with(&two_mib, 1 << 20) {
        Err(UnpackError::WindowTooLarge { requested, max }) => assert_eq!((requested, max), (2 << 20, 1 << 20)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn window_above_2_gib_is_refused_before_allocating() {
    // 2 GiB + 256 MiB (exponent 21, mantissa 1): what --long=31 can never produce.
    let bytes = frame(Some((21 << 3) | 1), None, &[Block::Raw(b"x")], None);
    match decode(&bytes) {
        Err(UnpackError::WindowTooLarge { requested, max }) => {
            assert_eq!((requested, max), ((1 << 31) + (1 << 28), MAX_WINDOW_SIZE));
        }
        other => panic!("{other:?}"),
    }
    // 4 GiB.
    let bytes = frame(Some(22 << 3), None, &[Block::Raw(b"x")], None);
    assert!(matches!(decode(&bytes), Err(UnpackError::WindowTooLarge { .. })));
    // A single-segment frame's window is its content size: a huge one is refused the same way.
    let bytes = frame(None, Some(1 << 40), &[Block::Raw(b"x")], None);
    assert!(matches!(decode(&bytes), Err(UnpackError::WindowTooLarge { requested, .. }) if requested == 1 << 40));
}

/// Allocates the 2 GiB window: run with `cargo test -- --ignored`.
#[test]
#[ignore = "allocates a 2 GiB window"]
fn window_of_exactly_2_gib_is_accepted() {
    let bytes = frame(Some(21 << 3), None, &[Block::Raw(b"long=31")], None);
    assert_eq!(decode(&bytes).unwrap(), b"long=31");
}

#[test]
fn declared_content_size_must_match() {
    let ok = frame(None, Some(3), &[Block::Raw(b"abc")], None);
    assert_eq!(decode(&ok).unwrap(), b"abc");
    let short = frame(Some(10 << 3), Some(5), &[Block::Raw(b"abc")], None);
    assert!(decode(&short).is_err());
}

#[test]
fn progress_and_cancel() {
    let packed = compress(&sample(2 << 20));
    let mut seen = 0;
    let reader = ProgressReader::new(&packed[..], |n| {
        seen = n;
        true
    });
    let mut out = Vec::new();
    ZstdDecoder::new(reader).read_to_end(&mut out).unwrap();
    assert_eq!(seen, packed.len() as u64);

    // Cancel after the first read: the error survives the decoder.
    let mut calls = 0;
    let reader = ProgressReader::new(&packed[..], |_| {
        calls += 1;
        calls < 2
    });
    let mut out = Vec::new();
    let e = ZstdDecoder::new(reader).read_to_end(&mut out).unwrap_err();
    assert!(matches!(UnpackError::from(e), UnpackError::Canceled));
}
