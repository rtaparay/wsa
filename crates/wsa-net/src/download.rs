// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Downloads, small fetches and file hashes (`Download`, `FetchText` and `HashFile` of
//! `legacy/src/net/Downloader.cpp`).
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ};
use wsa_hyperv::StopToken;

use crate::http::{open, read_body};
use crate::policy::{Action, Answer, FetchFailure, FetchPolicy, NetworkObservation, RetryPolicy, answer};
use crate::watch::Watch;
use crate::{FileOp, LogEvent, NetError};

/// Attempts of an application update download (`Config::kDownloadAttempts`).
pub const DOWNLOAD_ATTEMPTS: u32 = 5;
/// Default time for name lookup and connection of [`fetch_text`] (ms).
pub const FETCH_CONNECT_MS: u32 = 10_000;
/// Default time for each send and receive of [`fetch_text`] (ms).
pub const FETCH_IO_MS: u32 = 20_000;

/// Time-outs of a download attempt and the pause unit; tests shorten the pause.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tuning {
    pub(crate) connect_ms: u32,
    pub(crate) io_ms: u32,
    /// The policy's pauses (2 s × attempt) are divided by this.
    pub(crate) pause_divisor: u32,
}

impl Tuning {
    /// The C++ values: connect 15 s, each receive 60 s, pauses as the policy says.
    pub(crate) const DOWNLOAD: Self = Self {
        connect_ms: 15_000,
        io_ms: 60_000,
        pause_divisor: 1,
    };
}

fn io_code(e: &std::io::Error) -> u32 {
    e.raw_os_error().map_or(0, |c| c as u32)
}

fn file_error(op: FileOp, path: &Path, e: &std::io::Error) -> NetError {
    NetError::File {
        op,
        path: path.to_path_buf(),
        code: io_code(e),
    }
}

fn open_for_reading(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)
}

