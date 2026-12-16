# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

WSA-Next puts Android 15, built from AOSP (`android-15.0.0_r36`), and a Linux 6.18 kernel on top of Microsoft's discontinued Windows Subsystem for Android 2407 host. Microsoft's Windows side (WsaClient, WsaService, the Hyper-V VM) and its Android 13 **vendor** partition stay unchanged. WSA-Next replaces the **system**, **system_ext** and **product** images and the kernel. **A migration to Rust is in progress (branch `rust-migration`):** the C++23 Windows app moved to `legacy/` and stays the shipping implementation and the behavioural reference; the repo root is a new Cargo workspace for a **separate product, WSA-Rust**: app crate `wsa-platform` (`apps/wsa-platform`), executable **`WSA-Rust.exe`**, its own settings key **`HKCU\Software\KVC\WSA`** (`wsa_win::settings::REG_KEY`; machine keys under `HKLM\Software\KVC\WSA`) and default install folder **`C:\Program Files\WSA`**. Its releases come from `github.com/rtaparay/wsa` (`wsa_manifest::sources`). The C++ in `legacy/` is still WSA-Next (`HKCU\Software\KVC\WSA-Next`, `C:\Program Files\WSA-Next`). Signing with an own certificate: `docs/firma-codigo.md`; public test certificates in `certs/` (never private keys). Plan and state: `docs/plan-migracion-rust.md` section 0 (Spanish). The Android side is C++, Soong and Make.

The repo holds two products that ship together in one signed manifest, each with its own version line (see `CHANGELOG.md`, which keeps them in separate sections):

- **The Windows app** (`legacy/src/`, versions like `0.4.3`; its Rust successor, the separate product WSA-Rust, in `crates/` + `apps/wsa-platform`): `WSA-Next.exe` (Rust: `WSA-Rust.exe`), one native executable that is the installer/updater GUI (Direct2D), the command line, and the background host.
- **The Android image** (`android/`, versions like `15.0.20261212.3`): device config, AOSP patches, kernel tooling.

## Commands

### Rust workspace (root)

```powershell
cargo build                                        # all crates + apps/wsa-platform
cargo test -p wsa-manifest                         # one crate; add a test name to run one test
cargo portable-test                                # crates that build on any OS (alias in .cargo/config.toml)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo build --release --target aarch64-pc-windows-msvc -p wsa-platform   # ARM64
pwsh .\scripts\build.ps1 [-Platform ARM64]         # release: bin\WSA-Rust.exe + language\ + build-receipt.json, checks hardening
pwsh .\scripts\build_msi.ps1 -AllowUnsigned       # bin\WSA-Rust.msi + .zip (its UpgradeCode must never change)
cargo xtask build|msi|sign-test                    # the same three in Rust (same .exe and MSI; scripts\ stays as the reference)
cargo xtask package|app|catalog|check              # release tooling: components and manifest, the MSI in it, its catalog, a check of it all
# Test build that runs whole without the publisher's certificate: scripts\build.ps1 -TestPublisher, then scripts\sign-test.ps1 -File bin\WSA-Rust.exe
```

`.cargo/config.toml` applies the hardening of the C++ build (static CRT, `control-flow-guard`, `/Brepro`, `/CETCOMPAT` on x64). Toolchain pinned in `rust-toolchain.toml`. Setup of a Windows machine: `docs/instalar-rust.md`.

Workspace rules: portable crates (`wsa-proto`, `wsa-lang`, `wsa-manifest`, `wsa-unpack`, `wsa-apk`, `wsa-usbip`, `wsa-nci`, `wsa-at`, `wsa-9p`, `wsa-bt-stack`) are `#![forbid(unsafe_code)]`, sans-IO, no Windows dependencies, and must build on any OS; Windows APIs go only in `wsa-win` (generic Win32/COM/WinTrust/WMI/registry), `wsa-hyperv` (HCS, Hyper-V sockets, `StopToken`) and `wsa-net` (WinHTTP): these are `#![cfg(windows)]`, may use `unsafe` only in modules that `#![allow(unsafe_code)]`, and every `unsafe` block needs a `// SAFETY:` comment. On top of them, all Windows-only: `wsa-core` (install/update/backup/WSA settings), `wsa-bridges` (simple bridges), `wsa-usb`, `wsa-telephony`, `wsa-biometrics` (Hello and root: deny on doubt), `wsa-bluetooth`, `wsa-keymap`, `wsa-host` (background host: bridges plug in as `wsa_host::Bridge`), `wsa-cli` (parsing, help, the `Backend` trait). `apps/wsa-platform` joins them: `main.rs` dispatches the modes, `background.rs` lists the host's bridges, `backend/` holds the commands over the `System` trait (tests use a fake; never touch the real installation). `wsa-app` is what the command line and the window share (`System`, host settings); `wsa-gui` is the GUI toolkit (read its `win.rs` first), `wsa-dialogs` the apps panel and dialogs, `wsa-window` the main window. Each crate ports specific `legacy/` files (named in its module docs) and must keep their exact behaviour, limits and output. `wsa-proto` is the single definition of the vsock wire formats. Translations and resources are edited in `resources/` (the root copy, product name WSA-Rust); `legacy/src/resources/` is frozen (WSA-Next).

