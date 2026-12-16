// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WN::Cli::SourceUrl` (`legacy/src/app/Cli.cpp`): the manifest URL of a `--source` value. The
//! addresses come from `wsa_manifest::sources` (the project moved to `rtaparay/wsa`; the C++ in
//! `legacy/` still names `wesmar/wsa-next`).

use crate::args::lower;
use wsa_manifest::sources;

/// `local` (or empty), `mirror`, `github` (any case), or the value itself: the URL of a
/// `manifest.json`.
#[must_use]
pub fn source_url(source: &str) -> String {
    match lower(source).as_str() {
        "github" => sources::github_manifest_url(),
        "mirror" => sources::MIRROR_MANIFEST.to_owned(),
        "local" | "" => sources::LOCAL_MANIFEST.to_owned(),
        _ => source.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        assert_eq!(source_url("GitHub"), sources::github_manifest_url());
        assert_eq!(source_url("MIRROR"), sources::MIRROR_MANIFEST);
        assert_eq!(source_url("local"), sources::LOCAL_MANIFEST);
        assert_eq!(source_url(""), sources::LOCAL_MANIFEST);
        assert_eq!(source_url("https://Example.org/M.json"), "https://Example.org/M.json");
    }
}