fn hex(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Hashes the bytes already in `file` (a resumed download continues the same digest).
fn hash_existing(file: &Path, mut bytes: u64, hash: &mut Sha256, stop: &StopToken) -> Result<(), NetError> {
    let mut input = open_for_reading(file).map_err(|e| file_error(FileOp::Open, file, &e))?;
    let mut buffer = vec![0u8; 1 << 20];
    while bytes > 0 {
        if stop.is_stopped() {
            return Err(NetError::Canceled);
        }
        let want = usize::try_from(bytes.min(buffer.len() as u64)).unwrap_or(buffer.len());
        input
            .read_exact(&mut buffer[..want])
            .map_err(|e| file_error(FileOp::Read, file, &e))?;
        hash.update(&buffer[..want]);
        bytes -= want as u64;
    }
    Ok(())
}

/// One attempt: continues `part` from `done`.
#[allow(clippy::too_many_arguments)] // the C++ `Attempt`, argument for argument
fn attempt(
    url: &str,
    part: &Path,
    expected_size: u64,
    hash: &mut Sha256,
    done: &mut u64,
    progress: &mut dyn FnMut(u64, u64),
    stop: &StopToken,
    http2: bool,
    watch: &Watch,
    tuning: Tuning,
) -> Result<(), NetError> {
    let http = open(url, "GET", *done, tuning.connect_ms, tuning.io_ms, http2, watch)?;
    match answer(*done, http.status) {
        Answer::Continue => {}
        Answer::StartOver => {
            // The server ignored the range: start over.
            *done = 0;
            *hash = Sha256::new();
        }
        Answer::NothingLeft => return Ok(()),
        Answer::Fail(e) => return Err(e),
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ)
        .open(part)
        .map_err(|e| file_error(FileOp::Create, part, &e))?;
    file.set_len(*done)
        .and_then(|()| file.seek(SeekFrom::Start(*done)))
        .map_err(|e| file_error(FileOp::Write, part, &e))?;

    progress(*done, expected_size);
    read_body(&http.request, stop, |data| {
        let n = data.len() as u64;
        if *done + n > expected_size {
            return Err(NetError::TooLarge);
        }
        file.write_all(data).map_err(|e| file_error(FileOp::Write, part, &e))?;
        hash.update(data);
        *done += n;
        progress(*done, expected_size);
        Ok(())
    })
}

/// Downloads `url` into `part`, resuming a partial file with an HTTP range request (a partial
/// file left by an interruption, now or at an earlier start), retrying up to `attempts` times after
/// network errors. The finished file must have `expected_size` bytes and the SHA-256
/// `expected_sha256` (lower-case hex, compared exactly); otherwise it is deleted and an error
/// returned. `progress(done, total)` gets bytes of the whole file (resumed bytes included); `log`
/// gets the resume, retry and network lines. A stop request ends a blocked request at once.
///
/// An attempt during which the network changed is not counted: it goes on where it stopped, at
/// once when its own address went away, and once there is a network again when there was none.
/// After each counted failure the next attempt switches between HTTP/2 and HTTP/1.1 (#66); see
/// [`RetryPolicy`].
#[allow(clippy::too_many_arguments)] // the C++ `Download`, argument for argument
pub fn download(
    url: &str,
    part: &Path,
    expected_size: u64,
    expected_sha256: &str,
    attempts: u32,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(&LogEvent),
    stop: &StopToken,
) -> Result<(), NetError> {
    download_tuned(
        url,
        part,
        expected_size,
        expected_sha256,
        attempts,
        progress,
        log,
        stop,
        Tuning::DOWNLOAD,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn download_tuned(
    url: &str,
    part: &Path,
    expected_size: u64,
    expected_sha256: &str,
    attempts: u32,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(&LogEvent),
    stop: &StopToken,
    tuning: Tuning,
) -> Result<(), NetError> {
    if let Some(parent) = part.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut hash = Sha256::new();
    let mut done = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if done > expected_size {
        done = 0;
    }
    if done > 0 {
        log(&LogEvent::Resume {
            done,
            total: expected_size,
        });
        hash_existing(part, done, &mut hash, stop)?;
    }

    let watch = Watch::new(stop, true);
    let mut policy = RetryPolicy::new(attempts);
    let last: Result<(), NetError> = loop {
        if done == expected_size {
            break Ok(());
        }
        let changes = watch.changes();
        let result = attempt(
            url,
            part,
            expected_size,
            &mut hash,
            &mut done,
            progress,
            stop,
            policy.http2(),
            &watch,
            tuning,
        );
        if stop.is_stopped() {
            return Err(NetError::Canceled);
        }
        if result.is_ok() && done == expected_size {
            break Ok(());
        }
        let error = result.err().unwrap_or(NetError::Incomplete);
        let observed = NetworkObservation {
            changed: watch.changes() != changes,
            lost: watch.lost(),
            offline: watch.offline(),
        };
        let decision = policy.after_failure(observed);
        if decision.network_changed {
            log(&LogEvent::NetworkChanged);
        }
        let pause = match decision.action {
            Action::GiveUp => break Err(error),
            Action::RetryNow => continue,
            Action::RetryAfter(pause) => pause,
        };
        if let Some((attempt, attempts)) = decision.retry {
            log(&LogEvent::Retry {
                attempt,
                attempts,
                error,
            });
        }
        if decision.network_wait {
            log(&LogEvent::NetworkWait);
        }
        watch.pause(pause / tuning.pause_divisor.max(1));
        if stop.is_stopped() {
            return Err(NetError::Canceled);
        }
    };
    last?;

    let actual = hex(&hash.finalize());
    if actual != expected_sha256 {
        let _ = fs::remove_file(part); // a damaged file must not be resumed
        return Err(NetError::ShaMismatch {
            expected: expected_sha256.to_owned(),
            actual,
        });
    }
    Ok(())
}

/// One request of [`fetch_text`]; `network` false: the server answered (a status, a body too
/// large), so trying again changes nothing.
#[allow(clippy::too_many_arguments)]
fn fetch_once(
    url: &str,
    limit: usize,
    stop: &StopToken,
    connect_ms: u32,
    io_ms: u32,
    http2: bool,
    watch: &Watch,
    network: &mut bool,
) -> Result<Vec<u8>, NetError> {
    *network = true;
    let http = open(url, "GET", 0, connect_ms, io_ms, http2, watch);
    if stop.is_stopped() {
        return Err(NetError::Canceled);
    }
    let http = http?;
    if http.status != 200 {
        *network = false;
        return Err(NetError::StatusUrl {
            status: http.status,
            url: url.to_owned(),
        });
    }
    let mut body = Vec::new();
    read_body(&http.request, stop, |data| {
        if body.len() + data.len() > limit {
            *network = false;
            return Err(NetError::TooLarge);
        }
        body.extend_from_slice(data);
        Ok(())
    })?;
    Ok(body)
}

/// A small resource (the release manifest, its catalog, a GitHub API answer) of at most `limit`
/// bytes, returned as received (UTF-8 for those). `connect_ms`: name lookup and connection
/// ([`FETCH_CONNECT_MS`] by default); `io_ms`: each send and receive ([`FETCH_IO_MS`]). After a
/// network error it is asked once more over HTTP/1.1 ([`FetchPolicy`]). A stop request ends a
/// blocked request at once.
pub fn fetch_text(url: &str, limit: usize, stop: &StopToken, connect_ms: u32, io_ms: u32) -> Result<Vec<u8>, NetError> {
    let watch = Watch::new(stop, false);
    let mut policy = FetchPolicy::new();
    let mut last = None;
    let mut error = NetError::Canceled;
    while let Some(http2) = policy.next(last) {
        let mut network = false;
        match fetch_once(url, limit, stop, connect_ms, io_ms, http2, &watch, &mut network) {
            Ok(body) => return Ok(body),
            Err(e) => {
                last = Some(FetchFailure {
                    network,
                    stopped: stop.is_stopped(),
                });
                error = e;
            }
        }
    }
    Err(error)
}

/// SHA-256 of a file (lower-case hex); `progress(done, size)` after each MiB.
pub fn hash_file(file: &Path, progress: &mut dyn FnMut(u64, u64), stop: &StopToken) -> Result<String, NetError> {
    let size = fs::metadata(file)
        .map_err(|e| file_error(FileOp::Open, file, &e))?
        .len();
    let mut input = open_for_reading(file).map_err(|e| file_error(FileOp::Open, file, &e))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        if stop.is_stopped() {
            return Err(NetError::Canceled);
        }
        let read = input
            .read(&mut buffer)
            .map_err(|e| file_error(FileOp::Read, file, &e))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        done += read as u64;
        progress(done, size);
    }
    Ok(hex(&hash.finalize()))
}

/// Short time-outs and pauses for the tests against a local server.
#[cfg(test)]
pub(crate) const TEST_TUNING: Tuning = Tuning {
    connect_ms: 5_000,
    io_ms: 5_000,
    pause_divisor: 100,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_digest() {
        assert_eq!(
            hex(&Sha256::digest(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hash_file_and_hash_existing_agree() {
        let dir = std::env::temp_dir().join(format!("wsa-net-hash-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.bin");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(&path, &data).unwrap();
        let mut calls = 0;
        let digest = hash_file(
            &path,
            &mut |done, total| {
                calls += 1;
                assert!(done <= total && total == data.len() as u64);
            },
            &StopToken::never(),
        )
        .unwrap();
        assert_eq!(digest, hex(&Sha256::digest(&data)));
        assert_eq!(calls, 3);
        let mut partial = Sha256::new();
        hash_existing(&path, 1_500_000, &mut partial, &StopToken::never()).unwrap();
        partial.update(&data[1_500_000..]);
        assert_eq!(hex(&partial.finalize()), digest);
        // Asking more bytes than the file has fails as a read error.
        assert!(matches!(
            hash_existing(&path, 4_000_000, &mut Sha256::new(), &StopToken::never()),
            Err(NetError::File { op: FileOp::Read, .. })
        ));
        assert!(matches!(
            hash_file(&dir.join("missing"), &mut |_, _| {}, &StopToken::never()),
            Err(NetError::File { op: FileOp::Open, .. })
        ));
        let stopped = wsa_hyperv::StopSource::new();
        stopped.request_stop();
        assert_eq!(
            hash_file(&path, &mut |_, _| {}, &stopped.token()),
            Err(NetError::Canceled)
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
