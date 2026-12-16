# Arquitectura: de C++ a Rust

## 1. Contexto del sistema

WSA-Next conserva la parte Windows de WSA 2407 de Microsoft (WsaClient, WsaService, la VM de
Hyper-V y la partición vendor Android 13) y sustituye las imágenes `system`, `system_ext`,
`product` y el kernel. El ejecutable `WSA-Next.exe` cumple tres papeles:

1. **Instalador y actualizador:** GUI Direct2D y CLI. Lee un manifiesto firmado, descarga solo
   lo que cambió, verifica, descomprime y registra WSA.
2. **Host en segundo plano:** se programa al iniciar sesión, se lanza como
   `WSA-Next.exe <x> --background` y conecta con Android por sockets de Hyper-V (vsock en el
   invitado).
3. **Herramientas:** apps, APK, carpetas, copia de seguridad, root, USB, NFC y otras.

```mermaid
flowchart LR
    subgraph WIN["Windows 11"]
        HW(["Hardware del PC<br/>Bluetooth · Windows Hello · módem · lector NFC · USB"])
        EXE(["WSA-Next.exe<br/>GUI · CLI · host en segundo plano"])
        MS(["WsaClient · WsaService<br/>(Microsoft, sin cambios)"])
    end
    subgraph VM["VM Hyper-V · Linux 6.18"]
        HALS(["HAL y daemons WSA-Next<br/>bluetooth · huella · nfc · RIL · wsa-elevated · wsa-smbd<br/>wsa-folders · wsa-touch · wsa-wifi · wsa-proxy · wsa-usb · wsa-mms"])
        SYS(["Android 15<br/>system · system_ext · product"])
        VEN(["vendor Android 13<br/>(Microsoft)"])
    end
    HW --> EXE
    EXE -- "vsock: un puerto por puente" --> HALS
    MS --> VEN
    HALS --- SYS
    VEN --- SYS
```

Esta arquitectura de sistema **no cambia** con la migración. Cambia la estructura interna de
`WSA-Next.exe` y, de forma opcional, el lenguaje de los daemons del invitado.

## 2. Arquitectura actual (C++)

```
src/
  app/        main.cpp (despacho: GUI | CLI | --background | folders-server), Cli, Console, SetupActions
  gui/        MainWindow* (una clase en varios .cpp), AppsPanel, diálogos, Theme, Widgets, UIA
  core/       Install, Update, Uninstall, Backup, Release, Manifest, System, Magisk, KernelSu, ApkStore
  install/    Package (registro WinRT), Unpack (zstd/tar), Setup, Privacy, Traces
  net/        Downloader (WinHTTP)
  apk/        Zip, Bundle, AppManifest (AXML), Transfer, AppsInWindows
  host/       Host (RunBackground), Guest (HCS + hvsocket), AdbRelay, Folders (Plan9 de Windows), Share, Tray,
              Updates, Registration, Identity, AndroidLock, LastWindow
  bluetooth/  pila propia: H4, HCI, L2CAP, SDP, RFCOMM, Crypto, LeLink, ClassicLink, Scanner (WinRT)
  biometrics/ WindowsHello, HelloBridge (WSFP), ElevationBridge (WSEV)
  telephony/  AtModem, SimCard, Modem (mbnapi), ModemBridge (WSRL), MmsRelay (WSMM)
  usb/        Inventory (PnP), DriverBinding, WinUsbDevice, Exporter (USB/IP), UsbBridge (WSUB)
  nfc/        NfcBridge (WSNF) + android/.../nfc/NciController.cpp (compartido)
  wifi/ proxy/  puentes WSWF y WSPX/WSPD
  keymap/     Mapper, Profile, Overlay, GameWindow, Session, TouchLink (WSKM)
  support/    Json, Sha256, Signature, Settings (HKCU), Text, Wmi, Browser, Handle
  resources/  app.rc, en.rc (STRINGTABLE), resource.h (IDS_*), language/*.lng, iconos
```

Problemas estructurales que la migración resuelve:

- **Protocolos duplicados.** Cada puente define su formato en `src/<x>/Protocol.h` y en
  `android/.../<x>/protocol.h`, sincronizados a mano.