`legacy/` is git-ignored: a local copy of the C++ original with bugs fixed, absent from a clone. Never commit it; tests that read it must return when it is missing.

### Legacy C++ Windows app (needs PowerShell 7: `pwsh`, not Windows PowerShell 5.1)

```powershell
pwsh .\legacy\build.ps1               # Release x64 -> bin\WSA-Next.exe (+ bin\language\*.lng, bin\build-receipt.json)
pwsh .\legacy\build.ps1 -Configuration Debug # -> bin\WSA-Next_debug.exe
pwsh .\legacy\build.ps1 -Platform ARM64 # -> bin\arm64\
pwsh .\legacy\build.ps1 -Rebuild | -Clean
pwsh .\legacy\build_msi.ps1 -AllowUnsigned # MSI + portable zip from bin\ (official packages need a signed exe)
legacy\bin\WSA-Next.exe lng-check     # check translations: missing strings and broken placeholders
legacy\bin\WSA-Next.exe help          # CLI help (the CLI is defined in legacy/src/app/Cli.cpp)
```

`legacy/build.ps1` needs the v145 toolset (Visual Studio 2026). It finds the toolchain itself: the newest VS that has the project's toolset, the newest complete Windows SDK. It builds with `/W4 /WX /sdl /guard:cf`, CET and `/Brepro`, so every warning fails the build. It throws if any source changes while it compiles.

### Tests

The tests are standalone programs, not part of `WSA-Next.vcxproj` and with no test framework. Each test `#include`s the `.cpp` it tests and checks with `assert`. Build and run one from a VS x64 Developer PowerShell in `legacy/` (the command also appears in `legacy/src/usb/README.md`). They are being ported to `cargo test` in the Rust crates:

```powershell
cl /nologo /std:c++latest /EHsc /W4 /WX /utf-8 /DNOMINMAX /DWIN32_LEAN_AND_MEAN /DUNICODE /D_UNICODE /Isrc /FeHostTest.exe src\usb\tests\HostTest.cpp advapi32.lib ws2_32.lib; .\HostTest.exe
```

- `legacy/src/usb/tests/{InventoryTest,HostTest,ExporterTest}.cpp`: `ExporterTest` also needs `src\usb\WinUsbDevice.cpp` on the command line.
- `legacy/src/nfc/tests/CardTest.cpp`: a fake PC/SC card.
- Guest side on Linux: `c++ -std=c++17 -Wall -Wextra -Werror session.cpp session_test.cpp` in `android/device/wsa/wsa_x86_64/usb/`. It is also a `cc_test_host` in that folder's `Android.bp`.
- Kernel-side tests: their build lines are in the header comments (`android/tools/kernel/kernelsu/mount-guard-test.c`, `scripts/android/kernel/usbip-test.cpp`).

### Android image (Linux or WSL2, a full AOSP checkout)

```sh
scripts/android/build.sh /path/to/aosp [vendor_wsa_dir] [userdebug|user]           # wsa_x86_64
scripts/android/fetch_gms.sh /path/to/aosp
WSA_PRODUCT=wsa_x86_64_gapps scripts/android/build.sh /path/to/aosp [vendor_wsa_dir] userdebug
```

Every script of `scripts/` is also a `cargo xtask` command in Rust (`cargo xtask help`; table in `docs/compilacion.md` 3.4): `image`, `kernel`, `gms`, `deploy`... The scripts are the reference until a real AOSP build has used the commands, so a fix goes into both. The exception is `scripts/android16/build-android16.ps1` (with `android16.sh`), an experimental Android 16 build without an xtask command: it adapts a copy of the tree, and patches ported to 16 go in `android/patches-16/` (`docs/android-16.md`).

`build.sh` rsyncs `android/device/wsa/` into the AOSP tree and applies `android/patches/<aosp project path>/*.patch` in name order. It skips a project whose stack is already applied, then lunches, builds and converts the result to VHDX. The kernel is built separately with `scripts/android/kernel/build-kernel.sh`. `scripts/android/deploy-test.ps1 -ImagesDir <dir> [-FreshData]` installs the images into a registered WSA and checks the boot over adb at `127.0.0.1:58526`.

## Architecture

### Host ↔ guest bridges (the core pattern)

The background host (`WSA-Next.exe <x> --background`, dispatched in `legacy/src/app/main.cpp` → `WN::Host::RunBackground`) talks to Android over Hyper-V sockets (vsock in the guest). Each feature is a pair:

- the Windows side in `legacy/src/<feature>/` (`bluetooth`, `biometrics`, `nfc`, `usb`, `wifi`, `proxy`, `telephony`, `keymap`, and `host/Folders`, `host/Share` and others);
- an Android HAL or daemon in `android/device/wsa/wsa_x86_64/<feature>/`, with its `.rc`, `Android.bp` and a SELinux `.te` in `sepolicy/system_ext/private/`.

