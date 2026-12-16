#!/usr/bin/env bash
# WSA-Next © 2026 Marek Wesołowski - wesmar
#
# Builds WSA-Rust's kernel and the modules it ships, including USB/IP and optional KernelSU-Next.
# All are linked against this very build (modversions).
#
#   build-kernel.sh x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>
#
#   kernel tree         microsoft/WSL2-Linux-Kernel at the commit in README.md, patches/ applied
#   kernelsu-next tree  KernelSU-Next at the tag in kernelsu/README.md, kernelsu/*.patch applied
#   build folder        the kernel's O= folder (kept between runs, so a rebuild is incremental)
#
# The pair lands in <build folder>/wsa-rust: kernel, kernelsu.ko, usbip-core.ko, vhci-hcd.ko, SHA256SUMS,
# kernelsu.txt ("<KernelSU-Next tag> <version>", e.g. "v3.4.2 33355").
# Clang: $LLVM if set, else the newest /usr/lib/llvm-*/bin that has clang and ld.lld, else PATH.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
data=$here/../../../android/tools/kernel  # the configurations
case ${1:-} in
    x64) arch=x86_64 goal=bzImage image=arch/x86/boot/bzImage extra=(CONFIG_KSU_X86_PATCH_SYSCALL_DISPATCHER=y) ;;
    arm64) arch=arm64 goal=Image image=arch/arm64/boot/Image extra=() ;;
    *) echo "usage: $0 x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>" >&2; exit 2 ;;
esac
[[ $# -eq 4 ]] || { echo "usage: $0 x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>" >&2; exit 2; }
kernel=$(realpath "$2")
ksu=$(realpath "$3")
out=$(realpath -m "$4")
[[ -f $kernel/Makefile && -d $kernel/kernel ]] || { echo "not a kernel tree: $kernel" >&2; exit 1; }
[[ -f $ksu/kernel/Kbuild ]] || { echo "not a KernelSU-Next tree: $ksu" >&2; exit 1; }

if [[ -z ${LLVM:-} ]]; then
    LLVM=1
    for bin in $(ls -1d /usr/lib/llvm-*/bin 2>/dev/null | sort -V -r); do
        if [[ -x $bin/clang && -x $bin/ld.lld ]]; then LLVM=$bin/; break; fi
    done
fi
make=(make -C "$kernel" O="$out" ARCH="$arch" LLVM="$LLVM" -j"$(nproc)")

# The complete configuration of the released kernel; copied only when it differs, so that an
# unchanged one does not make the whole kernel build again.
mkdir -p "$out"
cmp -s "$data/config-6.18-$arch" "$out/.config" 2>/dev/null || cp "$data/config-6.18-$arch" "$out/.config"
"${make[@]}" olddefconfig
for flag in USBIP_CORE=m USBIP_VHCI_HCD=m USBIP_VHCI_NR_HCS=1 USBIP_VHCI_HC_PORTS=8 HYPERV_VSOCKETS=y \
            RANDOMIZE_KSTACK_OFFSET_DEFAULT=y SLAB_FREELIST_HARDENED=y SLAB_FREELIST_RANDOM=y BPF_UNPRIV_DEFAULT_OFF=y; do
    grep -qx "CONFIG_$flag" "$out/.config" || { echo "missing CONFIG_$flag" >&2; exit 1; }
done
# In-tree modpost writes Module.symvers for the external KernelSU-Next build too.
"${make[@]}" "$goal" modules

# KernelSU-Next's Kbuild numbers the module by counting the commits of its git tree, which our
# patches on top would change: the number is the upstream tag's, the one its ksud expects.
tag=$(git -C "$ksu" describe --tags --abbrev=0)
count=$(git -C "$ksu" rev-list --count "$tag")
"${make[@]}" M="$ksu/kernel" MO="$out/kernelsu" CONFIG_KSU=m \
    GIT_ROOT= KSU_GIT_VERSION_VALID=1 KSU_GIT_VERSION="$count" KSU_GIT_TAG="$tag" "${extra[@]}" modules

# All three modules must name this kernel release.
release=$(cat "$out/include/config/kernel.release")
modules=("$out/kernelsu/kernelsu.ko" "$out/drivers/usb/usbip/"{usbip-core,vhci-hcd}.ko)
for module in "${modules[@]}"; do
    vermagic=$(strings "$module" | sed -n 's/^vermagic=//p')
    [[ $vermagic == "$release "* ]] || { echo "$module is for '$vermagic', the kernel is $release" >&2; exit 1; }
done

pair=$out/wsa-rust
mkdir -p "$pair"
cp "$out/$image" "$pair/kernel"
cp "${modules[@]}" "$pair/"
# The KernelSU-Next release the module is from: its manager and ksud must be the same one
# (package-release.sh --kernelsu).
echo "$tag $((30000 + count))" > "$pair/kernelsu.txt"
(cd "$pair" && sha256sum kernel kernelsu.ko usbip-core.ko vhci-hcd.ko > SHA256SUMS)
echo "kernel $release, KernelSU-Next $(cat "$pair/kernelsu.txt"):"
cat "$pair/SHA256SUMS"
