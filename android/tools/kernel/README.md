# WSA-Rust kernel (Linux 6.18)

The kernel in WSA-Rust's Android releases (the `kernel` component, `Tools/kernel` in the WSA
package) is GPL-2.0 and is built from these sources:

* **Base:** Microsoft's WSL2 kernel, <https://github.com/microsoft/WSL2-Linux-Kernel>, branch
  `linux-msft-wsl-6.18.y` at commit `4ee82e228f384c4335f6b2048af72d6956f74c21`
  ("Merge tag 'rolling-lts/wsl/6.18.64.1' into linux-msft-wsl-6.18.y", 6.18.64.1).
* **`patches/`**, applied in order on top of it:
  1. `0001` ashmem, xt_quota2 and uid_sys_stats from the Android common kernel
     (<https://android.googlesource.com/kernel/common>, branch `android15-6.6`), adapted to the
     6.18 API;
  2. `0002` ACK's cgroup v1 rule: a holder of `CAP_SYS_NICE` may move other users' tasks between
     groups, which system_server needs for the top-app, foreground and background cpusets;
  3. `0003` ACK's `xt_IDLETIMER`, which sends netd the uevents Android's network activity
     tracking is built on (upstream's refuses netd's rules);
  4. `0004` ksmbd looks up its shares from the root of the process that started it, so that a
     server started inside Android's mount namespace finds Android's storage (#90);
  5. `0005` exports for the optional KernelSU-Next module (`kernelsu/` below), each one only to a
     module named `kernelsu` (`EXPORT_SYMBOL_FOR_MODULES`). Nothing else changes: without the
     module the kernel behaves as before.
* **`config-6.18-x86_64`**, **`config-6.18-arm64`**: the complete configurations of the released
  kernels. Each is Microsoft's WSA 2407 kernel configuration (built into that kernel, read with
  `scripts/extract-ikconfig`) merged with `wsa-rust-6.18.fragment`, then `make olddefconfig`.
  Since 15.0.20261211.2 the fragment also turns on four hardening defaults (PR #84 by
  maartix1): kernel stack offset randomization, hardened and randomized slab freelists, and
  unprivileged BPF off; and it builds USB/IP's import side (`usbip-core`, `vhci-hcd`) as modules.
* `port-ack.py` and `fix-ack-618.py` made patches 1 and 3 from the ACK files: the first copies
  them into the tree, the second adapts them to 6.18.
* **`kernelsu/`**: the KernelSU-Next release whose module goes with the kernel, and our two
  patches to it (see `kernelsu/README.md`).
* **`build-kernel.sh`** builds the kernel, KernelSU-Next and the two USB/IP import modules together.
  The in-tree build produces the symbol versions used for the external module, too.

Built with clang 21.1.8 (`LLVM=1`, no LTO):

```
git clone --single-branch -b linux-msft-wsl-6.18.y https://github.com/microsoft/WSL2-Linux-Kernel.git
cd WSL2-Linux-Kernel
git checkout -b wsa-rust 4ee82e228f384c4335f6b2048af72d6956f74c21
git am <wsa-rust>/android/tools/kernel/patches/*.patch
cd ..

git clone https://github.com/KernelSU-Next/KernelSU-Next.git
cd KernelSU-Next
git checkout -b wsa-rust v3.4.2
git am <wsa-rust>/android/tools/kernel/kernelsu/*.patch
cd ..

# x64: out/wsa-rust/kernel (bzImage) and out/wsa-rust/kernelsu.ko
<wsa-rust>/scripts/android/kernel/build-kernel.sh x64 WSL2-Linux-Kernel KernelSU-Next out

# ARM64: out-arm64/wsa-rust/kernel (Image) and out-arm64/wsa-rust/kernelsu.ko
<wsa-rust>/scripts/android/kernel/build-kernel.sh arm64 WSL2-Linux-Kernel KernelSU-Next out-arm64
```

### USB/IP and system_ext

Keep the output directory together. Set `KERNELSU_KO=/absolute/path/to/out/wsa-rust/kernelsu.ko`
for `scripts/android/build.sh`. It verifies all four files against the same `SHA256SUMS` and stages
`usbip-core.ko` and `vhci-hcd.ko` unmodified under `/system_ext/etc/usbip/`. A standalone legacy
`kernelsu.ko` without the USB build outputs still builds an image without the USB service.
Pass the same build's `--kernel out/wsa-rust/kernel` to `package-release.sh` and keep
`system_ext.vhdx.pair` beside the disk until packaging. The pair record catches mismatched
inputs before signing; the signed catalog, not this build record, authenticates the release.

At post-fs, init runs insmod in Android's existing modprobe domain, core first. The importer
has no module-loading authority. The pinned kernel's `vhci_sysfs.c` accepts an established
`SOCK_STREAM` descriptor without an address-family restriction. The importer hands VHCI the
connected vsock stream directly. The guest includes no USB/IP export or gadget module.

For a diskless x64 smoke test, run `bash scripts/android/kernel/test-usbip.sh out/wsa-rust` from
the repository root (Linux, static g++, cpio, qemu-system-x86_64). It boots the new kernel,
loads both modules, calls the production import routine with an AF_VSOCK local stream, enumerates
a synthetic USB device and checks removal on EOF. Expect `WSA_VSOCK_VHCI_OK`. This tests the
kernel handoff in isolation; Hyper-V, Android policy and physical devices need separate tests.

For a kernel-only build without any of the modules:

```
mkdir -p out && cp <wsa-rust>/android/tools/kernel/config-6.18-x86_64 out/.config
make LLVM=1 O=out olddefconfig && make LLVM=1 O=out -j"$(nproc)" bzImage
```

The released kernels are exactly these builds. The `sha256` of the `kernel` component in the
manifest matches the image itself, `kernelsu.ko` is at `/system_ext/etc/kernelsu/kernelsu.ko`,
and `usbip-core.ko` / `vhci-hcd.ko` are at `/system_ext/etc/usbip/`:

| Release | Kernel | SHA-256 |
|---|---|---|
| x64, `15.0.20261211.2` | `bzImage` | `09d05c8da574dbcaf40832614a9e1fa20a933a5d28ca05a95d6876f1ca8ff255` |
| x64, `15.0.20261211.2` | `kernelsu.ko` (in `system_ext`) | `6f4272a839d16b19610b2bd650738e5c281556fd82c75eb43084d462e4f97c7b` |
| x64, `15.0.20261211.2` | `usbip-core.ko` (in `system_ext`) | `7020952586da7a35571689705bcb28b714d6f6816fd5a96199eb680e97c77972` |
| x64, `15.0.20261211.2` | `vhci-hcd.ko` (in `system_ext`) | `c4285e4bc548a834d5fcdce4c88c6b234f2537b04cd3a2dbfb979e6f21fc7c53` |
| ARM64 preview, `15.0.20261211.2` | `Image` | `fc3b2851e3244c1e8b93880ad0c2bece68881493235649588f55d7d158777a08` |
| ARM64 preview, `15.0.20261211.2` | `kernelsu.ko` (in `system_ext`) | `6f86350b1432258a5f234776291a4f5efc2d8660c13307ddfc3674cefdb15f3e` |
| ARM64 preview, `15.0.20261211.2` | `usbip-core.ko` (in `system_ext`) | `a38d7840c8266e0e2ba9665fca903b5be4e800d212134580d67e2d3ab2f72ea5` |
| ARM64 preview, `15.0.20261211.2` | `vhci-hcd.ko` (in `system_ext`) | `cc267d8ce6775841fb06bc7f58567a87cb544b7453c6ad2f3c575eda04eea2b1` |

A build from these sources reproduces the code but not the same bytes: the kernel embeds the
build host, the user and the time.
