#!/usr/bin/env bash
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Package a WSA-Rust release: every component as one zstd stream plus manifest.json, the file the
# installer (WSA-Rust.exe) reads. See src/core/Manifest.h for the format.
#
# Usage: package-release.sh --images <dir> --wsa <dir> --initrd <file> --out <dir> --version <v>
#                           [--kernel <file>] [--android <text>] [--variant <text>] [--base-url <url>] [--wsapatch <file>]
#                           [--overlay <dir>] [--arch x64|arm64] [--vendor-audio <file>] [--kernelsu "<tag> <version>"]
#   --images    folder with system.vhdx, system_ext.vhdx and product.vhdx (scripts/android/build.sh output)
#   --wsa       unpacked WSA 2407 package (AppxManifest.xml, WsaClient\, vendor.vhdx, Tools\kernel ...)
#   --initrd    the initrd to boot with (scripts/android/make_stock_initrd.sh)
#   --kernel    kernel from the same build as system_ext (defaults to <wsa>/Tools/kernel)
#   --out       output folder (manifest.json and the .zst files)
#   --base-url  prefix for the component URLs in the manifest (default: relative to the manifest)
#   --overlay   folder of files that replace files of the same name in the Windows package, such as
#               the host graphics libraries built from source (ANGLE, Vulkan loader); each must
#               replace an existing file, and its SHA256SUMS.txt must match
#   --arch      processor family of the images (default x64); written to the manifest as "arch" for
#               arm64, so that WSA-Rust for one family refuses a release built for the other
#   --vendor-audio  arm64: AOSP's android.hardware.audio.service built 64-bit, put into Microsoft's
#               vendor image in place of its 32-bit one (see the vendor section below)
#   --kernelsu  the KernelSU-Next release of kernelsu.ko in the images (kernel/build-kernel.sh writes
#               it to kernelsu.txt, e.g. "v3.4.2 33355"); written to the manifest as "kernelsu", so
#               that WSA-Rust offers KernelSU-Next mode and fetches that release's manager. Without
#               it the mode is not offered for the release.
#
# Unchanged components keep their file: a .zst whose source has not changed since the last run
# (same size and SHA-256 recorded in <out>/.sources) is not compressed again.
set -euo pipefail

IMAGES= WSA= INITRD= KERNEL= OUT= VERSION= ANDROID="Android 15" VARIANT="Google Play" BASE_URL= WSAPATCH= OVERLAY= ARCH=x64 VENDOR_AUDIO= KERNELSU=
while [[ $# -gt 0 ]]; do
    case $1 in
        --images) IMAGES=$2; shift 2 ;;
        --wsa) WSA=$2; shift 2 ;;
        --initrd) INITRD=$2; shift 2 ;;
        --kernel) KERNEL=$2; shift 2 ;;
        --out) OUT=$2; shift 2 ;;
        --version) VERSION=$2; shift 2 ;;
        --android) ANDROID=$2; shift 2 ;;
        --variant) VARIANT=$2; shift 2 ;;
        --base-url) BASE_URL=$2; shift 2 ;;
        --wsapatch) WSAPATCH=$2; shift 2 ;;
        --overlay) OVERLAY=$2; shift 2 ;;
        --arch) ARCH=$2; shift 2 ;;
        --vendor-audio) VENDOR_AUDIO=$2; shift 2 ;;
        --kernelsu) KERNELSU=$2; shift 2 ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
done
if [[ -n $KERNELSU && ! $KERNELSU =~ ^v[0-9][0-9.]*\ [0-9]+$ ]]; then
    echo "--kernelsu must be \"<tag> <version>\", e.g. \"v3.4.2 33355\"" >&2; exit 2
fi
for v in IMAGES WSA INITRD OUT VERSION; do
    [[ -n ${!v} ]] || { echo "--${v,,} is required" >&2; exit 2; }
