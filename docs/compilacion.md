# Compilación en Windows, Linux y macOS

> **Estado:** guía para el proyecto Rust descrito en el [plan](plan-migracion-rust.md). Los
> comandos con `cargo` funcionarán cuando exista el workspace (fase 0). Hasta entonces, el único
> camino es el de C++ (sección 1).

> **Antes de empezar:** instala Rust siguiendo [instalar-rust.md](instalar-rust.md).

## Qué se puede compilar en cada sistema

`WSA-Rust.exe` **solo se ejecuta en Windows 11** (x64 o ARM64), porque depende de Hyper-V, del
Host Compute Service y de WSA 2407. Linux y macOS son **hosts de desarrollo**.

| Tarea | Windows | Linux | macOS |
|---|:---:|:---:|:---:|
| Compilar y probar los crates portables (`wsa-proto`, `wsa-lang`, `wsa-manifest`, `wsa-unpack`, `wsa-apk`, `wsa-bt-stack`, `wsa-usbip`, `wsa-nci`, `wsa-at`, `wsa-9p`) | ✅ | ✅ | ✅ |
| Fuzzing (`cargo-fuzz`) | ⚠️ (limitado) | ✅ | ✅ |
| Compilar `WSA-Rust.exe` (x64/ARM64) | ✅ nativo (MSVC) | ✅ cruzado (`cargo-xwin`) | ✅ cruzado (`cargo-xwin`) |
| Ejecutar las pruebas de los crates de Windows | ✅ | ❌ | ❌ |
| Versión oficial firmada y reproducible | ✅ (único camino admitido) | ❌ | ❌ |
| Generar `WSA-Rust.msi` (`scripts\build_msi.ps1`, COM de Windows Installer) | ✅ | ❌ | ❌ |
| Imagen Android y daemons en AOSP (`scripts/android/build.sh`) | ⚠️ solo en WSL2 | ✅ | ❌ (usar una VM o contenedor Linux) |
| Daemons Android sin AIDL, compilación rápida con `cargo ndk` | ✅ | ✅ | ✅ |

---

## 1. WSA-Next en C++ (`legacy/`, solo Windows)

