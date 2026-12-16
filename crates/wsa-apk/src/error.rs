// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The crate's error type. `Display` gives the English text the C++ app shows
//! (`legacy/src/resources/lang/en.rc`, `IDS_APK_*`), so the CLI can print it unchanged; the
//! variant (and, for a damaged ZIP, the [`ZipDefect`]) says exactly what was wrong.

use std::fmt;
use std::io;

/// What exactly is wrong with a ZIP archive. All of these show as `IDS_APK_BAD_ZIP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ZipDefect {
    /// Shorter than an end of central directory record.
    TooSmall,
    /// No end of central directory record whose comment reaches the end of the data.
    NoEndRecord,
    /// The ZIP64 locator or end record is missing or damaged.
    BadZip64,
    /// More entries than [`Limits::max_entries`](crate::Limits::max_entries).
    TooManyEntries,
    /// A central directory larger than [`Limits::max_central_directory`](crate::Limits::max_central_directory).
    DirectoryTooLarge,
    /// The central directory lies outside the data or overlaps the end record.
    DirectoryOutOfBounds,
    /// A central directory header is cut short or has a bad signature.
    BadCentralHeader,
    /// Two entries with the same name (Android's libziparchive refuses these too).
    DuplicateName,
    /// Two entries' bytes overlap (the "overlapping files" zip bomb), or an entry runs into the
    /// central directory.
    OverlappingEntries,
    /// A local header is missing, has a bad signature, or names another file than the central
    /// directory says.
    BadLocalHeader,
    /// An entry's data runs past the end of the archive (or of its slot).
    EntryOutOfBounds,
    /// A stored entry whose compressed and uncompressed sizes differ.
    StoredSizeMismatch,
    /// The declared size is more than deflate can produce from the compressed size
    /// ([`Limits::max_ratio`](crate::Limits::max_ratio)).
    CompressionRatio,
    /// The deflate stream is corrupt, cut short, or unpacks to another size than declared.
    BadDeflate,
    /// The unpacked bytes do not match the entry's CRC-32.
    CrcMismatch,
    /// The data ended before a structure the archive points at.
    Truncated,
    /// A part names an entry the archive does not have.
    MissingEntry,
}

impl fmt::Display for ZipDefect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::TooSmall => "too small to be a ZIP archive",
            Self::NoEndRecord => "no end of central directory record",
            Self::BadZip64 => "damaged ZIP64 end record",
            Self::TooManyEntries => "too many entries",
            Self::DirectoryTooLarge => "central directory too large",
            Self::DirectoryOutOfBounds => "central directory out of bounds",
            Self::BadCentralHeader => "damaged central directory header",
            Self::DuplicateName => "two entries with the same name",
            Self::OverlappingEntries => "overlapping entries",
            Self::BadLocalHeader => "damaged local header",
            Self::EntryOutOfBounds => "entry data out of bounds",
            Self::StoredSizeMismatch => "stored entry with two sizes",
            Self::CompressionRatio => "declared size impossible for its compressed size",
            Self::BadDeflate => "damaged deflate data",
            Self::CrcMismatch => "CRC-32 mismatch",
            Self::Truncated => "truncated",
            Self::MissingEntry => "no such entry",
        };
        f.write_str(text)
    }
}

/// Everything that can go wrong reading an app file.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Reading the underlying file or stream failed (not a short read: that is
    /// [`ZipDefect::Truncated`]).
    Io(io::Error),
    /// `IDS_APK_BAD_ZIP`.
    Zip(ZipDefect),
    /// `IDS_APK_TOO_BIG`: the entry unpacks to more than the limit for its use.
    TooBig { entry: String },
    /// `IDS_APK_NO_MANIFEST`.
    NoManifest,
    /// `IDS_APK_BAD_MANIFEST`.
    BadManifest,
    /// `IDS_APK_NO_BASE`.
    NoBase,
    /// `IDS_APK_OTHER_PACKAGE`: a split of another app.
    OtherPackage { entry: String, package: String },
    /// `IDS_APK_NO_ARM64` (only when inspecting for an ARM64 host).
    NoArm64,
    /// An APK inside a container could not be read: the C++ shows `"<entry>: <error>"`.
    InnerApk { entry: String, source: Box<Error> },
    /// An unpack-everything budget ([`Limits::max_total_inflated`](crate::Limits::max_total_inflated))
    /// was used up; shows as `IDS_APK_TOO_BIG` for the entry that crossed it.
    BudgetExceeded { entry: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Zip(_) => {
                f.write_str("The file is not an Android app or it is damaged (not a readable ZIP archive).")
            }
            Self::TooBig { entry } | Self::BudgetExceeded { entry } => {
                write!(f, "{entry} is compressed and too large to unpack here.")
            }
            Self::NoManifest => f.write_str("The file holds no Android app (no AndroidManifest.xml)."),
            Self::BadManifest => f.write_str("The app's AndroidManifest.xml cannot be read."),
            Self::NoBase => f.write_str("The file holds only parts of an app (split APKs), without its base APK."),
            Self::OtherPackage { entry, package } => write!(f, "{entry} belongs to another app ({package})."),
            Self::NoArm64 => {
                f.write_str("This app has no native code for ARM64. Choose a package that includes arm64-v8a.")
            }
            Self::InnerApk { entry, source } => write!(f, "{entry}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::InnerApk { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<ZipDefect> for Error {
    fn from(d: ZipDefect) -> Self {
        Self::Zip(d)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // A short read is the archive pointing past its own end, as in the C++ (ReadAt -> Damaged).
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Self::Zip(ZipDefect::Truncated)
        } else {
            Self::Io(e)
        }
    }
}

impl Error {
    /// The ZIP defect behind this error, looking through [`Error::InnerApk`].
    #[must_use]
    pub fn zip_defect(&self) -> Option<ZipDefect> {
        match self {
            Self::Zip(d) => Some(*d),
            Self::InnerApk { source, .. } => source.zip_defect(),
            _ => None,
        }
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