done
[[ $ARCH == x64 || $ARCH == arm64 ]] || { echo "--arch must be x64 or arm64" >&2; exit 2; }
# A new USB-capable kernel must not silently fall back to an unrelated system_ext.
if [[ -n $KERNEL && ! -f $IMAGES/system_ext.vhdx.pair ]] &&
   grep -Fq '  vhci-hcd.ko' "$(dirname "$KERNEL")/SHA256SUMS" 2>/dev/null; then
    echo "missing system_ext.vhdx.pair for USB kernel" >&2; exit 2
fi
for tool in zstd tar sha256sum; do
    command -v $tool >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
log() { printf '[package] %s\n' "$*" >&2; }

mkdir -p "$OUT"
SOURCES=$OUT/.sources
touch "$SOURCES"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
COMPONENTS=()

# component <id> <kind> <target> <source file> [optional]
component() {
    local id=$1 kind=$2 target=$3 src=$4 optional=${5:-false}
    local zst="${target##*/}.zst"  # system.vhdx.zst, kernel.zst, initrd.img.zst
    [[ $kind == archive ]] && zst="$id.tar.zst"
    local size sum stamp
    size=$(stat -c %s "$src")
    sum=$(sha256sum "$src" | cut -d' ' -f1)
    if [[ -f $IMAGES/system_ext.vhdx.pair && ( $id == kernel || $id == system_ext ) ]]; then
        grep -Fxq "$sum  ${target##*/}" "$IMAGES/system_ext.vhdx.pair" ||
            { echo "$target does not match the system_ext kernel pair" >&2; exit 1; }
    fi
    stamp="$id $size $sum"
    if grep -qxF "$stamp" "$SOURCES" && [[ -f $OUT/$zst ]]; then
        log "$id: unchanged"
    else
        log "$id: compressing $(numfmt --to=iec "$size")"
        # A 2 GB window (--long=31, which the installer's decoder allows) for the best ratio.
        # Every worker holds its own job buffers, so four workers keep the memory of a
        # multi-gigabyte image well inside a 16 GB WSL; the ratio hardly depends on their number.
        zstd -q -19 --long=31 -T4 -f "$src" -o "$OUT/$zst.new"
        mv -f "$OUT/$zst.new" "$OUT/$zst"
        grep -v "^$id " "$SOURCES" > "$SOURCES.new" || true
        echo "$stamp" >> "$SOURCES.new"
        mv -f "$SOURCES.new" "$SOURCES"
    fi
    local packed packedSum
    packed=$(stat -c %s "$OUT/$zst")
    packedSum=$(sha256sum "$OUT/$zst" | cut -d' ' -f1)
    log "$id: $(numfmt --to=iec "$size") -> $(numfmt --to=iec "$packed")"
    # "sha256": the unpacked file as installed (disks and files). The manifest is signed, so the
    # installed Android images can be checked against the official release.
    COMPONENTS+=("$(printf '    {\n      "id": "%s",\n      "kind": "%s",\n      "target": "%s",\n      "url": "%s",\n      "packedSize": %s,\n      "packedSha256": "%s",\n      "size": %s,%s\n      "version": "%s"%s\n    }' \
        "$id" "$kind" "$target" "$BASE_URL$zst" "$packed" "$packedSum" "$size" \
        "$([[ $kind != archive ]] && printf '\n      "sha256": "%s",' "$sum")" "$VERSION" \
        "$([[ $optional == true ]] && printf ',\n      "optional": true')")")
}

# The Windows part: the package without the Android disks, the boot files (own components) and
# the scripts of the tools it was unpacked with. The tar is reproducible (sorted, fixed owner).
STAGE=$WORK/windows
mkdir -p "$STAGE"
(cd "$WSA" && find . -type f \
    ! -name '*.vhdx' ! -path './Tools/*' ! -name 'Install.ps1' ! -name 'Run.bat' ! -name 'MakePri.ps1' \
    ! -name 'makepri.exe' ! -name 'filelist.txt' ! -name 'upgrade-magisk.md' ! -name 'WSAPatch.exe' \
    ! -path './pri/*' ! -path './xml/*' -print0) |
    (cd "$WSA" && xargs -0 cp --parents -t "$STAGE")
