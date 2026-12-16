// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Every bound this crate puts on untrusted input, in one place. The defaults match the C++
//! (`legacy/src/apk/Zip.{h,cpp}`, `legacy/src/apk/Bundle.cpp`) or are stricter where the C++ had
//! no bound; each field says where its value comes from.

/// Bounds for reading ZIP archives and the APKs in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Entries in one central directory. C++ `kMaxEntries` (Zip.cpp): 200 000.
    pub max_entries: u64,
    /// Bytes of one central directory (read into memory whole). C++ Zip.cpp `256ULL << 20`.
    pub max_central_directory: u64,
    /// Bytes any one deflated entry may unpack to, and the size of an APK unpacked in memory
    /// from a container. C++ `kMaxInflated` (Zip.h): 1 GiB.
    pub max_inflated: u64,
    /// Bytes of `AndroidManifest.xml`. C++ `kMaxManifest` (Bundle.cpp): 16 MiB.
    pub max_manifest: u64,
    /// Bytes of `resources.arsc` (read only for the app's name). C++ `kMaxResources`
    /// (Bundle.cpp): 256 MiB.
    pub max_resources: u64,
    /// Bytes of an `.xapk`'s `manifest.json`. C++ Bundle.cpp `4ULL << 20`.
    pub max_json: u64,
    /// Declared size / compressed size of a deflated entry. New (the C++ trusted the declared
    /// size and allocated it up front). Deflate cannot expand by more than 1032:1 (a 258-byte
    /// match per 2-bit code), so the default refuses only sizes no valid stream can have.
    pub max_ratio: u64,
    /// Bytes allowed on top of `compressed * max_ratio`, for tiny entries (block headers make
    /// the ratio meaningless below a few bytes). New: 4 KiB.
    pub ratio_slack: u64,
    /// Bytes unpacked in all, while one [`Bundle`](crate::Bundle) is opened (every inner APK
    /// unpacked in memory, every manifest, `resources.arsc`, `manifest.json`). New: 8 GiB,
    /// twice Google Play's 4 GB cap on an app's APKs for one device, so it only stops archives
    /// built to make the reader spin.
    pub max_total_inflated: u64,
    /// Check each entry's CRC-32 after reading it. New (the C++ did not); Android's
    /// libziparchive checks it when it extracts an entry, so a mismatch would fail there too.
    pub verify_crc: bool,
}

impl Limits {
    /// The defaults described on each field.
    pub const DEFAULT: Self = Self {
        max_entries: 200_000,
        max_central_directory: 256 << 20,
        max_inflated: 1 << 30,
        max_manifest: 16 << 20,
        max_resources: 256 << 20,
        max_json: 4 << 20,
        max_ratio: 1032,
        ratio_slack: 4096,
        max_total_inflated: 8 << 30,
        verify_crc: true,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
