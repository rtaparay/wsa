// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Errors and log lines of the downloader, as ids of the string table with their arguments: the
//! C++ (`legacy/src/net/Downloader.cpp`) built the localized text at once with `Text::Get` /
//! `Text::Format` / `ErrorText`; here [`NetError::message`] and [`LogEvent::message`] build it with
//! the caller's [`Catalog`], and `Display` gives the English text.
use std::fmt;
use std::path::PathBuf;

use wsa_lang::ids::{
    IDS_CANCELED, IDS_CTX_CONNECT, IDS_CTX_CREATE, IDS_CTX_DOWNLOADING, IDS_CTX_INVALID_URL, IDS_CTX_OPEN,
    IDS_CTX_READ, IDS_CTX_REQUEST, IDS_CTX_STATUS, IDS_CTX_WRITE, IDS_DOWNLOAD_TOO_LARGE, IDS_HTTP_STATUS,
    IDS_HTTP_STATUS_URL, IDS_HTTPS_ONLY, IDS_INCOMPLETE, IDS_LOG_NETWORK_CHANGED, IDS_LOG_NETWORK_WAIT, IDS_LOG_RESUME,
    IDS_LOG_RETRY, IDS_SHA_MISMATCH,
};
use wsa_lang::{Catalog, English};

/// The step of a request that failed with a Win32 / WinHTTP error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// `WinHttpConnect` (IDS_CTX_CONNECT, "Connecting").
    Connect,
    /// `WinHttpSendRequest` / `WinHttpReceiveResponse` (IDS_CTX_REQUEST).
    Request,
    /// The status code (IDS_CTX_STATUS).
    Status,
    /// Reading the body (IDS_CTX_DOWNLOADING).
    Downloading,
    /// A WinHTTP call named as is: `WinHttpOpen`, `WinHttpOpenRequest`.
    Api(&'static str),
}

/// A file operation that failed (IDS_CTX_OPEN / READ / CREATE / WRITE with the path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOp {
    /// "Opening {}".
    Open,
    /// "Reading {}".
    Read,
    /// "Creating {}".
    Create,
    /// "Writing {}".
    Write,
}

/// Why a download or a fetch failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NetError {
    /// The stop was requested (IDS_CANCELED).
    Canceled,
    /// `WinHttpCrackUrl` refused the address (IDS_CTX_INVALID_URL + the error code).
    InvalidUrl {
        /// Win32 error code.
        code: u32,
    },
    /// Not `https://`, and not `http://` to this computer (IDS_HTTPS_ONLY).
    HttpsOnly,
    /// A WinHTTP step failed with `code` (`ErrorText`).
    Http {
        /// The step.
        step: Step,
        /// Win32 / WinHTTP error code (12002 = time-out, ...).
        code: u32,
    },
    /// A file operation failed with `code`.
    File {
        /// What was done.
        op: FileOp,
        /// On which file.
        path: PathBuf,
        /// Win32 error code (0 when the system gave none, e.g. a short read).
        code: u32,
    },
    /// The server answered an unexpected status (IDS_HTTP_STATUS).
    Status {
        /// The HTTP status.
        status: u32,
    },
    /// A fetch got a status other than 200 (IDS_HTTP_STATUS_URL).
    StatusUrl {
        /// The HTTP status.
        status: u32,
        /// The address asked for.
        url: String,
    },
    /// More bytes than expected or than the limit (IDS_DOWNLOAD_TOO_LARGE).
    TooLarge,
    /// The server ended the body early (IDS_INCOMPLETE).
    Incomplete,
    /// The finished file has another SHA-256; it was deleted (IDS_SHA_MISMATCH).
    ShaMismatch {
        /// Expected digest.
        expected: String,
        /// Digest of the file received.
        actual: String,
    },
}

impl NetError {
    /// The text in the language of `catalog`.
    #[must_use]
    pub fn message(&self, catalog: &Catalog<'_>) -> String {
        match self {
            Self::Canceled => catalog.get(IDS_CANCELED).into_owned(),
            Self::InvalidUrl { code } => error_text(catalog, &catalog.get(IDS_CTX_INVALID_URL), *code),
            Self::HttpsOnly => catalog.get(IDS_HTTPS_ONLY).into_owned(),
            Self::Http { step, code } => {
                let what = match step {
                    Step::Connect => catalog.get(IDS_CTX_CONNECT).into_owned(),
                    Step::Request => catalog.get(IDS_CTX_REQUEST).into_owned(),
                    Step::Status => catalog.get(IDS_CTX_STATUS).into_owned(),
                    Step::Downloading => catalog.get(IDS_CTX_DOWNLOADING).into_owned(),
                    Step::Api(name) => (*name).to_owned(),
                };
                error_text(catalog, &what, *code)
            }
            Self::File { op, path, code } => {
                let id = match op {
                    FileOp::Open => IDS_CTX_OPEN,
                    FileOp::Read => IDS_CTX_READ,
                    FileOp::Create => IDS_CTX_CREATE,
                    FileOp::Write => IDS_CTX_WRITE,
                };
                error_text(catalog, &catalog.format(id, &[&path.display()]), *code)
            }
            Self::Status { status } => catalog.format(IDS_HTTP_STATUS, &[status]),
            Self::StatusUrl { status, url } => catalog.format(IDS_HTTP_STATUS_URL, &[status, url]),
            Self::TooLarge => catalog.get(IDS_DOWNLOAD_TOO_LARGE).into_owned(),
            Self::Incomplete => catalog.get(IDS_INCOMPLETE).into_owned(),
            Self::ShaMismatch { expected, actual } => catalog.format(IDS_SHA_MISMATCH, &[expected, actual]),
        }
    }

