#!/usr/bin/env bash
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Build Android system images for WSA and convert them to VHDX.
#
# Usage: build.sh <aosp_dir> [vendor_wsa_dir] [variant] [targets...]
#   aosp_dir        AOSP checkout (android-15.0.0_r36)
#   vendor_wsa_dir  optional private WSA integration layer, copied to vendor/wsa
#   variant         userdebug (default) or user
#   targets         make targets (default: systemimage systemextimage productimage)
# Environment:
#   WSA_PRODUCT     lunch product (default wsa_x86_64; wsa_x86_64_gapps needs vendor/gapps)
#   BUILD_NUMBER    build number in the fingerprint (default: the build's date and time, UTC)
#   KERNELSU_KO     kernelsu.ko built with the release's kernel (kernel/build-kernel.sh), for
#                   KernelSU-Next mode; required, since a module from another kernel build would
#                   not load. Keep it in wsa-rust/ beside kernel, SHA256SUMS and both USB modules.
#   WSA_RUST_DAEMONS  true: the daemons in Rust instead of C++ (device/wsa/common/rust/README.md)
set -euo pipefail

# A new fingerprint for every build. Android treats an installation over a different fingerprint
# as a system update (OTA): default permissions and roles are granted again and packages are
# scanned again. AOSP's default, "eng.<user>", is the same for every build, so an update of the
# images kept the permissions of the first installation.
export BUILD_NUMBER=${BUILD_NUMBER:-$(date -u +%Y%m%d%H%M)}

