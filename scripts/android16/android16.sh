#!/usr/bin/env bash
# WSA-Next © 2026 Marek Wesołowski - wesmar
# The Linux side of build-android16.ps1, which explains the steps. Run by it inside WSL2.
#
# Usage: android16.sh <step> <repository> <work dir> <AOSP tag> [options]
#   tools                                       what is missing on this Linux
#   patches                                     do the project's patches fit the tag?
#   kernel                                      kernel and modules, into <work dir>/kernel/out/wsa-rust
#   sync [jobs]                                 AOSP into <work dir>/aosp
#   build <variant> <rust: true|false> <out> [vendor_wsa]   the images, copied as VHDX to <out>
#
# Nothing in the repository is changed: the parts AOSP needs are copied to <work dir>/project and
# adapted there. android/patches-16/<project>/<name>.patch replaces the patch of the same name in
# android/patches; an empty one leaves it out; a new name is added.
set -euo pipefail

STEP=${1:?step}
REPO=${2:?repository}
WORK=${3:?work dir}
TAG=${4:?AOSP tag}
shift 4
AOSP=$WORK/aosp
PROJECT=$WORK/project
KERNEL_OUT=$WORK/kernel/out/wsa-rust
GOOGLE=https://android.googlesource.com

log() { printf '[android16] %s\n' "$*" >&2; }
die() { log "$*"; exit 1; }

