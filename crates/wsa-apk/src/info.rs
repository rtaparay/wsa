// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The text of the CLI's `apk-info <file>` (`legacy/src/app/Cli.cpp`, `args.command == L"apk-info"`),
//! as a pure function so the Rust CLI prints it byte for byte as the C++ did.

use crate::bundle::BundleInfo;

/// Sizes as the C++ `FormatBytes` (`legacy/src/support/Common.cpp`): `1.23 GB`, `4.5 MB`,
/// `0.9 KB` (binary units, always KB below 1 MiB).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (MIB * 1024.0))
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

/// What `apk-info` prints for an app file, every line ending in `\n`:
///
/// ```text
/// Name      <label>
/// Package   <package>
/// Version   <versionName> (<versionCode>)
///   <part name, 40 wide>      <size, 12 wide right>  <entry, or "(the file)">
/// ```
#[must_use]
pub fn apk_info_text(info: &BundleInfo) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "Name      {}\nPackage   {}\nVersion   {} ({})\n",
        info.label, info.package, info.version_name, info.version_code
    );
    for part in &info.parts {
        let _ = writeln!(
            out,
            "  {:<40} {:>12}  {}",
            part.name,
            format_bytes(part.size),
            part.entry.as_deref().unwrap_or("(the file)")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn sizes() {
        assert_eq!(format_bytes(0), "0.0 KB");
        assert_eq!(format_bytes(1280), "1.2 KB"); // a tie rounds to even, as std::format does
        assert_eq!(format_bytes(1 << 20), "1.0 MB");
        assert_eq!(format_bytes((1 << 20) - 1), "1024.0 KB");
        assert_eq!(format_bytes(3 << 30), "3.00 GB");
        assert_eq!(format_bytes(1_500_000_000), "1.40 GB");
    }
}
