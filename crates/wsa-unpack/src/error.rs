// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Why unpacking stopped. `Display` gives the C++ (English) messages; the caller adds which
//! component it was.

use std::{fmt, io};

#[derive(Debug)]
#[non_exhaustive]
pub enum UnpackError {
    /// Reading the input or writing through the sink failed.
    Io(io::Error),
    /// The compressed data is damaged (decoder message).
    Zstd(String),
    /// The compressed data ends inside a frame (or there is none).
    ZstdTruncated,
    /// A frame asks for a larger window than allowed (2 GiB: `--long=31`).
    WindowTooLarge { requested: u64, max: u64 },
    /// The caller's progress callback asked to stop.
    Canceled,
    /// More bytes came out than the manifest says (`limit`).
    TooLarge { limit: u64 },
    /// A file came out with another size than the manifest says.
    SizeMismatch { actual: u64, expected: u64 },
    /// A file came out with another SHA-256 than the manifest says.
    DigestMismatch,
    /// A tar header fails its checksum.
    TarChecksum,
    /// A tar number field does not fit 64 bits.
    TarNumber,
    /// A pax or GNU long-name record is larger than 1 MiB.
    TarExtendedHeader,
    /// The tar ends inside a header or a file.
    TarTruncated,
    /// An entry other than a regular file or a folder (links, devices, FIFOs, sparse files ...).
    TarEntryType(u8),
    /// A path that could leave the folder or that Windows would not keep as written.
    TarUnsafePath(String),
    /// The same file twice (Windows compares names without case), or a file named like another
    /// file's staged `<name>.new`.
    StagingConflict(String),
}

impl fmt::Display for UnpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnpackError::Io(e) => write!(f, "{e}"),
            UnpackError::Zstd(e) => write!(f, "Damaged compressed data ({e})."),
            UnpackError::ZstdTruncated => f.write_str("The compressed data ends too early."),
            UnpackError::WindowTooLarge { requested, max } => {
                write!(
                    f,
                    "Damaged compressed data (window of {requested} bytes, at most {max})."
                )
            }
            UnpackError::Canceled => f.write_str("Canceled."),
            UnpackError::TooLarge { limit } => {
                write!(
                    f,
                    "The component is larger after unpacking than the release says ({limit} bytes)."
                )
            }
            UnpackError::SizeMismatch { actual, expected } => {
                write!(
                    f,
                    "The component has {actual} bytes after unpacking instead of {expected}."
                )
            }
            UnpackError::DigestMismatch => {
                f.write_str("The component does not match the release after unpacking (SHA-256).")
            }
            UnpackError::TarChecksum => f.write_str("Damaged archive (header checksum)."),
            UnpackError::TarNumber => f.write_str("Damaged archive (header number)."),
            UnpackError::TarExtendedHeader => f.write_str("Damaged archive (extended header)."),
            UnpackError::TarTruncated => f.write_str("The archive ends too early."),
            UnpackError::TarEntryType(t) => {
                write!(
                    f,
                    "The archive holds an unsupported entry (type {}).",
                    char::from(*t).escape_default()
                )
            }
            UnpackError::TarUnsafePath(p) => write!(f, "The archive holds an unsafe path: {p}"),
            UnpackError::StagingConflict(p) => write!(f, "The release writes {p} twice."),
        }
    }
}

impl std::error::Error for UnpackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            UnpackError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for UnpackError {
    /// Errors raised inside `Read`/`Write` adapters travel as an `io::Error` wrapping an
    /// `UnpackError`: unwrapped here.
    fn from(e: io::Error) -> Self {
        if !e.get_ref().is_some_and(|inner| inner.is::<UnpackError>()) {
            return UnpackError::Io(e);
        }
        let kind = e.kind();
        match e.into_inner().map(|inner| inner.downcast::<UnpackError>()) {
            Some(Ok(inner)) => *inner,
            // Not reached: checked above.
            Some(Err(other)) => UnpackError::Io(io::Error::new(kind, other)),
            None => UnpackError::Io(kind.into()),
        }
    }
}

impl From<UnpackError> for io::Error {
    fn from(e: UnpackError) -> Self {
        match e {
            UnpackError::Io(e) => e,
            other => io::Error::other(other),
        }
    }
}