- **Lógica mezclada con E/S.** Por ejemplo, la pila Bluetooth analiza HCI y llama a WinRT en el
  mismo código, lo que impide probarla fuera de Windows.
- **Tests sueltos.** Cada uno se compila con `cl` a mano (`src/usb/tests`, `src/nfc/tests`) e
  incluye el `.cpp` que prueba.
- **Parsers de entradas no confiables escritos en C++.** Varios se ejecutan como administrador.

## 3. Arquitectura objetivo (Rust)

### 3.1 Workspace

```
Cargo.toml                 workspace, perfiles, [workspace.dependencies]
rust-toolchain.toml        versión estable fijada + targets x86_64/aarch64-pc-windows-msvc
deny.toml                  cargo-deny (licencias, avisos)
.cargo/config.toml         rustflags por target (CFG, CET, crt-static, Brepro, remap-path-prefix)
crates/
  # --- portables: #![forbid(unsafe_code)], compilan y se prueban en Windows, Linux y macOS ---
  wsa-proto/       no_std. Puertos, magics, cabeceras y mensajes de todos los puentes vsock
  wsa-lang/        .lng: parser, marcadores, lng-check, lng-export; tabla inglesa generada
  wsa-manifest/    manifest.json (serde) y validación
  wsa-unpack/      zstd en streaming + SHA-256 al vuelo + tar con rutas validadas
  wsa-apk/         ZIP, AXML, APK/APKS/XAPK/OBB, apk-info
  wsa-bt-stack/    H4, HCI, L2CAP, SDP, RFCOMM, cripto LE; máquinas de estado sans-IO
  wsa-usbip/       marcos USB/IP y WSU1, sesión, límites
  wsa-nci/         controlador NCI 2.0 (sustituye a NciController.cpp)
  wsa-at/          parser de comandos AT y modelo de SIM
  wsa-9p/          control de carpetas compartidas (WSFD); incluye un servidor 9P2000.L en
                   reserva: el producto sigue usando el servidor Plan9 de Windows (vp9fs.dll)
  # --- Windows: unsafe acotado, solo compilan para *-pc-windows-msvc ---
  wsa-win/         envoltorios seguros: handles, UTF-16, registro, COM/WinRT (apartamentos),
                   HCS, Hyper-V sockets, WinHTTP, WinTrust, WMI, BCrypt
  wsa-net/         descargador (WinHTTP: rangos, reintentos, IPv6→IPv4, HTTP/2↔1.1)
  wsa-core/        install, update, uninstall, backup/restore, release, system, magisk, kernelsu
  wsa-host-io/     Guest::find_vm / serve / connect con cancelación
  wsa-bridges/     un módulo por puente: bluetooth, hello, elevation, telephony, mms, nfc, usb,
                   wifi, proxy, folders, smb, apk, registration, touch, adb-relay
  wsa-host/        RunBackground, ciclo de vida de puentes, tray, updates, android-lock
  wsa-keymap/      keymapper
  wsa-gui/         ventana Direct2D/DirectWrite, widgets, tema, UIA
  wsa-cli/         comandos, ayuda y salida (inglés, estable)
  wsa-ffi/         staticlib de transición (fases 0–5): exporta extern "C" a WSA-Next.vcxproj
apps/
  wsa-platform/    binario final (fase 6): main + build.rs (app.rc, manifiesto, iconos)
xtask/             tareas: recibo de compilación, comprobación de protocol.h generados, empaquetado
```

### 3.2 Capas y dependencias

