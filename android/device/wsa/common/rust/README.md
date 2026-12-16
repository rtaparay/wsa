# WSA-Rust's Android daemons in Rust

Each daemon of `device/wsa/wsa_x86_64/<feature>/` has a port to Rust beside its C++ source, in
`<feature>/rust/`. **The C++ daemons are the ones that ship.** The Rust ones are off until an image
with them has been built and tested; they have only been checked without an AOSP tree (below).

## The switch

One product variable, `WSA_RUST_DAEMONS` in `wsa_x86_64/wsa_common.mk` (shared by every product,
ARM64 included), picks one set or the other, for all the daemons at once. It is `false` by default.

```sh
WSA_RUST_DAEMONS=true scripts/android/build.sh /path/to/aosp [vendor_wsa_dir] userdebug
```

`build.sh` sets the variable in its copy of the device tree. Without `build.sh`, set it in
`wsa_common.mk`. Build without the environment variable to go back to C++.

The variable does two things:

- `PRODUCT_PACKAGES` gets `wsa-proxy_rust` instead of `wsa-proxy`, and so on.
- The Soong variable `wsa.rust_daemons` enables the Rust modules and disables the C++ ones. Both
  install the same file, and the build refuses two modules that do.

A Rust module is named `<name>_rust` and has `stem: "<name>"`: the path in the image, the `.rc` and
the SELinux label (`file_contexts`) are the ones of the C++ daemon, and the policy does not change.

| C++ module | Rust module | Sources |
|---|---|---|
| `wsa-proxy` | `wsa-proxy_rust` | `proxy/rust` |
| `wsa-wifi` | `wsa-wifi_rust` | `wifi/rust` |
| `wsa-touch` | `wsa-touch_rust` | `touch/rust` |
| `wsa-usb` | `wsa-usb_rust` | `usb/rust` |
| `wsa-folders` | `wsa-folders_rust` | `folders/rust` |
| `wsa-smbd` | `wsa-smbd_rust` | `smb/rust` |
| `wsa-mms` | `wsa-mms_rust` | `telephony/rust` |
| `wsa-elevated`, `wsa-elevate-exec`, `wsa-zero` (`0`) | the same with `_rust` | `elevate/rust` |
| `android.hardware.bluetooth-service.wsa` | the same with `_rust` | `bluetooth/rust` |
| `android.hardware.biometrics.fingerprint-service.wsa` | the same with `_rust` | `fingerprint/rust` |
| `android.hardware.nfc-service.wsa` | the same with `_rust` | `nfc/rust`, and `crates/wsa-nci` (`libwsa_nci`, copied by `build.sh`) |
| `wsa-magisk`, `wsa-kernelsu` (shell) | the same with `_rust` | `magisk/rust`, `kernelsu/rust`, and `common/rust/wsa-rootmode` |
| `wsa_houdini_mountpoint`, `wsa_houdini64_mountpoint` (shell) | the same with `_rust` | `houdini/rust` |
| the proxy of `libwebviewchromium_plat_support.so` | the same with `_rust` | `ndk_translation/rust` (`no_std`, as the C++ one has no C++ library) |

Still not Rust, because it cannot be: `wsa_arm64/audio` (HIDL has no Rust backend) and
`wsa_x86_64/registration` (Android starts broadcast receivers as Java classes).

In the HALs binder is only in `service.rs`, behind the feature `platform`, which Soong sets: `check-daemons.sh` does
not compile it.

`wsa-zero` takes AOSP's `su` out of the image with `overrides`, which `rust_binary` does not have:
`wsa_common.mk` sets `EXECUTABLES.wsa-zero_rust.OVERRIDES`, the variable that property ends up in.

## What is here

- **`Android.bp`**: `wsa_rust_daemon_defaults` (a daemon) and `wsa_rust_daemon_test_defaults` (its unit
  tests on the build machine, `m wsa-proxy_rust_test`).
- **`wsa-guest`** (`libwsa_guest`): the system calls the daemons share. Its public API is frozen: add
  to it, do not change it.
- **`wsa-proto`** (`libwsa_proto`): the wire formats, from `crates/wsa-proto` of this repository, the
  crate the Windows app uses. `build.sh` copies its sources into `src/` (`sync-crates.sh`), so there is no
  second definition to keep in step. AOSP's rustc (1.81) is older than the one of the repository:
  the crate declares it as its `rust-version`.
- **`wsa-rootmode`** (`libwsa_rootmode`): what the starts of Magisk and KernelSU-Next share.
- `scripts/android/check-daemons.sh`, or `cargo xtask daemons-check`: the checks below.

| `wsa_guest` module | |
|---|---|
| `vsock` | `listen(port, backlog)`, `accept_host` (the Windows host, CID 2, or nobody: anything else is closed and logged), `accept`, `connect`, `HOST_CID` |
| `socket` | `Socket`: `accept`, `listen`, `recv`, `send`, `recv_exact`, `send_all`, `shutdown_write`, `shutdown_both`, `set_nonblocking`; `listen_loopback` |
| `control` | `control_socket(name)`: a socket init made (`socket` in the `.rc`) |
| `poll` | `poll(fds, timeout_ms)`, `entry(fd, events)` |
| `stream` | `Accumulator` (whole messages of a stream read without blocking), `Fixed<N>` |
| `property` | `set`, `get`, `wait_for` (no polling). Android only |
| `uinput`, `input` | a uinput device and its events |
| `logger`, `errno` | `logger::init(tag)` for the `log` macros; `errno::text` writes an error as `strerror` does |

## Rules

- Crates: only the ones of `external/rust/android-crates-io` in `android-15.0.0_r36`, pinned to its
  versions in the `Cargo.toml` files (`libc` 0.2.161, `log` 0.4.22). No `build.rs`.
- rustc 1.81.0 (`build/soong/rust/config/global.go`), edition 2021, no unstable features, and Soong's
  lints for `device/`: warnings, missing docs and `unsafe` without a `// SAFETY:` comment are errors.
- A daemon keeps the limits, log lines and exit behaviour of its C++ source, and takes the wire format
  only from `wsa_proto`. A fix goes into both.
- One difference is meant: the C++ daemons read the host's messages with blocking loops from inside
  their only `poll` loop, so a host that stops in the middle of a message stalls the daemon. The Rust
  ones read what is there and wait for the rest in `poll` (`stream::Accumulator`).
- The `Cargo.toml` files are only for the checks: Soong does not read them, and they are not part of the
  repository's workspace.

## Checks without AOSP

`check-daemons.sh` compiles every crate for `x86_64-linux-android` and `aarch64-linux-android` from a copy made as
`build.sh` makes it, with AOSP's rustc version, edition and lints:

```sh
rustup toolchain install 1.81.0 --profile minimal --target x86_64-linux-android --target aarch64-linux-android
scripts/android/check-daemons.sh /tmp/wsa-rust-check
```

The unit tests drive the daemons' loops over real sockets, so they run on Linux (WSL will do):

```sh
cargo test --manifest-path android/device/wsa/wsa_x86_64/proxy/rust/Cargo.toml
```

`wsa-touch` has one more test that makes a real uinput device (`-- --ignored`, as root).

What only an image shows: the link against bionic and liblog as Soong does it, each daemon under its
SELinux domain, and the features themselves with Windows on the other side.