AOSP=${1:?aosp dir}
VENDOR_WSA=${2:-}
VARIANT=${3:-userdebug}
shift $(( $# < 3 ? $# : 3 ))
TARGETS=("$@")
[[ ${#TARGETS[@]} -gt 0 ]] || TARGETS=(systemimage systemextimage productimage)

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../android" && pwd)
log() { printf '[build] %s\n' "$*" >&2; }

# Device tree (public) and integration layer (private) into the AOSP tree.
mkdir -p "$AOSP/device/wsa"
rsync -a --delete --exclude=/common/rust/wsa-proto/src/ --exclude=/wsa_x86_64/nfc/rust/wsa-nci/src/ \
    "$REPO/device/wsa/" "$AOSP/device/wsa/"
# The daemons in Rust take the wire formats from the crate the Windows app uses: Soong builds a copy.
bash "$HERE/sync-crates.sh" "$REPO/../crates/wsa-proto" \
    "$AOSP/device/wsa/common/rust/wsa-proto/src"
# And the NFC HAL its controller (the C++ HAL: nfc/NciController.cpp).
bash "$HERE/sync-crates.sh" "$REPO/../crates/wsa-nci" \
    "$AOSP/device/wsa/wsa_x86_64/nfc/rust/wsa-nci/src"
if [[ ${WSA_RUST_DAEMONS:-false} == true ]]; then
    sed -i 's/^WSA_RUST_DAEMONS ?= false$/WSA_RUST_DAEMONS := true/' "$AOSP/device/wsa/wsa_x86_64/wsa_common.mk"
    grep -q '^WSA_RUST_DAEMONS := true$' "$AOSP/device/wsa/wsa_x86_64/wsa_common.mk" ||
        { log "WSA_RUST_DAEMONS not found in wsa_common.mk"; exit 2; }
    log "daemons: Rust"
fi
# KernelSU-Next mode's kernel module, never kept in git (device/wsa/wsa_x86_64/kernelsu/Android.bp).
[[ -f ${KERNELSU_KO:-} ]] || { log "KERNELSU_KO: kernelsu.ko of the release's kernel build is required"; exit 2; }
cp "$KERNELSU_KO" "$AOSP/device/wsa/wsa_x86_64/kernelsu/kernelsu.ko"
log "kernelsu.ko: $(strings "$KERNELSU_KO" | sed -n 's/^vermagic=//p')"
# Older, standalone kernelsu.ko inputs still build without USB. Never take just one USB
# module or combine a module from one build with a different kernel from the same release.
PAIR=$(dirname "$(realpath "$KERNELSU_KO")")
USB_PAIR=
if [[ -e $PAIR/usbip-core.ko || -e $PAIR/vhci-hcd.ko ]] ||
   grep -Eq '  (usbip-core|vhci-hcd)\.ko$' "$PAIR/SHA256SUMS" 2>/dev/null; then
    [[ $KERNELSU_KO -ef $PAIR/kernelsu.ko ]] || { log "wrong KernelSU module for USB pair"; exit 2; }
    (cd "$PAIR" && sha256sum kernel kernelsu.ko usbip-core.ko vhci-hcd.ko | cmp - SHA256SUMS) ||
        { log "incomplete or mixed kernel and USB/IP modules"; exit 2; }
    # Soong checks prebuilt sources even when their package is not selected.
    usb_dir=$AOSP/device/wsa/wsa_x86_64/usbip-modules
    cp "$PAIR"/{usbip-core,vhci-hcd}.ko "$usb_dir/"
    cp "$usb_dir/Android.bp.in" "$usb_dir/Android.bp"
    USB_PAIR=$PAIR
fi
if [[ -n $VENDOR_WSA ]]; then
    mkdir -p "$AOSP/vendor/wsa"
    rsync -a --delete "$VENDOR_WSA/" "$AOSP/vendor/wsa/"
    log "vendor/wsa synced from $VENDOR_WSA"
else
    rm -rf "$AOSP/vendor/wsa"
    log "no vendor/wsa: plain Android 15 build"
fi

# Source patches: patches/<aosp project path>/*.patch, applied in name order.
#
# Whether a project has its patches already: all of them, undone newest first on copies of the
# files they touch (the tree stays as it is). One by one is not enough: once a later patch changes
# the lines an earlier one changed, the earlier one no longer reverses on its own.
stack_applied() {  # stack_applied <project dir> <patch>...
    local dir=$1 tmp file i
    shift
    tmp=$(mktemp -d)
    while IFS= read -r file; do
        if [[ ! -f $dir/$file ]]; then rm -rf "$tmp"; return 1; fi
        mkdir -p "$tmp/$(dirname "$file")"
        cp "$dir/$file" "$tmp/$file"
    done < <(sed -n 's#^+++ b/##p' "$@" | cut -f1 | sort -u)  # a diff -u name may end in a tab and a date
    for (( i = $#; i >= 1; i-- )); do
        if ! (cd "$tmp" && git apply --reverse "${!i}" 2>/dev/null); then rm -rf "$tmp"; return 1; fi
    done
    rm -rf "$tmp"
}
mapfile -d '' patches < <(find "$REPO/patches" -name '*.patch' -print0 2>/dev/null | sort -z)
declare -A seen=()
for patch in "${patches[@]}"; do
    project=$(dirname "${patch#"$REPO/patches/"}")
    [[ -z ${seen[$project]:-} ]] || continue
    seen[$project]=1
    stack=()
    for p in "${patches[@]}"; do
        if [[ $(dirname "${p#"$REPO/patches/"}") == "$project" ]]; then stack+=("$p"); fi
    done
    if stack_applied "$AOSP/$project" "${stack[@]}"; then continue; fi
    # Patches added since the last build go on top of the ones the tree has: the longest applied
    # beginning of the stack stays, the rest is applied.
    applied=0
    for (( n = ${#stack[@]} - 1; n >= 1; n-- )); do
        if stack_applied "$AOSP/$project" "${stack[@]:0:n}"; then applied=$n; break; fi
    done
    for p in "${stack[@]:applied}"; do
        git -C "$AOSP/$project" apply "$p"
        log "applied ${p#"$REPO/patches/"}"
    done
done

# Google's ARM64 translator (vendor/ndk_translation, fetch_gms.sh step 4): translated code that
# opens the host linker gets the ARM64 linker (#67); zero-argument JNI calls and CheckMachineIR
# failures no longer abort (#29); JavaVM calls with a null JNIEnv** get JNI_ERR, as in ART; ARM64
# signal handlers get an fpsimd_context (#88); the guest's /proc/self/maps shows only the ARM64
# linker (#94); a guest call that changes sp goes on (#99); the guest's /proc/self/auxv gives the
# ARM64 values (/system/etc/auxv.arm64), so Go libraries do not read MIDR_EL1 (D#117); ARM64 code
# that calls libnativebridge's state queries gets the host's answer instead of SIGSEGV (#147). A
# patched file is left as it is; a translator the patches were not made for stops the build.
NDK_TRANSLATION=$AOSP/vendor/ndk_translation/system/lib64/libndk_translation.so
if [[ -f $NDK_TRANSLATION ]]; then
    ndk_patch=$(python3 "$HERE/patch-ndk-translation.py" "$NDK_TRANSLATION")  # set -e stops here
    log "$ndk_patch"
fi

# The translator's guest app_process64 also exports FindNamespaceByClassLoader, for arm64 apps
# with their own Chromium WebView (app_process64_shim.c). Built with AOSP's clang for
# aarch64, no NDK: stub libraries stand in for the guest's linux-vdso.so.1, libc.so and libdl.so.
# The file is replaced only when it changes, so make does not reinstall it every build.
GUEST_APP_PROCESS=$AOSP/vendor/ndk_translation/system/bin/arm64/app_process64
if [[ -f $GUEST_APP_PROCESS ]]; then
    clang_version=$(sed -n 's/.*ClangDefaultVersion *= *"\(clang-r[0-9a-z]*\)".*/\1/p' \
        "$AOSP/build/soong/cc/config/global.go" | head -1)
    CLANG=$AOSP/prebuilts/clang/host/linux-x86/${clang_version:?ClangDefaultVersion not found}/bin/clang
    shim=$(mktemp -d)
    printf 'void native_bridge_post_init(void) {}\n' > "$shim/vdso.c"
    printf 'void __libc_init(void) {}\n' > "$shim/libc.c"
    printf 'void *dlopen(void) { return 0; }\nvoid *dlsym(void) { return 0; }\nint dlclose(void) { return 0; }\n' > "$shim/libdl.c"
    for stub in vdso:linux-vdso.so.1 libc:libc.so libdl:libdl.so; do
        "$CLANG" --target=aarch64-linux-android35 -shared -nostdlib -fuse-ld=lld \
            -Wl,-soname,"${stub#*:}" -o "$shim/${stub%%:*}.so" "$shim/${stub%%:*}.c"
    done
    "$CLANG" --target=aarch64-linux-android35 -std=c11 -O2 -Wall -Wextra -Werror -fPIE -pie \
        -nostdlib -fno-stack-protector -fuse-ld=lld -Wl,--dynamic-linker=/system/bin/linker64 \
        -Wl,-z,now -Wl,-z,max-page-size=16384 -Wl,--build-id=sha1 \
        -Wl,--export-dynamic-symbol=FindNamespaceByClassLoader -Wl,--no-undefined \
        -o "$shim/app_process64" "$HERE/app_process64_shim.c" \
        "$shim/vdso.so" "$shim/libc.so" "$shim/libdl.so"
    if ! cmp -s "$shim/app_process64" "$GUEST_APP_PROCESS"; then
        install -m 0755 "$shim/app_process64" "$GUEST_APP_PROCESS"
        log "guest app_process64 exports FindNamespaceByClassLoader ($clang_version)"
    fi
    rm -rf "$shim"
fi

cd "$AOSP"
set +u
# shellcheck disable=SC1091
source build/envsetup.sh >/dev/null
PRODUCT=${WSA_PRODUCT:-wsa_x86_64}
if [[ $PRODUCT == *_gapps && ! -d vendor/gapps ]]; then
    log "vendor/gapps is missing (MindTheGapps, branch vic)"
    exit 1
fi
lunch "$PRODUCT-bp1a-$VARIANT"
set -u
log "build number $BUILD_NUMBER"

start=$(date +%s)
m "${TARGETS[@]}"
log "build finished in $(( ($(date +%s) - start) / 60 )) min"

OUT=$(get_build_var PRODUCT_OUT)
for img in system system_ext product; do
    [[ -f $OUT/$img.img ]] || continue
    # Dynamic VHDX: the file holds only the written blocks, so it is the size of the image.
    # qemu-img's fixed VHDX is twice that size (with block_state_zero=on every payload block
    # starts in the "zero" state and each write appends another one), and with
    # block_state_zero=off Windows refuses to attach it. Hyper-V reads both subformats alike;
    # WSA's own user data disk is dynamic too.
    if [[ $img == system_ext && -n $USB_PAIR ]]; then
        for ko in usbip-core vhci-hcd; do
            cmp "$USB_PAIR/$ko.ko" "$OUT/system_ext/etc/usbip/$ko.ko"
        done
    fi
    qemu-img convert -f raw -O vhdx -o subformat=dynamic "$OUT/$img.img" "$OUT/$img.vhdx"
    if [[ $img == system_ext ]]; then
        if [[ -n $USB_PAIR ]]; then
            # package-release.sh checks both sides before producing the catalog inputs.
            {
                (cd "$OUT" && sha256sum system_ext.vhdx)
                head -1 "$USB_PAIR/SHA256SUMS"
            } > "$OUT/system_ext.vhdx.pair"
        else
            rm -f "$OUT/system_ext.vhdx.pair"
        fi
    fi
    log "$img.vhdx $(du -h --apparent-size "$OUT/$img.vhdx" | cut -f1) (from $(du -h --apparent-size "$OUT/$img.img" | cut -f1) raw)"
done
