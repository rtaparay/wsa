# KernelSU-Next module (optional root mode)

WSA-Rust's optional KernelSU-Next mode loads `kernelsu.ko`, a loadable kernel module built from
KernelSU-Next, into the kernel of these sources. It is GPL-2.0 like the kernel.

* **Source:** <https://github.com/KernelSU-Next/KernelSU-Next>, tag `v3.4.2` (commit
  `4c706b5938665866ebe16944a481a7b91e3396af`, version code 33355), unchanged apart from:
  1. `0001` under `CONFIG_X86_KERNEL_IBT`, the module does not call three kernel functions through
     pointers that have no live ENDBR64 on this kernel (`kallsyms_on_each_match_symbol` is sealed,
     two static SELinux functions are compiled without it). An indirect call to them stops the
     kernel with a control protection fault; the module uses the kernel's exported paths instead.
  2. `0002` `kernel_umount` keeps WSA's host mounts: the Windows folders and drives Android sees
     through virtiofs, 9p and SMB, and the share paths under `/mnt/pass_through`. Without it an app
     on KernelSU-Next's umount list would lose its Windows files, and the system its crash dumps.
     `mount-guard-test.c` checks the path rules on the build host:
     `cc -std=c11 -I <KernelSU-Next>/kernel/feature -o mount-guard-test mount-guard-test.c && ./mount-guard-test`
  3. `0003` marks Android's init by its SELinux domain as well as by pid 1. In WSA, pid 1 is
     Microsoft's `mini_init` and Android's init runs as another pid, so the module, loaded at
     `post-fs-data` before zygote, left init unmarked; the zygotes it starts inherited that, the
     `setresuid` hook never ran for apps, and the manager reported "Not installed" (no `su` for
     apps either). `ksud debug mark get <pid>` shows the state of a process.
* **Kernel side:** patch `0005` in `../patches` exports what the module needs, to a module named
  `kernelsu` only.
* **Build:** `../build-kernel.sh` builds the kernel and the module together (see `../README.md`).
  The module is built as `CONFIG_KSU=m`; on x64 with `CONFIG_KSU_X86_PATCH_SYSCALL_DISPATCHER=y`.

The module ships in the signed `system_ext` image (`/system_ext/etc/kernelsu/kernelsu.ko`, from
`android/device/wsa/wsa_x86_64/kernelsu`). It stays unloaded until the user turns KernelSU-Next
mode on in WSA-Rust. WSA-Rust then downloads the official KernelSU-Next manager of the same release
from its GitHub page, checks its SHA-256, and Android loads the module and starts the manager's
`ksud` before zygote. The kernel module admits only a manager signed with KernelSU-Next's key.

WSA-Rust adds no KernelSU modules of its own and ships none.
