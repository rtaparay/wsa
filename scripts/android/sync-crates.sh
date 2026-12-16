#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Copies the sources of a portable crate of this repository for Soong: crates/wsa-proto (Android.bp beside
# this script) and crates/wsa-nci (wsa_x86_64/nfc/rust/wsa-nci).
#
# Usage: sync-crates.sh <crate dir> <destination src dir>
# The copies have LF line endings. A file that did not change is left alone, so Soong does not build it
# again.
set -euo pipefail

CRATE=${1:?crate dir}
DST=${2:?destination}

[[ -f $CRATE/src/lib.rs ]] || { echo "$CRATE/src/lib.rs is missing" >&2; exit 1; }
# Soong runs no build scripts, and the crate must build without any other one.
[[ ! -e $CRATE/build.rs ]] || { echo "$CRATE has a build.rs: Soong cannot run it" >&2; exit 1; }

put() {  # put <file> : standard input, if it differs
    local new
    new=$(mktemp)
    cat > "$new"
    if ! cmp -s "$new" "$1"; then cp "$new" "$1"; chmod 0644 "$1"; fi
    rm -f "$new"
}

mkdir -p "$DST"
for file in "$DST"/*.rs; do  # modules the crate no longer has
    [[ -f $CRATE/src/$(basename "$file") ]] || rm -f "$file"
done
for file in "$CRATE"/src/*.rs; do
    tr -d '\r' < "$file" | put "$DST/$(basename "$file")"
done