[[ -f $STAGE/AppxManifest.xml ]] || { echo "no AppxManifest.xml in $WSA" >&2; exit 1; }
if [[ -n $OVERLAY ]]; then
    # Files built from source replace Microsoft's: checked against the overlay's own SHA256SUMS.txt,
    # and only files the package already has (a typo must not add a stray DLL next to WsaClient).
    [[ -f $OVERLAY/SHA256SUMS.txt ]] || { echo "no SHA256SUMS.txt in $OVERLAY" >&2; exit 1; }
    (cd "$OVERLAY" && sha256sum --check --quiet SHA256SUMS.txt) || { echo "overlay checksums do not match" >&2; exit 1; }
    while read -r _ name || [[ -n $name ]]; do  # also a last line without its end
        name=${name%$'\r'}  # a SHA256SUMS.txt written on Windows
        [[ -f $STAGE/$name ]] || { echo "overlay $name replaces nothing in the Windows package" >&2; exit 1; }
        cp "$OVERLAY/$name" "$STAGE/$name"
        log "windows: $name from $(basename "$OVERLAY")"
    done < "$OVERLAY/SHA256SUMS.txt"
fi
# WSA's device host ends itself on a virtiofs request it cannot read, and takes Android's network
# with it: the corruption callback returns instead (see the script).
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
log "windows: $(python3 "$(dirname "${BASH_SOURCE[0]}")/patch-wsldevicehost.py" "$STAGE/wsldevicehost.dll")"
tar --format=pax --sort=name --owner=0 --group=0 --numeric-owner --mtime='2024-07-01 00:00Z' \
    --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime -C "$STAGE" -cf "$WORK/windows.tar" .
# Metadata and the empty user data disk are part of Microsoft's package.
for disk in metadata userdata; do
    [[ -f $WSA/$disk.vhdx ]] && cp "$WSA/$disk.vhdx" "$WORK/$disk.vhdx"
done

# The vendor image as the WSA tools unpack it carries init.windows_x86_64.rc.backup (the original
# beside the patched init.windows_x86_64.rc, which also belongs to the radio user). init parses every
# file in /vendor/etc/init, so the backup ran Microsoft's early-init and fs actions a second time:
# mount_all twice (the second pass fails over the virtiofs shares), a second binfmt_misc mount, and
# duplicate service definitions. The cleaned image is kept in <out>/.vendor keyed by the input's
# SHA-256: VHDX files carry random GUIDs, and rebuilding it every run would change the vendor disk of
# every release and make every user download it again.
#
# ARM64 (Snapdragon X, whose Oryon cores run no 32-bit code, #24): Microsoft's vendor image has
# 32-bit-only services. The audio HAL service is replaced by AOSP's built 64-bit (--vendor-audio,
# device/wsa/wsa_arm64/wsa_arm64.mk), keeping its SELinux label, mode and owner; omx and cas have
# no 64-bit build here and are taken out (their init scripts and VINTF entries). Enable Codec2
# as the software codec path. Microsoft's build.prop otherwise hides every Codec2 component
# from MediaCodecList. The image is AOSP ext4 with shared blocks and almost no free space:
# it is grown, its blocks unshared, edited and shrunk again.
VENDOR=$WSA/vendor.vhdx
VENDOR_RC=/etc/init/init.windows_$([[ $ARCH == arm64 ]] && echo arm64 || echo x86_64).rc
vendor_in=$(sha256sum "$VENDOR" | cut -d' ' -f1)
vendor_key=$vendor_in
if [[ $ARCH == arm64 ]]; then
    [[ -f $VENDOR_AUDIO ]] || { echo "--vendor-audio (64-bit android.hardware.audio.service) is required for arm64" >&2; exit 2; }
    vendor_key="$vendor_in $(sha256sum "$VENDOR_AUDIO" | cut -d' ' -f1) arm64-vendor-2"