[[ $TAG =~ ^android-16\.[0-9.]+_r[0-9]+$ ]] || die "$TAG is not an Android 16 tag (android-16.0.0_r4)"
[[ -f $REPO/android/device/wsa/wsa_x86_64/AndroidProducts.mk ]] || die "$REPO is not the WSA-Rust repository"
# A Windows drive has no case-sensitive names and is many times slower.
[[ $WORK == /* && $WORK != /mnt/* ]] || die "the work dir must be a full path on Linux's own disk, not $WORK"

# --- tools -----------------------------------------------------------------------------------

tools() {
    local tool missing=() ok=0 mem swap
    for tool in git curl rsync python3 zip unzip bc bison flex make gcc qemu-img strings cpio pahole \
                xsltproc xmllint clang ld.lld llvm-objcopy; do
        command -v "$tool" >/dev/null || missing+=("$tool")
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        ok=1
        log "missing: ${missing[*]}"
        log "  sudo apt update && sudo apt install -y git curl rsync python3 zip unzip bc bison flex build-essential qemu-utils cpio dwarves xsltproc libxml2-utils fontconfig zlib1g-dev libssl-dev libelf-dev clang lld llvm"
    fi
    if ! command -v repo >/dev/null; then
        ok=1
        log "missing: repo, Google's download tool (https://source.android.com/docs/setup/download)"
    fi
    if [[ -z $(git config --global user.name) || -z $(git config --global user.email) ]]; then
        ok=1
        log "git in this Linux has no name or email, and repo asks for them: git config --global user.name ... ; user.email ..."
    fi
    mem=$(awk '/^MemTotal/ {print int($2 / 1048576 + 0.5)}' /proc/meminfo)
    swap=$(awk '/^SwapTotal/ {print int($2 / 1048576 + 0.5)}' /proc/meminfo)
    log "memory: $mem GB and $swap GB of swap"
    if (( mem < 15 || mem + swap < 32 )); then
        ok=1
        log "too little: at least 16 GB, and 32 GB with the swap (memory= and swap= in %USERPROFILE%\\.wslconfig, then wsl --shutdown)"
    fi
    return $ok
}

# --- the project's files, adapted to Android 16 ------------------------------------------------

# fetch <AOSP project path> <file>: the file as the tag has it, on standard output. From the checkout
# when there is one (HEAD, not the patched files), else from Google's server. 4: no such file there.
fetch() {
    local project=$1 file=$2 name=platform/$1 body code
    if [[ -d $AOSP/$project/.git || -L $AOSP/$project/.git ]]; then
        git -C "$AOSP/$project" cat-file -e "HEAD:$file" 2>/dev/null || return 4
        git -C "$AOSP/$project" show "HEAD:$file"
        return
    fi
    [[ $project != device/* ]] || name=$project
    [[ $project != build/make ]] || name=platform/build
    body=$(mktemp)
    code=$(curl -s --retry 6 --retry-delay 5 -o "$body" -w '%{http_code}' \
        "$GOOGLE/$name/+/refs/tags/$TAG/$file?format=TEXT") || code=000
    case $code in
        200) base64 -d "$body"; rm -f "$body" ;;
        404) rm -f "$body"; return 4 ;;
        *) rm -f "$body"; log "$GOOGLE answered $code for $project/$file: try again later"; return 5 ;;
    esac
}

# The release configuration lunch wants: BP4A.251205.006 is bp4a.
release_config() {
    local id
    id=$(fetch build/make core/build_id.mk | sed -n 's/^BUILD_ID=\([A-Z0-9]*\)\..*/\1/p')
    [[ -n $id ]] || die "no BUILD_ID in build/make/core/build_id.mk of $TAG"
    printf '%s\n' "${id,,}"
}

# change <sed expression> <text the file must have afterwards> <file>
change() {
    sed -i "$1" "$3"
    grep -qF -- "$2" "$3" || die "could not adapt ${3#"$PROJECT/"}: it has no '$2'"
}

stage() {
    local release=$1 file relative
    rm -rf "$PROJECT"
    mkdir -p "$PROJECT/scripts" "$PROJECT/crates"
    cp -a "$REPO/android" "$PROJECT/android"
    cp -a "$REPO/scripts/android" "$PROJECT/scripts/android"
    cp -a "$REPO/crates/wsa-proto" "$REPO/crates/wsa-nci" "$PROJECT/crates/"

    if [[ -d $PROJECT/android/patches-16 ]]; then
        while IFS= read -r -d '' file; do
            relative=${file#"$PROJECT/android/patches-16/"}
            mkdir -p "$(dirname "$PROJECT/android/patches/$relative")"
            if [[ -s $file ]]; then
                cp -a "$file" "$PROJECT/android/patches/$relative"
                log "for Android 16: $relative"
            else
                rm -f "$PROJECT/android/patches/$relative"
                log "left out: $relative"
            fi
        done < <(find "$PROJECT/android/patches-16" -name '*.patch' -print0 | sort -z)
    fi

    local device=$PROJECT/android/device/wsa/wsa_x86_64
    change "s/-bp1a-/-$release-/" "wsa_x86_64-$release-userdebug" "$device/AndroidProducts.mk"
    change "s/\\\$PRODUCT-bp1a-/\$PRODUCT-$release-/" "\$PRODUCT-$release-" "$PROJECT/scripts/android/build.sh"
    change 's/^PRODUCT_MODEL := Android 15 /PRODUCT_MODEL := Android 16 /' \
        'PRODUCT_MODEL := Android 16 for WSA' "$device/wsa_common.mk"
}

# --- patches ---------------------------------------------------------------------------------

# Every patch, in order, on the files of the tag. Needs no checkout: it gets only those files.
patches() {
    local all=$PROJECT/android/patches trees=$WORK/check/$TAG project dir file patch code
    local fit=0 fail=0 after=0 broken names
    rm -rf "$WORK/check"
    mkdir -p "$trees"
    log "comparing the patches with $TAG"
    while IFS= read -r project; do
        dir=$trees/$project
        mkdir -p "$dir"
        git -C "$dir" init -q
        git -C "$dir" config core.autocrlf false
        names=$(sed -n 's#^--- a/##p' "$all/$project"/*.patch | tr -d '\r' | cut -f1 | sort -u)
        while IFS= read -r file; do
            [[ -n $file ]] || continue
            mkdir -p "$dir/$(dirname "$file")"
            code=0
            fetch "$project" "$file" > "$dir/$file" || code=$?
            case $code in
                0) ;;
                4) rm -f "$dir/$file" ;;  # gone in this Android, or added by one of the patches
                *) die "stopped: without every file the answer would be wrong" ;;
            esac
        done <<< "$names"
        broken=
        for patch in "$all/$project"/*.patch; do
            if git -C "$dir" apply "$patch" 2>/dev/null; then
                fit=$((fit + 1))
            elif [[ -z $broken ]]; then
                fail=$((fail + 1))
                broken=$(basename "$patch")
                printf 'does not fit  %s/%s\n' "$project" "$broken"
                git -C "$dir" apply "$patch" 2>&1 | sed -n 's/^error: patch failed: /                at /p; s/^error: \(.*No such file.*\)/                \1/p' || true
            else
                # May only miss the lines of the one before it.
                after=$((after + 1))
                printf 'does not fit  %s/%s  (after another one of the project)\n' "$project" "$(basename "$patch")"
            fi
        done
    done < <(cd "$all" && find . -name '*.patch' | sed 's#^\./##; s#/[^/]*$##' | sort -u)
    printf '%s patches: %s fit %s, %s do not (%s of them after another one)\n' \
        $((fit + fail + after)) "$fit" "$TAG" $((fail + after)) "$after"
    (( fail == 0 ))
}

# --- kernel ----------------------------------------------------------------------------------

# The commits android/tools/kernel/README.md and kernelsu/README.md name; the kernel is the one of
# the Android 15 images.
kernel() {
    local data=$REPO/android/tools/kernel dir=$WORK/kernel
    local linux=$dir/WSL2-Linux-Kernel ksu=$dir/KernelSU-Next
    local am=(git -c user.name=wsa-rust -c user.email=wsa-rust@localhost -c commit.gpgsign=false am -q)
    mkdir -p "$dir"
    if [[ ! -e $linux/.wsa-ready ]]; then
        rm -rf "$linux"
        git clone --single-branch -b linux-msft-wsl-6.18.y https://github.com/microsoft/WSL2-Linux-Kernel.git "$linux"
        git -C "$linux" checkout -q -b wsa-rust 4ee82e228f384c4335f6b2048af72d6956f74c21
        (cd "$linux" && "${am[@]}" "$data"/patches/*.patch)
        touch "$linux/.wsa-ready"
    fi
    if [[ ! -e $ksu/.wsa-ready ]]; then
        rm -rf "$ksu"
        git clone https://github.com/KernelSU-Next/KernelSU-Next.git "$ksu"
        git -C "$ksu" checkout -q -b wsa-rust v3.4.2
        [[ $(git -C "$ksu" rev-parse HEAD) == 4c706b5938665866ebe16944a481a7b91e3396af ]] ||
            die "KernelSU-Next's v3.4.2 is not the commit of kernelsu/README.md"
        (cd "$ksu" && "${am[@]}" "$data"/kernelsu/*.patch)
        touch "$ksu/.wsa-ready"
    fi
    bash "$REPO/scripts/android/kernel/build-kernel.sh" x64 "$linux" "$ksu" "$dir/out"
}

# --- AOSP ------------------------------------------------------------------------------------

sync_aosp() {
    local jobs=${1:-4} attempt
    mkdir -p "$AOSP"
    cd "$AOSP"
    repo init -u "$GOOGLE/platform/manifest" -b "refs/tags/$TAG" --depth=1
    # Google's server cuts off long downloads now and then; what has arrived stays.
    for attempt in 1 2 3 4 5; do
        if repo sync -c --no-tags --no-clone-bundle -j"$jobs"; then
            printf '%s\n' "$TAG" > "$WORK/aosp.tag"
            log "$TAG is in $AOSP"
            return 0
        fi
        log "attempt $attempt failed; again in a minute"
        sleep 60
    done
    die "the download did not finish: run the step again and it goes on from here"
}

build() {
    local variant=$1 rust=$2 out=$3 vendor=${4:-} release image images
    [[ $(cat "$WORK/aosp.tag" 2>/dev/null) == "$TAG" ]] || die "$TAG is not in $AOSP: run the Sync step"
    [[ -f $KERNEL_OUT/SHA256SUMS ]] || die "no kernel in $KERNEL_OUT: run the Kernel step"
    release=$(release_config)
    stage "$release"
    # build.sh stops at the first patch that does not fit, with the ones before it applied.
    patches || die "port the patches above to android/patches-16 first"
    KERNELSU_KO=$KERNEL_OUT/kernelsu.ko WSA_PRODUCT=wsa_x86_64 WSA_RUST_DAEMONS=$rust \
        bash "$PROJECT/scripts/android/build.sh" "$AOSP" "$vendor" "$variant"
    images=$AOSP/out/target/product/wsa_x86_64
    mkdir -p "$out"
    for image in system system_ext product; do
        cp "$images/$image.vhdx" "$out/"
    done
    cp "$KERNEL_OUT/kernel" "$images/system_ext.vhdx.pair" "$out/"
    log "images in $out"
}

case $STEP in
    tools) tools ;;
    patches) stage "$(release_config)"; patches ;;
    kernel) kernel ;;
    sync) sync_aosp "$@" ;;
    build) build "$@" ;;
    *) die "unknown step $STEP" ;;
esac