Each bridge has its own vsock port, named by a four-character tag (`WSBT`, `WSFP`, `WSEV`, `WSRL`, `WSPX`/`WSPD`, `WSNF`, `WSUB`, …). The wire format is defined twice: `legacy/src/<feature>/Protocol.h` (namespace `WN::<Feature>`) and `android/.../<feature>/protocol.h` (namespace `wsa::<feature>`). Each says it is "kept in step" with the other. **A protocol change must edit both headers.** The README section "How it fits together" maps every bridge to its port.

Code shared directly: `android/device/wsa/wsa_x86_64/nfc/NciController.{cpp,h}` is compiled into both the Windows NFC bridge and Android's NFC HAL (`build.ps1` hashes it as a build input).

### Windows app layout (`legacy/src/`, namespace `WN::*`)

- `app/`: entry point and CLI. `main.cpp` sends each argv shape to the background host, the folder server, `Cli::Run`, or the GUI (`Ui::MainWindow`).
- `core/`: install, update, uninstall, backup, release manifest, root modes (`Magisk`, `KernelSu`).
- `install/`: unpacks and registers the WSA package. `net/`: WinHTTP downloader. `apk/`: APK and bundle handling (with `third_party/puff`).
- `gui/`: the Direct2D window. `MainWindow*.cpp` is one class split across several files.
- `support/`: JSON, settings, SHA-256, signature checks, WMI, handle wrappers.
- `third_party/zstd` and `third_party/puff` are vendored decoders.

New source files must be added to **both** `WSA-Next.vcxproj` and `WSA-Next.vcxproj.filters`.

### Strings and translations

User-facing strings are `IDS_*` IDs (`resources/resource.h`; legacy copy in `legacy/src/resources/`), with English in `resources/lang/en.rc`. The 20 translations are `resources/language/*.lng` files with `numeric-id=text` lines. Changes ship "in all 20 languages": a new or changed string goes into `en.rc` and every `.lng` file. Keep `{}` placeholders in the same order; numbered `{0}` placeholders may move. The CLI stays English so scripts can parse it. A new `.lng` file needs a `CopyFileToFolders` entry in both project files.

### Android side

- `wsa_common.mk` is shared by every product. `wsa_gapps_common.mk` is shared by the Google Play variants. The ARM64 products (`device/wsa/wsa_arm64/`, experimental) inherit `wsa_x86_64/wsa_common.mk` and reuse its sepolicy and HALs, so editing `wsa_x86_64/` affects ARM64 too.
- The daemons also exist in Rust (`<feature>/rust/`, modules `<name>_rust`, shared code in `android/device/wsa/common/rust`), off by default: `WSA_RUST_DAEMONS=true scripts/android/build.sh ...`. Until they have run in an image, a behaviour change goes into both. Check them without AOSP: `scripts/android/check-daemons.sh`. `crates/wsa-proto` and `crates/wsa-nci` are compiled there too: keep them at Rust 1.81, edition 2021, without dependencies.
- Every AOSP change is a small numbered patch in `android/patches/<project>/`. The README's "AOSP patches" table explains each one. New patches take the next number in that project's folder.
- `vendor/wsa` (Microsoft's apps and code derived from them) and the Google apps are **not** in the repo and must never be committed. `.gitignore` blocks `*.apk`, `*.jar`, `*.img`, `*.vhdx`, `*.ko`, `vendor/` and signing keys. Without `vendor/wsa` the tree builds plain Android 15.
- `scripts/android/package-release.sh` builds the release (zstd components + `manifest.json`). The manifest is signed with a catalog, and an official `WSA-Next.exe` refuses unsigned releases.

## Conventions

- **Product name:** everything of this product says WSA-Rust (app, Android image, scripts, docs). "WSA-Next" stays only for the original product: copyright headers, `legacy/`, `graphics/patches/`, links to `wesmar/wsa-next`, history, and text that tells both apart. Never rename these identifiers: the cryptographic labels in `wsa-bridges` (`identity.rs`, `share/mod.rs`), the SMB account `wsa-next`, `org.wsanext.*`, `WsaNextRegistration`, `wsa-next-touch`, `wsa-next-bluetooth.certificate`, and `HKCU\Software\KVC\WSA-Next\GraphicsBackend`, which is compiled into `libGLESv2.dll`.
- Line endings: `android/**`, `*.sh` and `*.patch` must stay LF (Soong, bash and `git apply` read them). `*.ps1`, `*.vcxproj`, `*.filters` and `*.slnx` are CRLF.
- Source files start with the header `// WSA-Next © 2026 Marek Wesołowski - wesmar`. Android files often add an SPDX line.
- Every user-visible change gets a `CHANGELOG.md` entry in the matching section (Windows app or Android image), naming the issue or discussion number. Commit messages look like `WSA-Next 0.4.3 and Android 15.0.20261212.3: <summary> (#issue)`.
- `README.es.md` is the Spanish README, shorter: what a user needs, with links to `README.md` for the rest. A change to the status, installing, commands or building goes into both.
- `README.md` (about 2,000 lines) is the design document: each feature's section explains why it works the way it does. Read the relevant section before changing a subsystem. `legacy/src/usb/README.md`, `legacy/src/bluetooth/README.md` and `android/tools/kernel/README.md` go deeper.