```mermaid
flowchart TB
    APP["apps/wsa-platform<br/>(main: despacho GUI / CLI / --background / folders-server)"]
    GUI["wsa-gui"]
    CLI["wsa-cli"]
    HOST["wsa-host"]
    KM["wsa-keymap"]
    BR["wsa-bridges"]
    CORE["wsa-core"]
    NET["wsa-net"]
    HIO["wsa-host-io"]
    WIN["wsa-win<br/>(único lugar con FFI a Win32/WinRT)"]
    subgraph PORT["Portables (Windows · Linux · macOS)"]
        PROTO["wsa-proto"]
        LANG["wsa-lang"]
        MAN["wsa-manifest"]
        UNP["wsa-unpack"]
        APK["wsa-apk"]
        BT["wsa-bt-stack"]
        USB["wsa-usbip"]
        NCI["wsa-nci"]
        AT["wsa-at"]
        P9["wsa-9p"]
    end
    APP --> GUI & CLI & HOST
    GUI --> CORE & LANG & WIN
    CLI --> CORE & BR & LANG
    HOST --> BR & KM & HIO & CORE
    KM --> HIO & WIN
    BR --> HIO & PROTO & BT & USB & NCI & AT & P9 & APK & WIN
    CORE --> NET & MAN & UNP & APK & WIN
    NET --> WIN
    HIO --> WIN & PROTO
```

Reglas:

1. **Los crates portables no dependen de `windows`/`windows-sys`.** Si necesitan un servicio del
   sistema (reloj, aleatoriedad, hash), lo reciben por un trait.
2. **`unsafe` solo en `wsa-win`, `wsa-ffi` y `apps/wsa-platform`.** El resto usa
   `#![deny(unsafe_code)]`; los portables, `forbid`.
3. **Los puentes son composición:** E/S (`wsa-host-io`) + lógica sans-IO (crate portable) + API
   de Windows (`wsa-win`).
4. **Errores:** un `enum` de error por crate (`thiserror`). Los mensajes visibles se resuelven en
   el borde con `wsa-lang` (IDs `IDS_*`), nunca con cadenas fijas en la lógica.

### 3.3 Patrón de un puente (ejemplo: proxy)

```mermaid
sequenceDiagram
    participant W as Windows (WinHTTP: proxy del sistema)
    participant B as wsa-bridges::proxy
    participant S as wsa-host-io::serve
    participant A as wsa-proxy (Android)
    S->>A: connect vsock "WSPX" (cuando la VM está activa)
    B->>A: Config (wsa_proto::proxy::Config)
    A->>B: Open{id} (una app conecta a 127.0.0.1:41080)
    B->>W: conecta al proxy que usa Windows
    B->>A: connect vsock "WSPD" + DataHello{id}
    A-->>B: bytes de la app ⇄ proxy
```

```rust
// crates/wsa-proto/src/proxy.rs: compartido con el daemon Android (fase 7)
pub const CONTROL_PORT: u32 = u32::from_be_bytes(*b"WSPX");
pub const DATA_PORT: u32 = u32::from_be_bytes(*b"WSPD");
pub const VERSION: u16 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header { pub magic: u32, pub kind: u16, pub version: u16, pub length: u32 }
const _: () = assert!(core::mem::size_of::<Header>() == 12);

pub fn decode_header(bytes: &[u8; 12]) -> Result<Header, Error> { /* little-endian, valida magic/versión/longitud */ }
```

La E/S y la cancelación sustituyen a `std::stop_token`:

```rust
// crates/wsa-host-io
pub fn serve(port: u32, peer: &str, stop: &StopToken,
             session: impl Fn(HvSocket, &StopToken) + Send + Sync) { /* busca la VM (HCS), conecta, reintenta */ }
```

### 3.4 Concurrencia, COM y WinRT

- **Un hilo por puente o sesión**, con E/S bloqueante y un `StopToken` que cierra el socket
  (equivalente a `std::jthread` y `std::stop_token`). Sin runtime async (ADR D2).
- **Apartamentos COM:** `wsa-win::com::init_mta()` y `init_sta()` crean un guard por hilo. La GUI
  y UIA usan STA; los puentes WinRT (Bluetooth, Hello, SMS), MTA. `IAsyncOperation` se espera
  con `.get()` en hilos MTA; nunca se espera en el hilo de la GUI.
- **Estado compartido:** se usan `Mutex` o `RwLock` de `std` (equivalente a los `shared_mutex`
  actuales) y canales `std::sync::mpsc` entre puentes y GUI.

### 3.5 Recursos, cadenas y traducciones