> `legacy/` no está en el repositorio: es una copia local del original
> ([wesmar/wsa-next](https://github.com/wesmar/wsa-next)) con fallos corregidos. No hace falta para
> compilar WSA-Rust; sin ella, omite esta sección.

Requisitos:

- **Visual Studio 2022 o posterior**, o Build Tools, con la carga «Desarrollo de escritorio con
  C++» y el toolset que indica `WSA-Next.vcxproj` (v145). Para ARM64, también las herramientas
  MSVC de ARM64.
- **Windows SDK 10** completo: `rc.exe`, cabeceras `um` y bibliotecas del target.
- **PowerShell 7** (`pwsh`). `scripts\build.ps1` no funciona con Windows PowerShell 5.1.

```powershell
pwsh .\legacy\build.ps1                       # Release x64   -> legacy\bin\WSA-Next.exe
pwsh .\legacy\build.ps1 -Configuration Debug  # Debug x64     -> legacy\bin\WSA-Next_debug.exe
pwsh .\legacy\build.ps1 -Platform ARM64       # Release ARM64 -> legacy\bin\arm64\WSA-Next.exe
pwsh .\legacy\build.ps1 -Rebuild              # recompilar todo
pwsh .\legacy\build.ps1 -Clean                # borrar obj\ y la salida
pwsh .\legacy\build_msi.ps1 -AllowUnsigned    # MSI + ZIP de prueba (sin firma)
legacy\bin\WSA-Next.exe lng-check             # comprobar traducciones
```

---

## 2. Windows (nativo, objetivo final)

### 2.1 Requisitos

1. Visual Studio Build Tools con MSVC y Windows SDK, como en la sección 1. Rust usa el enlazador
   de MSVC.
2. **Rust con rustup** (<https://rustup.rs>). El repositorio fija la versión en
   `rust-toolchain.toml`, y `rustup` la instala sola al primer `cargo`.
3. Targets:
   ```powershell
   rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
   ```
4. PowerShell 7.

### 2.2 Compilar

Con el script (recomendado):

```powershell
pwsh .\scripts\build.ps1                       # Release x64   -> bin\WSA-Rust.exe + bin\language\
pwsh .\scripts\build.ps1 -Platform ARM64       # Release ARM64 -> bin\arm64\WSA-Rust.exe
pwsh .\scripts\build.ps1 -Configuration Debug  # -> bin\WSA-Rust_debug.exe
pwsh .\scripts\build.ps1 -Rebuild              # recompilar todo
pwsh .\scripts\build.ps1 -Clean                # borrar la salida
```

Lo mismo con la herramienta en Rust, que da el mismo ejecutable:

```powershell
cargo xtask build [--configuration Debug] [--platform ARM64] [--test-publisher] [--rebuild] [--clean] [--out <carpeta>]
cargo xtask msi [--platform ARM64] [--allow-unsigned] [--sign-script <programa o .ps1>]
cargo xtask sign-test --file bin\WSA-Rust.exe     # certificado de prueba
```

Además de llamar a `cargo build --locked`, quita del `.exe` las rutas de este PC, comprueba el
endurecimiento (CFG, CET en x64, ASLR, DEP, CRT estático, DLL solo desde System32), escribe
`build-receipt.json` con los hashes de entradas y salidas, y se detiene si las fuentes cambian
mientras compila. Con las mismas fuentes y el mismo enlazador, el `.exe` sale idéntico.

Directamente con Cargo:

```powershell
cargo build --release -p wsa-platform --target x86_64-pc-windows-msvc
cargo build --release -p wsa-platform --target aarch64-pc-windows-msvc
# salida: target\<target>\release\WSA-Rust.exe
```

Las opciones de endurecimiento viven en `.cargo/config.toml`, así que se aplican también con
`cargo` directo:

```toml
[target.x86_64-pc-windows-msvc]
rustflags = [
  "-C", "target-feature=+crt-static",     # CRT estática, igual que /MT
  "-C", "control-flow-guard",             # /guard:cf
  "-C", "link-arg=/Brepro",               # salida reproducible
  "-C", "link-arg=/CETCOMPAT",            # CET, solo en x64
]

[target.aarch64-pc-windows-msvc]
rustflags = [
  "-C", "target-feature=+crt-static",
  "-C", "control-flow-guard",
  "-C", "link-arg=/Brepro",
]
```

`scripts\build.ps1` añade `--remap-path-prefix=<repo>=.`, que sustituye a `/pathmap`, porque depende de la
ruta local.

Perfil Release (en `Cargo.toml`), pensado para el tamaño:

```toml
[profile.release]
opt-level = "s"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
debug = "line-tables-only"   # el PDB queda aparte, como hoy
```

### 2.3 Pruebas

```powershell
cargo test --workspace                       # todo, incluidos los crates de Windows
cargo test -p wsa-usbip                      # un crate
cargo test -p wsa-manifest rejects_bad_path  # una prueba concreta
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check
bin\WSA-Rust.exe lng-check
```

La integración con WSA real sigue usando `scripts/android/deploy-test.ps1` y las pruebas de
aceptación de `src/usb/README.md` y `src/bluetooth/README.md`.

### 2.4 Empaquetar y firmar

#### Para pruebas (certificado de prueba)

Desde la raíz del repositorio, en PowerShell 7 y en este orden:

```powershell
.\scripts\build.ps1 -TestPublisher                                                  # 1. compila
.\scripts\sign-test.ps1 -File bin\WSA-Rust.exe                                      # 2. firma el programa
.\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1          # 3. crea y firma el MSI
```

El paso 3 deja `bin\WSA-Rust.msi` y `bin\WSA-Rust.zip`, y reemplaza los que hubiera. Si
`bin\WSA-Rust.exe` ya está compilado con `-TestPublisher` y firmado, basta con repetir ese paso.

- `-AllowUnsigned`: acepta un programa sin una firma de confianza para Windows. La del certificado
  de prueba no lo es.
- `-SignScript .\scripts\sign-test.ps1`: firma también el MSI con el certificado de prueba.

Sin `-AllowUnsigned`, el script se detiene con este error aunque el programa esté firmado:

```text
bin\WSA-Rust.exe is not signed (UnknownError). Sign it first, or pass -AllowUnsigned for a test build.
```

`UnknownError` significa que Windows no confía en la raíz del certificado de prueba: es lo esperado.

**No distribuyas estos archivos:** son solo para tus pruebas. Cómo funciona el certificado:
[firma-codigo.md](firma-codigo.md), sección 4.8. Cómo instalar el resultado:
[instalar-y-ejecutar.md](instalar-y-ejecutar.md).

#### Versión oficial (certificado comprado)

```powershell
.\scripts\build.ps1                                          # sin -TestPublisher
# firma bin\WSA-Rust.exe con el certificado del editor
.\scripts\build_msi.ps1 -SignScript C:\privado\firmar.ps1    # sin -AllowUnsigned
```

Para ARM64, añade `-Platform ARM64` a `build.ps1` y a `build_msi.ps1`; la salida va a `bin\arm64\`.

#### El MSI

El MSI tiene su propio `UpgradeCode`, que no debe cambiar nunca. Se puede revisar sin instalarlo con
`msiexec /a bin\WSA-Rust.msi /qn TARGETDIR=<carpeta>`.

La firma Authenticode de la versión oficial se hace en Windows con el certificado del editor.

---

## 3. Linux

### 3.1 Desarrollo de los crates portables

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh    # o el paquete rustup de tu distribución
cargo test -p wsa-proto -p wsa-lang -p wsa-manifest -p wsa-unpack -p wsa-apk \
           -p wsa-bt-stack -p wsa-usbip -p wsa-nci -p wsa-at -p wsa-9p
cargo clippy -p wsa-proto -p wsa-manifest --all-targets -- -D warnings
```

Los crates de Windows (`wsa-win`, `wsa-core`, `wsa-gui` y los demás) declaran
`#![cfg(windows)]` o restringen su target, así que `cargo test` sobre los portables no intenta
compilarlos. El alias del workspace `cargo portable-test`, definido en `.cargo/config.toml`, ejecuta
la lista de arriba.

Comprobar una traducción sin Windows:

```sh
cargo run -p wsa-lang --example lng-check -- src/resources/language/es.lng
```

### 3.2 Fuzzing

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
cd crates/wsa-manifest && cargo +nightly fuzz run manifest -- -max_total_time=600
```

Objetivos previstos: `manifest`, `tar`, `zstd`, `zip`, `axml`, `hci`, `l2cap`, `sdp`, `rfcomm`,
`usbip`, `nci`, `at` y `p9`.

### 3.3 Compilar `WSA-Rust.exe` en cruzado

[`cargo-xwin`](https://github.com/rust-cross/cargo-xwin) descarga la CRT de MSVC y el Windows SDK, y
compila con `clang-cl` y `lld-link`.

```sh
# Requisitos: LLVM con clang, lld y llvm-rc (para los recursos .rc)
sudo apt install clang lld llvm        # Debian/Ubuntu; en Fedora: dnf install clang lld llvm
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo install --locked cargo-xwin

cargo xwin build --release -p wsa-platform --target x86_64-pc-windows-msvc
cargo xwin build --release -p wsa-platform --target aarch64-pc-windows-msvc
# salida: target/<target>/release/WSA-Rust.exe
```

Notas:

- Al descargar la CRT y el SDK, `cargo-xwin` acepta en tu nombre la licencia de Microsoft para
  esos componentes. Revísala antes de usarlo.
- El `.exe` cruzado sirve para desarrollo y para comprobaciones de CI. **No es la versión oficial:**
  la toolchain es distinta, así que el hash difiere del de una compilación con MSVC.
- No se recomienda el target `x86_64-pc-windows-gnu` (MinGW): no aplica CFG ni CET igual y se
  aleja del binario publicado.
- Para probarlo hace falta una máquina Windows 11 con WSA 2407. Wine no sirve: no hay Hyper-V.

### 3.4 Imagen Android y daemons en Rust (AOSP)

Requisitos y pasos del `README.md` (sección *Building*): unos 150 GB para el checkout, 100 GB o más
de salida y 16 GB de RAM más swap.

```sh
repo init -u https://android.googlesource.com/platform/manifest -b android-15.0.0_r36 --depth=1
repo sync -c -j8
scripts/android/build.sh /ruta/a/aosp [vendor_wsa_dir] [userdebug|user]
scripts/android/fetch_gms.sh /ruta/a/aosp
WSA_PRODUCT=wsa_x86_64_gapps scripts/android/build.sh /ruta/a/aosp [vendor_wsa_dir] userdebug
```

Los mismos pasos con las herramientas en Rust (necesitan `rustup` en Linux o WSL2, desde la raíz de este
repositorio; `cargo xtask help` los explica):

| Script de `scripts/android/` | Comando |
|---|---|
| `build.sh` | `cargo xtask image <aosp> [vendor_wsa] [userdebug\|user]` |
| `fetch_gms.sh` | `cargo xtask gms <aosp> [trabajo] [x86_64\|arm64]` |
| `kernel/build-kernel.sh` | `cargo xtask kernel x64\|arm64 <kernel> <kernelsu-next> <salida>` |
| `kernel/test-usbip.sh` | `cargo xtask usbip-test <salida>/wsa-rust` |
| `kernel/port-ack.py`, `kernel/fix-ack-618.py` | `cargo xtask port-ack <K>`, `cargo xtask fix-ack <K>` |
| `check-daemons.sh`, `sync-crates.sh` | `cargo xtask daemons-check <trabajo>`, `cargo xtask sync-crates <crate> <destino>` |
| `collect-play-apps.ps1`, `integrate-play-apps.sh` | `cargo xtask collect-play`, `cargo xtask integrate-play <aosp> <apps>` |
| `deploy-test.ps1`, `appcompat-test.ps1` | `cargo xtask deploy --images <dir>`, `cargo xtask appcompat` (Windows) |
| `package-release.sh` (con `patch-wsldevicehost.py`) | `cargo xtask package` |
| `patch-ndk-translation.py` | `cargo xtask patch-ndk-translation <archivo>` (`image` ya lo hace) |
| `dexcompat.py`, `split_ms_classes.py` | `cargo xtask dexcompat <árbol> <salida>`, `cargo xtask split-classes ...` |
| `extract_images.sh`, `make_stock_initrd.sh` | `cargo xtask extract-images <entrada> <trabajo>`, `cargo xtask stock-initrd <ent> <sal>` |

Están comparados con los scripts sobre datos simulados; una compilación real de AOSP aún no los ha usado.

Desde la fase 7, `build.sh` también sincroniza `crates/wsa-proto` en
`device/wsa/common/rust/wsa-proto`, y Soong compila los `rust_binary` con el prebuilt de Rust de
AOSP. No usa Cargo ni tu `rustup`.

Para iterar rápido sobre un daemon sin AIDL (sin compilar AOSP):

```sh
cargo install cargo-ndk
rustup target add x86_64-linux-android aarch64-linux-android
export ANDROID_NDK_HOME=/ruta/al/android-ndk
cargo ndk -t x86_64 -p 35 build --release --manifest-path android/device/wsa/wsa_x86_64/proxy/Cargo.toml
```

El `Cargo.toml` de cada daemon existe solo para este uso. Debe depender únicamente de crates que
también estén en `external/rust/crates` de AOSP.

---

### 3.5 Android 16 (experimental)

`scripts/android16/build-android16.ps1` prepara y compila Android 16 dentro de WSL2. Sin parámetros solo muestra
el plan. **Todavía no da una imagen que funcione:** faltan `vendor/wsa`, que no está en este repositorio, y
adaptar 23 de los 60 parches. Requisitos, pasos y cómo adaptarlos: [android-16.md](android-16.md).

## 4. macOS

### 4.1 Crates portables y fuzzing

Igual que en Linux (secciones 3.1 y 3.2). Funciona en Apple Silicon (`aarch64-apple-darwin`) y en
Intel.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo portable-test
```

### 4.2 Compilar `WSA-Rust.exe` en cruzado

```sh
brew install llvm                       # clang, lld, llvm-rc
export PATH="$(brew --prefix llvm)/bin:$PATH"
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo install --locked cargo-xwin
cargo xwin build --release -p wsa-platform --target x86_64-pc-windows-msvc
```

Valen las mismas notas que en Linux (sección 3.3): licencia, binario de desarrollo y no oficial,
prueba en Windows.

### 4.3 Imagen Android

AOSP no admite compilar la plataforma Android en macOS. Usa una VM o un contenedor Linux (por
ejemplo, Docker o UTM con Ubuntu, con disco y RAM suficientes) y sigue la sección 3.4. `cargo ndk`
sí funciona en macOS para los daemons sin AIDL.

---

## 5. Problemas frecuentes

| Síntoma | Causa probable | Solución |
|---|---|---|
| `LNK2038: mismatch detected for 'RuntimeLibrary'` al enlazar `wsa_ffi.lib` | Rust se compiló sin `+crt-static` y el C++ usa `/MT` | Comprobar `.cargo/config.toml`; recompilar con `pwsh .\scripts\build.ps1 -Rebuild` |
| Símbolos duplicados `ZSTD_*` | zstd presente en Rust y en `third_party/zstd` a la vez | Solo un lado descomprime (plan, R6) |
| `build_msi.ps1`: `WSA-Rust.exe is not signed (UnknownError)` | El programa lleva el certificado de prueba y falta `-AllowUnsigned` | `.\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1` (sección 2.4) |
| `scripts\build.ps1` falla en Windows PowerShell | Requiere PowerShell 7 | Ejecutar con `pwsh` |
| `cargo xwin`: `llvm-rc` o `lld-link` no encontrado | Falta LLVM en el `PATH` | Instalar `llvm`/`lld`; en macOS, añadir `$(brew --prefix llvm)/bin` al `PATH` |
| `cargo test` en Linux intenta compilar `windows-sys` | Se ejecutó `--workspace` completo | Usar `cargo portable-test` o `-p` con los crates portables |
| Soong: `module "libfoo" not found` en un `rust_binary` | El crate no existe en `external/rust/crates` del tag de AOSP | Elegir una dependencia disponible o prescindir de ella |
