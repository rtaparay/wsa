#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Checks the Rust daemons without an AOSP tree (android/device/wsa/common/rust/README.md): what Soong would compile, with the same
# rustc version, edition and lints. Soong does not use this script.
#
# Usage: check-daemons.sh <work dir> [crate dir...]
#   work dir    a copy of the sources (wsa-proto and wsa-nci as Soong gets them) and the build output go there
#   crate dir   relative to android/device/wsa (default: every directory with a Cargo.toml)
# Environment:
#   TOOLCHAIN   rustup toolchain (default 1.81.0, AOSP android-15.0.0_r36's version), with the
#               targets x86_64-linux-android and/or aarch64-linux-android
#   TARGETS     targets to check (default: both)
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
DEVICE=$REPO/android/device/wsa
WORK=${1:?work dir}
shift
mkdir -p "$WORK"
WORK=$(cd "$WORK" && pwd)
read -ra TARGETS <<< "${TARGETS:-x86_64-linux-android aarch64-linux-android}"

rm -rf "$WORK/android" "$WORK/crates"
mkdir -p "$WORK/android/device/wsa"
(cd "$DEVICE" && find . -path '*/rust/*' -type f -not -path '*/target/*' -not -name Cargo.lock -print0 |
    tar --null -T - -cf -) | tar -C "$WORK/android/device/wsa" -xf -
for crate in wsa-proto wsa-nci; do
    bash "$HERE/sync-crates.sh" "$REPO/crates/$crate" "$WORK/crates/$crate/src"
    # The repository's manifest inherits from its workspace, which rustc 1.81 does not know.
    printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n' "$crate" > "$WORK/crates/$crate/Cargo.toml"
done

crates=("$@")
if [[ ${#crates[@]} -eq 0 ]]; then
    mapfile -t crates < <(cd "$DEVICE" && find . -name Cargo.toml -path '*/rust/*' -printf '%h\n' | sort)
fi
export RUSTFLAGS="-D warnings -D missing-docs -D unsafe_op_in_unsafe_fn"  # rust/config/lints.go
cd "$WORK"  # outside the repository's rust-toolchain.toml
for crate in "${crates[@]}"; do
    for target in "${TARGETS[@]}"; do
        echo "== $crate ($target)"
        cargo "+${TOOLCHAIN:-1.81.0}" check --quiet --target "$target" --target-dir "$WORK/target" \
            --manifest-path "android/device/wsa/$crate/Cargo.toml"
    done
done
echo "all checked"