    /// True for [`NetError::Canceled`].
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        matches!(self, Self::Canceled)
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message(&english()))
    }
}

impl std::error::Error for NetError {}

/// A line [`crate::download`] logs (the C++ `LogFn` got the localized text).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogEvent {
    /// A partial file is continued (IDS_LOG_RESUME): bytes already here, of the whole.
    Resume {
        /// Bytes already in the file.
        done: u64,
        /// Size of the whole file.
        total: u64,
    },
    /// An attempt failed and another follows (IDS_LOG_RETRY).
    Retry {
        /// The failed attempt, from 1.
        attempt: u32,
        /// Attempts allowed.
        attempts: u32,
        /// Why it failed.
        error: NetError,
    },
    /// The network changed during the attempt (IDS_LOG_NETWORK_CHANGED).
    NetworkChanged,
    /// Windows reports no network; waiting for one (IDS_LOG_NETWORK_WAIT).
    NetworkWait,
}

impl LogEvent {
    /// The text in the language of `catalog`.
    #[must_use]
    pub fn message(&self, catalog: &Catalog<'_>) -> String {
        match self {
            Self::Resume { done, total } => {
                catalog.format(IDS_LOG_RESUME, &[&format_bytes(*done), &format_bytes(*total)])
            }
            Self::Retry {
                attempt,
                attempts,
                error,
            } => catalog.format(IDS_LOG_RETRY, &[attempt, attempts, &error.message(catalog)]),
            Self::NetworkChanged => catalog.get(IDS_LOG_NETWORK_CHANGED).into_owned(),
            Self::NetworkWait => catalog.get(IDS_LOG_NETWORK_WAIT).into_owned(),
        }
    }
}

impl fmt::Display for LogEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message(&english()))
    }
}

fn english() -> Catalog<'static> {
    Catalog::english_only(English::builtin())
}

/// `ErrorText` of `legacy/src/support/Common.cpp`: "<what>: <system message> (code <n>)".
fn error_text(catalog: &Catalog<'_>, what: &str, code: u32) -> String {
    wsa_win::error::error_text_in(catalog, what, code)
}

/// `FormatBytes` of `legacy/src/support/Common.cpp`: "512.0 KB", "1.5 MB", "2.00 GB".
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)] // display only
    let b = bytes as f64;
    if bytes >= 1 << 30 {
        format!("{:.2} GB", b / (MIB * 1024.0))
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", b / MIB)
    } else {
        format!("{:.1} KB", b / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_texts() {
        assert_eq!(NetError::Canceled.to_string(), "Canceled.");
        assert_eq!(
            NetError::HttpsOnly.to_string(),
            "Only https:// addresses are supported (http:// only for localhost)."
        );
        assert_eq!(
            NetError::Status { status: 503 }.to_string(),
            "The server answered HTTP 503."
        );
        assert_eq!(
            NetError::StatusUrl {
                status: 404,
                url: "https://x/m.json".into()
            }
            .to_string(),
            "The server answered HTTP 404 for https://x/m.json."
        );
        assert_eq!(
            NetError::ShaMismatch {
                expected: "aa".into(),
                actual: "bb".into()
            }
            .to_string(),
            "SHA-256 mismatch (expected aa, got bb) - the download was discarded."
        );
        assert_eq!(NetError::Incomplete.to_string(), "The download is incomplete.");
        assert_eq!(
            NetError::TooLarge.to_string(),
            "The server sent more data than expected."
        );
    }

    #[test]
    fn error_text_shape() {
        let timeout = NetError::Http {
            step: Step::Request,
            code: 12002,
        }
        .to_string();
        assert!(timeout.starts_with("Sending the request: "), "{timeout}");
        assert!(timeout.ends_with("(code 12002)"), "{timeout}");
        let api = NetError::Http {
            step: Step::Api("WinHttpOpen"),
            code: 0x8007_0005,
        }
        .to_string();
        assert!(
            api.starts_with("WinHttpOpen: ") && api.ends_with("(code 0x80070005)"),
            "{api}"
        );
        let file = NetError::File {
            op: FileOp::Write,
            path: "C:\\x\\a.part".into(),
            code: 5,
        }
        .to_string();
        assert!(
            file.starts_with("Writing C:\\x\\a.part: ") && file.ends_with("(code 5)"),
            "{file}"
        );
    }

    #[test]
    fn log_texts() {
        assert_eq!(
            LogEvent::Resume {
                done: 3 << 20,
                total: 5 << 30
            }
            .to_string(),
            "Continuing a download: 3.0 MB of 5.00 GB already here."
        );
        assert_eq!(
            LogEvent::Retry {
                attempt: 1,
                attempts: 5,
                error: NetError::Incomplete
            }
            .to_string(),
            "Attempt 1 of 5 failed: The download is incomplete. - trying again."
        );
        assert!(LogEvent::NetworkChanged.to_string().starts_with("The network changed"));
        assert!(LogEvent::NetworkWait.to_string().starts_with("No network"));
    }

    #[test]
    fn bytes() {
        assert_eq!(format_bytes(0), "0.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1 << 20), "1.0 MB");
        assert_eq!(format_bytes((1 << 30) + (1 << 29)), "1.50 GB");
    }
}