- `apps/wsa-platform/build.rs` compila `src/resources/app.rc` (iconos, manifiesto de aplicación y
  `STRINGTABLE` de `en.rc`) con `embed-resource`. La ruta se conserva o se mueve a
  `apps/wsa-platform/resources/`.
- `crates/wsa-lang/build.rs` genera `pub const IDS_*: u32` desde `resource.h`. Los IDs numéricos
  **no cambian**, así que los 20 `.lng` existentes siguen valiendo.
- `wsa_lang::get(IDS_X)` aplica la misma cadena de prioridad que hoy: el `.lng` que lista la
  lengua en `#locale=`, luego el archivo cuyo nombre coincide, luego el inglés por cadena.

### 3.6 Fase de transición: biblioteca estática dentro del exe C++

```mermaid
flowchart LR
    PS["build.ps1"] -->|1. cargo build -p wsa-ffi| LIB["target/.../wsa_ffi.lib<br/>+ cabeceras cbindgen"]
    PS -->|2. MSBuild| VCX["WSA-Next.vcxproj<br/>(C++ restante)"]
    LIB --> VCX
    VCX --> EXE["bin/WSA-Next.exe"]
```

- `wsa-ffi` reexporta funciones `extern "C"` de los crates ya migrados, por ejemplo
  `wsa_manifest_parse(const u8*, usize, WsaManifest*)`.
- `cbindgen` genera `target/include/wsa_ffi.h`, que `WSA-Next.vcxproj` añade a
  `AdditionalIncludeDirectories`.
- Configuración: `panic = "abort"`, `catch_unwind` en cada exportación y
  `-C target-feature=+crt-static`, que coincide con `/MT`. Se enlaza también con las bibliotecas
  del sistema que pida `rustc --print native-static-libs`.
- `build.ps1` añade al recibo `Cargo.lock`, `rust-toolchain.toml`, `rustc -vV` y los hashes de
  `crates/**`.

### 3.7 Lado Android (fase 7, opcional)

```
android/device/wsa/
  common/rust/wsa-proto/      (sincronizado por build.sh desde crates/wsa-proto) + Android.bp rust_library
  wsa_x86_64/proxy/
    Android.bp                rust_binary "wsa-proxy" (sustituye a cc_binary)
    src/main.rs
    wsa-proxy.rc              sin cambios
```

```bp
rust_binary {
    name: "wsa-proxy",
    crate_name: "wsa_proxy",
    srcs: ["src/main.rs"],
    edition: "2021",
    system_ext_specific: true,
    init_rc: ["wsa-proxy.rc"],
    rustlibs: ["liblog_rust", "libandroid_logger", "libnix", "libwsa_proto"],
}
```

Restricciones de Soong:

- No hay Cargo ni `build.rs`.
- Las dependencias deben existir en `external/rust/crates` del tag `android-15.0.0_r36`. Antes de
  cada daemon se verifica con `ls external/rust/crates`.
- Las HAL AIDL necesitan el backend `rust` del `aidl_interface`.
- La política SELinux (`*.te`, `file_contexts`) no cambia mientras el binario conserve su nombre y
  su ruta.

## 4. Seguridad

| Aspecto | Hoy | En Rust |
|---|---|---|
| Seguridad de memoria | Disciplina y `/sdl` | Garantizada fuera de `unsafe`; `unsafe` acotado y revisado |
| Control Flow Guard | `/guard:cf` | `-Ccontrol-flow-guard` + `/guard:cf` al enlazar |
| CET (x64) | `CETCompat` | `-Clink-arg=/CETCOMPAT` |
| Reproducibilidad | `/Brepro`, `/experimental:deterministic`, `/pathmap` | `-Clink-arg=/Brepro`, `--remap-path-prefix`, `Cargo.lock`, toolchain fijada, `SOURCE_DATE_EPOCH` donde aplique |
| Verificación de versiones | Catálogo firmado (WinTrust) | Igual, con `wsa-win::trust` |
| Análisis de entradas | Parsers C++ | Parsers Rust con límites explícitos y fuzzing continuo |
| Dependencias | 2 bibliotecas vendorizadas | `cargo-deny` + `cargo vendor` + revisión de cada crate nuevo |