fi
# Replaces a file and keeps the original's mode, owner and SELinux label.
vendor_replace() {
    local img=$1 path=$2 src=$3 mode uid gid
    read -r mode uid gid < <(debugfs -R "stat $path" "$img" 2>/dev/null |
        awk '{ for (i = 1; i < NF; i++) { if ($i == "Mode:") m = $(i + 1); if ($i == "User:") u = $(i + 1); if ($i == "Group:") g = $(i + 1) } }
             END { sub(/^0+/, "", m); print m, u, g }')
    debugfs -R "ea_get -f $WORK/label.bin $path security.selinux" "$img" >/dev/null 2>&1
    [[ -s $WORK/label.bin && -n $mode ]] || { echo "vendor: no label or mode for $path" >&2; exit 1; }
    debugfs -w -f - "$img" >/dev/null 2>&1 <<EOF
rm $path
write $src $path
sif $path mode 0100$mode
sif $path uid $uid
sif $path gid $gid
ea_set -f $WORK/label.bin $path security.selinux
EOF
    rm -f "$WORK/label.bin"
}
vendor_enable_arm64_codec2() {
    local img=$1 written
    debugfs -R 'cat /build.prop' "$img" 2>/dev/null > "$WORK/vendor-build.prop"
    [[ -s $WORK/vendor-build.prop ]] || { echo "vendor: cannot read build.prop" >&2; exit 1; }
    awk '
        /^[[:space:]]*debug\.stagefright\.ccodec[[:space:]]*=/ { ++settings; next }
        { print }
        END {
            if (settings > 1) {
                print "vendor: duplicate debug.stagefright.ccodec setting" > "/dev/stderr"
                exit 1
            }
            print "debug.stagefright.ccodec=4"
        }
    ' "$WORK/vendor-build.prop" > "$WORK/vendor-codec2.prop"
    vendor_replace "$img" /build.prop "$WORK/vendor-codec2.prop"
    written=$(debugfs -R 'cat /build.prop' "$img" 2>/dev/null)
    [[ $written == "$(cat "$WORK/vendor-codec2.prop")" ]] || { echo "vendor: build.prop verification failed" >&2; exit 1; }
}
if [[ -f $OUT/.vendor/vendor.vhdx && $(cat "$OUT/.vendor/source" 2>/dev/null) == "$vendor_key" ]]; then
    VENDOR=$OUT/.vendor/vendor.vhdx
    log "vendor: cleaned image from $OUT/.vendor"
elif command -v qemu-img >/dev/null && command -v debugfs >/dev/null; then
    qemu-img convert -f vhdx -O raw "$VENDOR" "$WORK/vendor.img"
    changed=
    if debugfs -R "stat $VENDOR_RC.backup" "$WORK/vendor.img" 2>/dev/null | grep -q '^Inode:'; then
        debugfs -w -R "rm $VENDOR_RC.backup" "$WORK/vendor.img" >/dev/null 2>&1
        debugfs -w -f - "$WORK/vendor.img" >/dev/null 2>&1 <<EOF
sif $VENDOR_RC uid 0
sif $VENDOR_RC gid 0
EOF
        changed=1
        log "vendor: removed $VENDOR_RC.backup"
    fi
    if [[ $ARCH == arm64 ]]; then
        blocks=$(dumpe2fs -h "$WORK/vendor.img" 2>/dev/null | awk -F: '/^Block count/ {gsub(/ /, "", $2); print $2}')
        truncate -s +64M "$WORK/vendor.img"
        resize2fs "$WORK/vendor.img" >/dev/null 2>&1
        e2fsck -fy -E unshare_blocks "$WORK/vendor.img" >/dev/null 2>&1 || [[ $? -le 1 ]] || { echo "vendor: unsharing blocks failed" >&2; exit 1; }
        vendor_replace "$WORK/vendor.img" /bin/hw/android.hardware.audio.service "$VENDOR_AUDIO"
        debugfs -R "cat /etc/vintf/manifest.xml" "$WORK/vendor.img" 2>/dev/null |
            awk '/<hal / {held = $0; inhal = 1; next}
                 inhal { held = held "\n" $0; if (/<\/hal>/) { inhal = 0; if (held !~ /<name>android\.hardware\.media\.omx<\/name>/) print held }; next }
                 { print }' > "$WORK/manifest.xml"
        grep -q 'android.hardware.media.omx' "$WORK/manifest.xml" && { echo "vendor: omx still in manifest.xml" >&2; exit 1; }
        vendor_replace "$WORK/vendor.img" /etc/vintf/manifest.xml "$WORK/manifest.xml"
        for f in /etc/init/android.hardware.media.omx@1.0-service.rc /etc/init/android.hardware.cas@1.2-service.rc \
                 /etc/vintf/manifest/android.hardware.cas@1.2-service.xml; do
            debugfs -w -R "rm $f" "$WORK/vendor.img" >/dev/null 2>&1
        done
        vendor_enable_arm64_codec2 "$WORK/vendor.img"
        # Back to the original size plus 2 MB, so that the disk stays as small as Microsoft's.
        resize2fs "$WORK/vendor.img" $((blocks + 512)) >/dev/null 2>&1 || { echo "vendor: shrinking failed" >&2; exit 1; }
        truncate -s $(((blocks + 512) * 4096)) "$WORK/vendor.img"
        changed=1
        log "vendor: 64-bit audio HAL service, no 32-bit omx and cas (arm64)"
    fi
    if [[ -n $changed ]]; then
        e2fsck -fn "$WORK/vendor.img" >/dev/null || { echo "vendor image check failed after cleaning" >&2; exit 1; }
        mkdir -p "$OUT/.vendor"
        qemu-img convert -f raw -O vhdx -o subformat=dynamic "$WORK/vendor.img" "$OUT/.vendor/vendor.vhdx"
        echo "$vendor_key" > "$OUT/.vendor/source"
        VENDOR=$OUT/.vendor/vendor.vhdx
    fi
    rm -f "$WORK/vendor.img"
else
    [[ $ARCH == arm64 ]] && { echo "vendor: qemu-img and debugfs are required for arm64" >&2; exit 1; }
    log "vendor: qemu-img/debugfs missing, vendor image used as unpacked"
fi

component system disk system.vhdx "$IMAGES/system.vhdx"
component system_ext disk system_ext.vhdx "$IMAGES/system_ext.vhdx"
component product disk product.vhdx "$IMAGES/product.vhdx"
component vendor disk vendor.vhdx "$VENDOR"
component kernel file Tools/kernel "${KERNEL:-$WSA/Tools/kernel}"
component initrd file Tools/initrd.img "$INITRD"
component windows archive . "$WORK/windows.tar"
[[ -f $WORK/metadata.vhdx ]] && component metadata disk metadata.vhdx "$WORK/metadata.vhdx"
[[ -f $WORK/userdata.vhdx ]] && component userdata disk userdata.vhdx "$WORK/userdata.vhdx"
[[ -n $WSAPATCH ]] && component wsapatch file WSAPatch.exe "$WSAPATCH" true

{
    # "arch" only for arm64: x64 manifests stay as they were (absent means x64).
    printf '{\n  "format": 1,\n  "name": "WSA-Rust",\n  "version": "%s",\n  "android": "%s",\n  "variant": "%s",%s%s\n  "minWindowsBuild": 22000,\n  "components": [\n' \
        "$VERSION" "$ANDROID" "$VARIANT" "$([[ $ARCH != x64 ]] && printf '\n  "arch": "%s",' "$ARCH")" \
        "$([[ -n $KERNELSU ]] && printf '\n  "kernelsu": { "tag": "%s", "version": %s },' "${KERNELSU% *}" "${KERNELSU#* }")"
    for i in "${!COMPONENTS[@]}"; do
        printf '%s' "${COMPONENTS[$i]}"
        [[ $i -lt $((${#COMPONENTS[@]} - 1)) ]] && printf ','
        printf '\n'
    done
    printf '  ]\n}\n'
} > "$OUT/manifest.json.new"
mv -f "$OUT/manifest.json.new" "$OUT/manifest.json"
log "manifest.json: release $VERSION, ${#COMPONENTS[@]} components, $(du -ch "$OUT"/*.zst | tail -1 | cut -f1) to download"
