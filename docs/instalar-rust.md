# Cómo instalar Rust en Windows y Linux

Guía para preparar una máquina de desarrollo para la migración de WSA-Next a Rust. Rust se instala
siempre con **rustup**, el instalador oficial. rustup gestiona las versiones del compilador
(`rustc`), del gestor de paquetes (`cargo`) y de los targets, y respeta el `rust-toolchain.toml`
que fijará el repositorio.

> **No uses los paquetes `rustc` o `cargo` de tu distribución ni de Chocolatey o Scoop.** Suelen
> llevar una versión antigua, no admiten `rust-toolchain.toml` y no permiten añadir targets como
> `x86_64-pc-windows-msvc`.

Índice:

1. [Windows](#1-windows)
2. [Linux](#2-linux)
3. [Herramientas adicionales del proyecto](#3-herramientas-adicionales-del-proyecto)
4. [Mantenimiento: actualizar y desinstalar](#4-mantenimiento-actualizar-y-desinstalar)
5. [Problemas frecuentes](#5-problemas-frecuentes)

---

## 1. Windows

Válido para Windows 10 y 11, en x64 y en ARM64. Los pasos están en el orden en que se ejecutaron
en una laptop Windows 11 x64 el 2026-12-12. Cada paso empieza con una comprobación: si ya lo tienes,
sáltalo.

### 1.0 Qué se instala

| # | Componente | Para qué | Cómo | Admin | Versión verificada |
|---|---|---|---|:---:|---|
| 1 | Visual Studio Build Tools 2022 + carga «C++ build tools» (MSVC x64/x86) | Enlazador `link.exe` y CRT que usa Rust en Windows | winget o Visual Studio Installer | Sí | 17.14 (MSVC 14.44.35207) |
| 2 | **Windows 11 SDK 10.0.26100** | `kernel32.lib` y demás bibliotecas del sistema; sin él Rust no enlaza | winget `Microsoft.WindowsSDK.10.0.26100` | Sí | 10.0.26100 |
| 3 | rustup (+ toolchain estable) | `rustup`, `rustc`, `cargo` | winget `Rustlang.Rustup` | No | rustup 1.29.3, rustc/cargo 1.100.1 |
| 4 | Target `aarch64-pc-windows-msvc` y componentes `clippy`, `rustfmt`, `rust-src`, `rust-analyzer` | Compilar para Windows on ARM, CI y editor | `rustup` | No | — |
| 5 | MSVC ARM64 (`Microsoft.VisualStudio.Component.VC.Tools.ARM64`) | Enlazar binarios ARM64 | Visual Studio Installer (`modify`) | Sí | MSVC 14.44.35207 |
| 6 | PowerShell 7 | `build.ps1` exige `pwsh` | winget `Microsoft.PowerShell` | No (MSIX) | 7.7.1 |

Espacio en disco aproximado: unos 2 GB de Rust (`%USERPROFILE%\.rustup` y `.cargo`), más los
Build Tools y el SDK (varios GB).

> **Toolset v145.** `WSA-Next.vcxproj` (la parte C++ de la etapa de transición) pide el toolset
> **v145**, que viene con **Visual Studio 2026**. Build Tools 2022 trae v143: basta para Rust, pero
> no para compilar el proyecto C++ con `build.ps1`. Si necesitas esa parte, instala además los
> Build Tools 2026 con la carga de C++ (paso 1.2, buscando el paquete 2026 con `winget search`).

### 1.1 Comprobar lo que ya hay

En PowerShell (no hace falta que sea administrador):

```powershell
foreach ($c in 'rustup','rustc','cargo','winget','pwsh') {
    $cmd = Get-Command $c -ErrorAction SilentlyContinue
    if ($cmd) { "$c -> $($cmd.Source)" } else { "$c -> (no encontrado)" }
}
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (Test-Path $vswhere) {
    "VS con C++ x64: " + (& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)
    "VS con C++ ARM64: " + (& $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath)
} else { "Visual Studio: no instalado" }
"Windows SDK (Lib): " + ((Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\Lib" -Directory -ErrorAction SilentlyContinue).Name -join ', ')
Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\Lib\*\um\x64\kernel32.lib" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName
```

Lo que debe salir al final: rutas para `rustup`, `rustc`, `cargo` y `pwsh`, una ruta de Visual
Studio en las dos líneas de C++ y al menos un `kernel32.lib`.

> **Ojo:** que el Visual Studio Installer muestre el SDK como instalado no garantiza que esté. En la
> laptop de referencia el componente `Windows11SDK.26100` figuraba como instalado, pero
> `Windows Kits\10` solo tenía `Catalogs` y `Redist`, sin `Lib` ni `Include`. Comprueba siempre que
> `kernel32.lib` existe.

### 1.2 Visual Studio Build Tools con C++ (MSVC)

Sáltalo si la comprobación mostró «VS con C++ x64».

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools --source winget --exact `
  --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

- Pide UAC. El instalador de Visual Studio muestra su progreso; tarda varios minutos.
- `Microsoft.VisualStudio.Workload.VCTools` es la carga «Desarrollo para el escritorio con C++».
  Con `--includeRecommended` incluye MSVC x64/x86 y un Windows SDK. Aun así, comprueba el SDK en
  el paso 1.3.
- Con el IDE completo (Visual Studio Community o Professional) vale igual: marca la misma carga.

### 1.3 Windows 11 SDK

Sáltalo si la comprobación mostró algún `kernel32.lib`.

```powershell
winget install --id Microsoft.WindowsSDK.10.0.26100 --source winget --exact --silent `
  --accept-package-agreements --accept-source-agreements
```

- Pide UAC. Descarga `winsdksetup.exe` de Microsoft y lo instala en
  `C:\Program Files (x86)\Windows Kits\10`.
- Comprobación:
  ```powershell
  Test-Path "${env:ProgramFiles(x86)}\Windows Kits\10\Lib\10.0.26100.0\um\x64\kernel32.lib"   # True
  ```

**Síntoma si falta el SDK:** `cargo run` falla con

```
error: linking with `link.exe` failed: exit code: 1
  = note: link: extra operand '...rcgu.o'
          Try 'link --help' for more information.
```

Sin SDK, Rust no considera completa la instalación de Visual Studio y busca `link.exe` en el
`PATH`. Si tienes Git for Windows, encuentra `C:\Program Files\Git\usr\bin\link.exe`, que es el
`link` de GNU (crea enlaces duros) y no un enlazador. Lo confirmas con
`Get-Command link -All | Select-Object Source`. **La solución es instalar el SDK.** No hace falta
tocar el `PATH` ni desinstalar Git.

### 1.4 rustup y la toolchain estable

```powershell
winget install --id Rustlang.Rustup --source winget --exact --silent `
  --accept-package-agreements --accept-source-agreements
```

- No pide administrador: instala por usuario e incluye la toolchain estable.
- Deja los binarios en `%USERPROFILE%\.cargo\bin`, que se añade al `PATH` del usuario, y las
  toolchains en `%USERPROFILE%\.rustup`. Host por defecto: `x86_64-pc-windows-msvc`
  (`aarch64-pc-windows-msvc` en un PC ARM64).
- **Cierra y vuelve a abrir la terminal y VS Code** para que tomen el nuevo `PATH`. En la misma
  sesión puedes usarlo ya con:
  ```powershell
  $env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
  ```

Alternativa sin winget: descarga `rustup-init.exe` de <https://rustup.rs> (x64 o ARM64), ejecútalo y
elige «1) Proceed with standard installation».

Comprobación:

```powershell
rustup --version      # rustup 1.29.3 ...
rustc --version       # rustc 1.100.1 ...
cargo --version       # cargo 1.100.1 ...
rustup show           # toolchain activa: stable-x86_64-pc-windows-msvc
```

### 1.5 Target ARM64 y componentes

```powershell
rustup target add aarch64-pc-windows-msvc
rustup component add clippy rustfmt rust-src rust-analyzer
rustup target list --installed        # aarch64-pc-windows-msvc, x86_64-pc-windows-msvc
```

- `x86_64-pc-windows-msvc` viene con la instalación: es el de las versiones oficiales.
- `aarch64-pc-windows-msvc` es para Windows on ARM (`scripts\build.ps1 -Platform ARM64`).
- `clippy` y `rustfmt` los usa la CI; `rust-analyzer` y `rust-src`, el editor.
- Cuando el repositorio tenga `rust-toolchain.toml`, el primer `cargo` dentro de la carpeta instala
  sola la versión fijada con sus componentes.

### 1.6 Herramientas MSVC para ARM64

El target `aarch64-pc-windows-msvc` de Rust no basta: el enlazado usa el `link.exe` y las
bibliotecas ARM64 de MSVC. Sin ellas, `cargo build --target aarch64-pc-windows-msvc` falla con el
mismo error de `link: extra operand` del paso 1.3.

Desde una PowerShell normal (lanza el instalador elevado y espera a que termine):

```powershell
$installer = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\setup.exe"
$path = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -products * `
          -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1
$p = Start-Process -FilePath $installer -Verb RunAs -Wait -PassThru -ArgumentList @(
    'modify', '--installPath', "`"$path`"",
    '--add', 'Microsoft.VisualStudio.Component.VC.Tools.ARM64',
    '--passive', '--norestart')
"Código de salida: $($p.ExitCode)"      # 0 = correcto
```

- Pide UAC y tarda unos minutos, más de 10 en la laptop de referencia.
- Equivalente gráfico: Visual Studio Installer › **Modificar** › Componentes individuales ›
  «MSVC v143 – Herramientas de compilación de C++ ARM64» (o «v145» en Visual Studio 2026).
- Comprobación:
  ```powershell
  & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -products * `
    -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath
  ```

### 1.7 PowerShell 7

`build.ps1` requiere PowerShell 7 (`pwsh`), no Windows PowerShell 5.1:

```powershell
winget install --id Microsoft.PowerShell --source winget --exact --silent `
  --accept-package-agreements --accept-source-agreements
pwsh -NoLogo -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'   # 7.7.1
```

Se instala como paquete MSIX, sin administrador. El ejecutable queda accesible como
`%LOCALAPPDATA%\Microsoft\WindowsApps\pwsh.exe`.

### 1.8 Verificación final

```powershell
cargo new hola-rust
cd hola-rust
cargo run                                        # x64: imprime "Hello, world!"
cargo build --target aarch64-pc-windows-msvc     # ARM64: "Finished ..."
```

El `.exe` ARM64 no se puede ejecutar en un PC x64. Para confirmar su arquitectura, lee el campo
*Machine* de la cabecera PE (`0xAA64` = ARM64, `0x8664` = x64):

```powershell
$b  = [IO.File]::ReadAllBytes((Resolve-Path target\aarch64-pc-windows-msvc\debug\hola-rust.exe))
$pe = [BitConverter]::ToInt32($b, 0x3C)
'Machine: 0x{0:X4}' -f [BitConverter]::ToUInt16($b, $pe + 4)     # Machine: 0xAA64
```

Después puedes borrar la carpeta `hola-rust`.

### 1.9 Opciones avanzadas (opcional)

**Instalar en otra unidad.** Define estas variables de entorno **antes** de instalar rustup:

```powershell
[Environment]::SetEnvironmentVariable('RUSTUP_HOME', 'D:\rust\rustup', 'User')
[Environment]::SetEnvironmentVariable('CARGO_HOME',  'D:\rust\cargo',  'User')
# abrir una terminal nueva e instalar rustup; el PATH apuntará a D:\rust\cargo\bin
```

**Proxy corporativo.** rustup, cargo y winget leen `HTTPS_PROXY`:

```powershell
$env:HTTPS_PROXY = 'http://proxy.empresa:8080'
```

**Antivirus.** Si la compilación es muy lenta, excluye `%USERPROFILE%\.cargo`,
`%USERPROFILE%\.rustup` y la carpeta `target\` del proyecto del análisis en tiempo real. Haz solo lo
que permita la política de tu organización.

**WSL2.** Dentro de WSL2 se siguen las instrucciones de Linux (sección 2). Esa instalación es
independiente de la de Windows.

### 1.10 Desinstalar lo instalado en Windows

```powershell
rustup self uninstall                                              # Rust, rustup, ~\.cargo y ~\.rustup
winget uninstall --id Microsoft.PowerShell --exact
winget uninstall --id Microsoft.WindowsSDK.10.0.26100 --exact     # UAC
# Herramientas ARM64 o Build Tools completos: Visual Studio Installer › Modificar / Desinstalar
```

---

## 2. Linux

Válido para cualquier distribución x86_64 o ARM64.

### 2.1 Requisitos previos

rustup necesita `curl`, y Rust necesita un enlazador de C (`cc`) para compilar en Linux.

| Distribución | Comando |
|---|---|
| Debian / Ubuntu / Mint | `sudo apt update && sudo apt install -y curl build-essential pkg-config` |
| Fedora / RHEL / Rocky | `sudo dnf install -y curl gcc gcc-c++ make pkgconf-pkg-config` |
| Arch / Manjaro | `sudo pacman -S --needed curl base-devel` |
| openSUSE | `sudo zypper install -y curl gcc gcc-c++ make pkg-config` |

### 2.2 Instalar rustup

**Opción A: script oficial (recomendada, funciona en todas las distribuciones)**

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Elige **«1) Proceed with standard installation»**. Después carga el entorno en la sesión actual:

```sh
. "$HOME/.cargo/env"
```

El instalador añade esa línea a `~/.profile`, `~/.bashrc` o `~/.zshenv`, así que las terminales
nuevas ya tienen `cargo` en el `PATH`. Si usas **fish**: `fish_add_path $HOME/.cargo/bin`.

Instalación desatendida (CI, contenedores):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
```

**Opción B: el paquete `rustup` de la distribución**

Algunas distribuciones empaquetan **rustup**, no `rustc`, y es igual de válido:

```sh
sudo pacman -S rustup && rustup default stable        # Arch
sudo dnf install rustup && rustup-init                # Fedora
```

> **No ejecutes rustup con `sudo`.** Se instala por usuario, en `~/.cargo` y `~/.rustup`.

### 2.3 Verificar

```sh
rustup --version
rustc --version
cargo --version
cargo new hola-rust && cd hola-rust && cargo run      # "Hello, world!"
```

### 2.4 Componentes que usa WSA-Rust

```sh
rustup component add clippy rustfmt rust-src rust-analyzer
```

En Linux se compilan y prueban los crates portables, y se compila `WSA-Rust.exe` en cruzado. Para
lo segundo, añade los targets de Windows y sigue la sección 3.1:

```sh
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
```

### 2.5 Opciones avanzadas (opcional)

- **Otra ubicación:** exporta `RUSTUP_HOME` y `CARGO_HOME` antes de ejecutar el instalador.
- **Proxy:** `export HTTPS_PROXY=http://proxy.empresa:8080`.
- **Enlazado más rápido (opcional):** instala `mold` o `lld` y configúralo en
  `~/.cargo/config.toml`. No hace falta para el proyecto.

---

## 3. Herramientas adicionales del proyecto

Instálalas solo si las vas a usar. Todas se instalan con `cargo install`, que deja los binarios en
`~/.cargo/bin` o `%USERPROFILE%\.cargo\bin`.

| Herramienta | Para qué | Windows | Linux |
|---|---|:---:|:---:|
| `cargo-deny` | Licencias y avisos de seguridad de las dependencias (CI) | ✅ | ✅ |
| `cargo-xwin` | Compilar `WSA-Rust.exe` en cruzado desde Linux | — | ✅ |
| `cargo-fuzz` + toolchain nightly | Fuzzing de los parsers | ⚠️ | ✅ |
| `cargo-ndk` + Android NDK | Compilar rápido los daemons Android en Rust | ✅ | ✅ |
| `cbindgen` | Generar cabeceras C desde Rust (transición FFI, `protocol.h`) | ✅ | ✅ |

```sh
cargo install --locked cargo-deny cbindgen
```

### 3.1 Compilación cruzada a Windows desde Linux (`cargo-xwin`)

```sh
sudo apt install -y clang lld llvm        # Fedora: sudo dnf install -y clang lld llvm
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo install --locked cargo-xwin
```

En el primer uso, `cargo-xwin` descarga la CRT de MSVC y el Windows SDK, y acepta en tu nombre la
licencia de Microsoft de esos componentes. Revísala antes. Los comandos de compilación están en
[compilacion.md](compilacion.md#33-compilar-wsa-rustexe-en-cruzado).

### 3.2 Fuzzing

```sh
rustup toolchain install nightly
cargo install --locked cargo-fuzz
```

### 3.3 Daemons Android (`cargo-ndk`)

```sh
rustup target add x86_64-linux-android aarch64-linux-android
cargo install --locked cargo-ndk
# Descarga el Android NDK (Android Studio › SDK Manager, o https://developer.android.com/ndk/downloads)
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/<versión>
```

En Windows, define `ANDROID_NDK_HOME` con `[Environment]::SetEnvironmentVariable(...)`, como en el
punto 1.9.

---

## 4. Mantenimiento: actualizar y desinstalar

Los mismos comandos sirven en Windows y en Linux:

```sh
rustup update                 # actualiza las toolchains instaladas
rustup self update            # actualiza el propio rustup
rustup toolchain list         # toolchains instaladas
rustup default stable         # toolchain por defecto fuera del proyecto
rustup self uninstall         # desinstala Rust y rustup por completo
```

Dentro del repositorio manda `rust-toolchain.toml`: aunque actualices la estable, el proyecto
seguirá usando la versión fijada hasta que se cambie ese archivo.

---

## 5. Problemas frecuentes

| Síntoma | Sistema | Causa | Solución |
|---|---|---|---|
| `cargo` o `rustc` «no se reconoce como comando» | Windows | La terminal se abrió antes de instalar | Cerrar y abrir la terminal o VS Code; comprobar que `%USERPROFILE%\.cargo\bin` está en el `PATH` del usuario |
| `error: linker 'link.exe' not found` | Windows | Faltan las herramientas de C++ de MSVC | Instalar la carga «Desarrollo para el escritorio con C++» (1.2) y el SDK (1.3) |
| `LNK1181: cannot open input file 'kernel32.lib'` | Windows | Falta el Windows SDK | Instalar el Windows 11 SDK (1.3) |
| `link: extra operand '...rcgu.o'` / `Try 'link --help'` al compilar para x64 | Windows | Falta el Windows SDK (aunque el Visual Studio Installer lo dé por instalado); Rust acaba usando el `link.exe` de GNU que trae Git (`C:\Program Files\Git\usr\bin`) | Instalar el Windows 11 SDK (1.3) y comprobar `kernel32.lib` (1.1) |
| El mismo error, solo con `--target aarch64-pc-windows-msvc` | Windows | Faltan las herramientas MSVC de ARM64 | Instalar `VC.Tools.ARM64` (1.6) |
| `build.ps1` falla con errores de sintaxis | Windows | Se ejecutó con Windows PowerShell 5.1 | Ejecutarlo con `pwsh` (1.7) |
| `error: linker 'cc' not found` | Linux | Falta el compilador de C | Instalar `build-essential` o `gcc` (2.1) |
| `cargo: command not found` tras instalar | Linux | El shell no cargó `~/.cargo/env` | `. "$HOME/.cargo/env"` o abrir una terminal nueva |
| `rustc` antiguo pese a haber instalado rustup | Linux | El `rustc` del sistema tiene prioridad en el `PATH` | Desinstalar el paquete `rustc`/`cargo` de la distribución; `which -a rustc` debe mostrar primero `~/.cargo/bin` |
| Descargas que fallan o se cortan | Ambos | Proxy o inspección TLS corporativa | Definir `HTTPS_PROXY`. Si la empresa usa su propia CA, añadirla al almacén del sistema |
| `cargo xwin`: `lld-link` o `llvm-rc` no encontrado | Linux | Falta LLVM | `sudo apt install clang lld llvm` (3.1) |
