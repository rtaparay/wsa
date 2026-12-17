# WSA-Rust

[English](README.md) · **Español**

<div align="center">

![WSA-Rust](images/wsa.webp)

</div>

> **WSA-Rust** es la versión en Rust de [WSA-Next](https://github.com/wesmar/wsa-next), de Marek
> Wesołowski (wesmar). Es un producto aparte. El original en C++ está en ese repositorio; cuando un
> comentario del código dice `legacy/`, se refiere a su aplicación de Windows.

> [!WARNING]
> **Estado del proyecto (diciembre de 2026): en pruebas.** WSA-Rust aún no tiene ninguna versión
> publicada, así que no hay nada que descargar: hay que [compilarlo](#la-aplicación-de-windows) e
> instalar Android desde el espejo del proyecto original (**Origen › Servidor espejo kvc.pl**, o
> `install --source mirror`).
> Se ha instalado en un PC con Windows 11, donde Android arranca y conectan los puentes de Wi-Fi,
> registro de Google Play, huella y bloqueo de pantalla. USB, Bluetooth, NFC, el módem, el teclado y
> ratón en juegos, root, la copia de seguridad, la actualización y la desinstalación tienen tests,
> pero nadie ha probado todavía su versión en Rust con un Android en marcha. Lo que sigue describe
> cómo está diseñado el programa; lo que aparece como probado se probó con WSA-Next.

WSA-Rust pone **Android 15** en el **Subsistema de Windows para Android 2407**, compilado desde el
código de AOSP (`android-15.0.0_r36`, compilación `BP1A.250505.005.D1`).

Microsoft dejó WSA en Android 13 (`2407.40000.4.0`). Su parte de Windows (`WsaClient`, `WsaService`,
la máquina virtual de Hyper-V y la partición vendor) sigue funcionando en el Windows 11 actual, así que
Android puede avanzar por su cuenta. WSA-Rust sustituye las imágenes **system**, **system_ext** y
**product** y el **kernel, que pasa a Linux 6.18.64.1 LTS**, y conserva la parte de Microsoft.

> Esta página reúne lo necesario para instalar, usar y compilar WSA-Rust. El diseño interno, los parches
> de AOSP y los detalles de cada puente están en el [README en inglés](README.md), que es el documento
> completo. Los cambios de cada versión están en [CHANGELOG.md](CHANGELOG.md).

## Contenido

- [Inicio rápido](#inicio-rápido)
- [Qué funciona](#qué-funciona)
- [La aplicación](#la-aplicación)
- [Línea de comandos](#línea-de-comandos)
- [Root para las aplicaciones](#root-para-las-aplicaciones)
- [Desinstalar](#desinstalar)
- [Cómo encaja todo](#cómo-encaja-todo)
- [Lenguajes y tecnologías](#lenguajes-y-tecnologías)
- [Compilar](#compilar)
- [Preguntas y fallos](#preguntas-y-fallos)
- [Licencia](#licencia)

## Inicio rápido

Necesitas Windows 11 de 64 bits, versión 21H2 o posterior, con la virtualización activada en la
BIOS/UEFI.

- **Windows 10:** WSA-Next tiene una [versión aparte](https://github.com/wesmar/wsa-next/releases/tag/windows10).
- **Windows en ARM:** WSA-Rust compila para ARM64, pero no se ha probado ahí. WSA-Next tiene una
  [versión preliminar](https://github.com/wesmar/wsa-next/releases/tag/arm64-preview).

**Antes de empezar, desinstala WSA-Next y el WSA de Microsoft.** Todos son el mismo paquete de Windows y
solo puede haber uno instalado. Haz antes una copia de los datos de Android que quieras conservar.

### 1. Instalar

1. Compila el instalador ([cómo hacerlo](#la-aplicación-de-windows)) y ejecuta `WSA-Rust.msi`. El programa
   queda en `C:\Program Files\WSA`.
2. Abre WSA-Rust y elige **Origen › Servidor espejo kvc.pl**.
3. Pulsa **Instalar**. Windows pide permiso de administrador. Puede que haya que activar el modo de
   desarrollador y la Plataforma de máquina virtual; en ese caso Windows se reinicia una vez.

**El primer arranque tarda unos minutos, y es normal.** Android prepara todas sus aplicaciones, como un
teléfono nuevo, y van apareciendo una a una. Los siguientes arranques tardan segundos.

### 2. Registrar el PC en Google

Para Google, cada instalación nueva es un dispositivo sin certificar, y Google Play solo funciona del todo
después de registrarlo:

1. Cuando aparezca el aviso de Windows para registrar el PC en Google Play, haz clic en él. El
   identificador se copia al portapapeles y se abre <https://www.google.com/android/uncertified>.
2. Inicia sesión con tu cuenta de Google, pega el identificador y pulsa el botón de registro.
3. Espera unos minutos, abre Play Store e inicia sesión.

Si se te pasa el aviso, usa el botón **Registrar…** de la ventana o `WSA-Rust.exe register`. Si Google ya
aceptó el identificador pero la pantalla de certificación sigue ahí, usa **Android › Google Play ›
Actualizar comprobación de Google Play** o `WSA-Rust.exe refresh-google-play`.

Actualizar WSA-Rust conserva el registro. Una instalación nueva necesita registrarse otra vez.

### 3. Comprobar Windows Hello

Windows Hello (huella, cara o PIN) hace de sensor de huellas de Android y confirma las peticiones de root:

```
"C:\Program Files\WSA\WSA-Rust.exe" hello --check     # ¿está configurado en este PC?
"C:\Program Files\WSA\WSA-Rust.exe" hello --test      # muestra el diálogo ahora
```

Si no lo está, añade un PIN en la configuración de Windows, en **Cuentas › Opciones de inicio de sesión**.

Si alguna aplicación necesita que Android tenga **bloqueo de pantalla**, ponle un PIN, una contraseña o un
patrón desde **Android › Root y Windows Hello › Bloqueo de pantalla de Android…**. Guarda bien el PIN:
sin él no se puede desbloquear Android.

### 4. Funciones opcionales

Todas están desactivadas hasta que las enciendes:

| Función | Dónde se activa |
|---|---|
| Bluetooth del PC en Android | **Bluetooth › Activar para Android** |
| Lector NFC del PC en Android | **Android › Hardware › Lector NFC para Android** |
| Un dispositivo USB en Android | **Android › Dispositivos USB** (Ctrl+U) |
| Teclado y ratón en juegos | **Android › Teclado y ratón en juegos**; el editor se abre con `Ctrl+Shift+K` sobre el juego |
| Almacenamiento de Android como unidad de Windows | **Android › Archivos y unidades** (Windows 11 24H2 o posterior) |
| Unidades y carpetas de Windows en Android | **Android › Archivos y unidades**; aparecen en `/sdcard/PC` |
| Proxy de Windows en Android | **Android › Integración con Windows › Android usa el proxy de Windows** |
| Root para aplicaciones | **Android › Root y Windows Hello** ([más abajo](#root-para-las-aplicaciones)) |

Con NFC activado, cualquier aplicación de Android con ese permiso puede leer lo que pongas en el lector: deja
ahí solo las tarjetas que quieras usar en Android.

## Qué funciona

Estas son las funciones tal como se probaron en WSA-Next. Lo comprobado hasta ahora con WSA-Rust está en el
aviso del principio.

| Área | Estado |
|---|---|
| Arranque con SELinux en modo enforcing y kernel Linux 6.18 LTS | funciona |
| Aplicaciones de Android como ventanas de Windows, accesos en el menú Inicio, notificaciones y portapapeles | funciona |
| Instalar `.apk`, `.apks`, `.apkm` y `.xapk` con doble clic, sin adb ni modo de desarrollador | funciona |
| Aplicaciones ARM de 32 y 64 bits (Intel Houdini o el traductor de Google) | funciona |
| Google Play: Play Store, servicios de Google, Chrome y WebView, actualizados por Google | funciona, tras registrar el PC |
| Gráficos OpenGL ES 3.0 sobre Direct3D 11, vídeo por hardware y audio | funciona |
| OpenGL ES 3.1 y Vulkan 1.2 para aplicaciones | experimental, desactivado por defecto |
| Red, con el estado de la Wi-Fi de Windows (solo lectura) | funciona |
| Bluetooth: LE, GATT, emparejamiento clásico y RFCOMM | funciona; RFCOMM en pruebas con más dispositivos. El audio y las llamadas se quedan en Windows |
| Huella con Windows Hello | funciona |
| Bloqueo de pantalla con PIN, contraseña o patrón | opcional |
| NFC: leer y escribir etiquetas, leer tarjetas sin contacto | con un lector PC/SC; sin pagos ni emulación de tarjeta |
| USB: adaptadores serie, llaves FIDO y dispositivos WinUSB | un dispositivo cada vez; ni cámaras ni audio |
| SIM, SMS y MMS con el módem del PC | en pruebas; sin llamadas ni datos móviles en Android |
| Root con `0`, Magisk o KernelSU-Next | opcional, desactivado por defecto |

La lista completa está en [What works](README.md#what-works).

## La aplicación

`WSA-Rust.exe` es un único ejecutable nativo de unos 3 MB que hace tres cosas:

- **Ventana:** instala, actualiza y configura. Tiene tema claro y oscuro, funciona con lectores de pantalla
  y está en 21 idiomas.
- **Línea de comandos:** las mismas funciones, en inglés para que los scripts puedan leer la salida.
- **Servicio en segundo plano:** conecta Android con el hardware de Windows. Arranca al iniciar sesión y
  tiene un icono junto al reloj. Cerrar la ventana no lo detiene.

Al instalar, descarga solo lo que ha cambiado y comprueba el SHA-256 de cada archivo. Android no se
sustituye hasta que todo está descargado y descomprimido: si algo falla, queda la versión anterior.

Otras opciones útiles:

- **Copia de seguridad:** **Archivo › Copia de seguridad de los datos de Android…** guarda aplicaciones,
  cuentas y archivos. **Restaurar los datos de Android…** los recupera.
- **Detener Android:** **Archivo › Detener WSA** libera la memoria. Android vuelve a arrancar con la
  siguiente aplicación que abras. Cerrar la ventana o detener los servicios en segundo plano no lo apaga.
- **El proceso `vmmemWSA`:** es la máquina virtual de Android, y Windows no deja finalizarlo a mano. En PC
  con más memoria, WSA deja siempre una preparada (unos 470 MB) para que las aplicaciones abran antes. Para
  que no lo haga, elige «Según sea necesario» en la configuración avanzada de WSA, en los recursos del
  subsistema. La primera aplicación tardará más en abrir.
- **Android se enciende solo:** una tarea de WSA, `WNSRefreshTimer`, puede arrancarlo más o menos cada hora
  sin abrir nada, y se apaga a los 10 minutos. [Cómo impedirlo](#impedir-que-android-se-encienda-solo).
- **Segundo plano:** **Android › Ejecución en segundo plano** permite mantener Android siempre en marcha o
  detenerlo al cerrar la última ventana.
- **Memoria:** **Android › Rendimiento y gráficos › Memoria para Android**.
- **adb:** **Android › Herramientas de desarrollador › Modo de desarrollador (adb)**; después,
  `adb connect 127.0.0.1:58526`.

### Impedir que Android se encienda solo

Ejecuta esto **una sola vez** en PowerShell, sin ser administrador. Prohíbe a WSA sus tareas en segundo
plano, como la opción «Nunca» de Windows, y se mantiene al reiniciar:

```powershell
$k = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications\MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe'
Set-ItemProperty $k Disabled 1 -Type DWord
Set-ItemProperty $k DisabledByUser 1 -Type DWord
```

Android sigue encendiéndose cuando abres una de sus aplicaciones o lo inicias desde WSA-Rust.

Solo si quieres **volver a permitirlo**, con el mismo `$k`:

```powershell
Remove-ItemProperty $k Disabled, DisabledByUser
```

## Línea de comandos

`WSA-Rust.exe help` muestra todos los comandos. Los más usados:

| Comando | Para qué sirve |
|---|---|
| `status` | estado de Windows, de WSA y de la versión instalada |
| `check [--source s]` | qué ofrece la versión publicada y qué se descargaría |
| `install [--source s] [--dir carpeta] [--yes]` | instala o actualiza Android |
| `uninstall [--all] --yes` | desinstala; con `--all` borra también los datos de Android |
| `launch`, `stop` | inicia o detiene Android |
| `register`, `refresh-google-play` | registro y comprobación de Google Play |
| `install-apk <archivo>`, `apps`, `uninstall-apk <paquete> --yes` | aplicaciones de Android |
| `backup <carpeta>`, `restore <carpeta> --yes` | copia de seguridad de los datos |
| `bluetooth`, `nfc [on\|off]`, `usb --list`, `modem` | hardware del PC |
| `hello --check`, `elevation [on\|off]` | Windows Hello y root |
| `android-drive [on\|off]`, `windows-folders`, `share-folders [on\|off]` | archivos en las dos direcciones |
| `developer-mode [on\|off]` | adb en `127.0.0.1:58526` |
| `gles31 [on\|off]`, `vulkan-apps [on\|off]` | gráficos experimentales |
| `memory [default\|<GB>]` | memoria de Android |

Instalar, desinstalar y detener necesitan una terminal de administrador. La lista completa está en
[The installer](README.md#the-installer-wsa-rustexe).

## Root para las aplicaciones

Está desactivado por defecto. Hay tres opciones, en **Android › Root y Windows Hello**:

| Opción | Quién concede root | Para quién es |
|---|---|---|
| **`0`** | Windows Hello, en cada petición | uso puntual, sin modificar las imágenes firmadas |
| **Magisk** | la aplicación Magisk | quien necesita `su`, Zygisk y módulos |
| **KernelSU-Next** | la aplicación KernelSU-Next | root desde el kernel, con perfiles por aplicación y módulos |

Magisk y KernelSU-Next se descargan de sus versiones oficiales y no pueden estar activos a la vez.

Con `0`, desde Termux o `adb shell`:

```
0                          # terminal de root; se sale con "exit"
0 -c "id"                  # un comando como root
0 pm list packages -3      # un programa con sus argumentos
```

El comando se llama `0` y no `su` porque algunas aplicaciones se niegan a funcionar si encuentran un
archivo llamado `su`. Si una aplicación lo necesita, se puede activar aparte.

| Mensaje | Qué significa |
|---|---|
| `0: root for Android apps is off` | root está desactivado en WSA-Rust |
| `0: Windows Hello is not set up on Windows` | falta configurar un PIN o una huella en Windows |
| `0: denied on Windows` | se canceló el diálogo de Windows Hello |
| `0: another request is waiting for Windows Hello` | hay otro diálogo abierto; respóndelo primero |

## Desinstalar

**Archivo › Desinstalar…** ofrece dos opciones:

- **Conservar los datos de Android:** quita el programa y Android, pero guarda tus aplicaciones, cuentas y
  archivos para la próxima instalación.
- **Eliminarlo todo** (`uninstall --all --yes`): borra también los datos y los ajustes. **No se puede
  deshacer**, salvo que tengas una copia de seguridad.

Un WSA instalado desde otro sitio, como Microsoft Store, no se toca.

## Cómo encaja todo

```mermaid
%%{init: {"flowchart": {"curve": "basis"}} }%%
flowchart LR
    classDef win fill:#0f172a,stroke:#38bdf8,stroke-width:1.5px,color:#f0f9ff
    classDef ms fill:#1f2937,stroke:#9ca3af,stroke-width:1.5px,color:#f3f4f6
    classDef droid fill:#052e1a,stroke:#3ddc84,stroke-width:2px,color:#ecfdf5
    classDef hw fill:#2e1065,stroke:#a78bfa,stroke-width:1.5px,color:#ede9fe

    subgraph WIN["Windows 11"]
        HW(["Hardware del PC<br/>Bluetooth · Windows Hello · módem · NFC · USB"]):::hw
        EXE(["WSA-Rust.exe<br/>instalador · servicio en segundo plano"]):::win
        CLIENT(["WsaClient · WsaService<br/>de Microsoft, sin cambios"]):::ms
    end
    subgraph VM["Máquina virtual de Hyper-V · Linux 6.18 LTS"]
        SYS(["system · system_ext · product<br/>Android 15"]):::droid
        HALS(["HAL y daemons de WSA-Rust"]):::droid
        VEN(["vendor · HAL de Android 13<br/>Microsoft WSA 2407"]):::ms
    end
    HW --> EXE
    EXE -->|"puentes vsock"| HALS
    CLIENT -->|"ventanas · notificaciones · portapapeles"| VEN
    HALS --- SYS
    VEN --- SYS
```

Cada función (Bluetooth, huella, NFC, USB y las demás) es una pareja: una parte en Windows y otra en
Android, que hablan por un socket de Hyper-V con su propio puerto. El mapa completo está en
[How it fits together](README.md#how-it-fits-together).

## Lenguajes y tecnologías

| Parte | En qué está hecha |
|---|---|
| Ventana (el frontend) | Rust sobre Win32, dibujada con Direct2D y DirectWrite. Sin HTML, CSS ni JavaScript, sin navegador incorporado y sin framework de interfaz |
| Línea de comandos, instalador y servicio en segundo plano | Rust; las API de Windows se usan con los crates `windows` y `windows-sys` de Microsoft |
| Textos de la interfaz | `resources/lang/en.rc` (inglés) y 20 archivos `.lng` |
| Daemons, HAL y ayudantes de root en Android | C++, que es lo que lleva la imagen por defecto, y una versión en Rust de cada uno que aún no ha arrancado en ninguna imagen (`WSA_RUST_DAEMONS=true`) |
| Android y el kernel | AOSP 15 y Linux 6.18, modificados con parches |
| Herramientas de compilación | scripts de PowerShell, shell y Python, y lo mismo en Rust con `cargo xtask` |

Qué hay en el repositorio:

| Carpeta | Contenido |
|---|---|
| `apps/wsa-platform` | el ejecutable `WSA-Rust.exe` |
| `crates/` | las bibliotecas de las que está hecho ([tabla](README.md#languages-and-technologies)) y `xtask` |
| `resources/`, `installer/` | textos, iconos y traducciones de la aplicación y del instalador |
| `android/` | configuración, daemons, parches y kernel de la imagen de Android |
| `scripts/` | scripts de Windows; los de Android están en `scripts/android/`, y los de Android 16, experimentales, en `scripts/android16/` |
| `docs/` | guías en español |

Las aplicaciones de Microsoft y de Google no están en el repositorio y no se deben subir a él.

## Compilar

### La aplicación de Windows

Necesitas Windows 11, PowerShell 7, Rust (la versión la fija `rust-toolchain.toml`) y las herramientas de
C++ de Visual Studio con el SDK de Windows. Se instala todo paso a paso en
[docs/instalar-rust.md](docs/instalar-rust.md).

```powershell
cargo test --workspace                      # los tests
cargo run -p wsa-platform -- status         # probar la línea de comandos sin instalar

# compilación de prueba completa, firmada con el certificado de prueba, y su instalador
pwsh .\scripts\build.ps1 -TestPublisher
pwsh .\scripts\sign-test.ps1 -File bin\WSA-Rust.exe
pwsh .\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1
```

El resultado es `bin\WSA-Rust.msi` y `bin\WSA-Rust.zip`. Una compilación hecha con `-TestPublisher` es solo
para tu PC: no se la des a nadie.

### Las imágenes de Android

Hace falta Linux (sirve WSL2), unos 250 GB de disco y 16 GB de RAM, más memoria de intercambio:

```sh
repo init -u https://android.googlesource.com/platform/manifest -b android-15.0.0_r36 --depth=1
repo sync -c -j8
scripts/android/build.sh /ruta/a/aosp [vendor_wsa] [userdebug|user]
```

La variante con Google Play y el resto de pasos están en [Building](README.md#the-android-images).

### Guías en español

| Guía | Contenido |
|---|---|
| [instalar-rust.md](docs/instalar-rust.md) | preparar el PC para compilar |
| [compilacion.md](docs/compilacion.md) | todas las formas de compilar y sus errores habituales |
| [instalar-y-ejecutar.md](docs/instalar-y-ejecutar.md) | instalar y probar en local, y publicar |
| [firma-codigo.md](docs/firma-codigo.md) | certificados y firma |
| [android-16.md](docs/android-16.md) | crear una imagen de Android 16 (experimental, aún sin terminar) |
| [plan-migracion-rust.md](docs/plan-migracion-rust.md) | estado de la migración de C++ a Rust |

## Preguntas y fallos

- **Algo no funciona en WSA-Rust:** [abre una incidencia aquí](https://github.com/rtaparay/wsa/issues/new/choose),
  no en WSA-Next: su autor no mantiene esta versión.
- **WSA-Next, el original:** sus [incidencias](https://github.com/wesmar/wsa-next/issues) y
  [debates](https://github.com/wesmar/wsa-next/discussions).

## Agradecimientos

WSA-Rust existe gracias a **Marek Wesołowski** (wesmar), autor de WSA-Next. También incluye código de:

- **sdy623:** dispositivos USB en Android.
- **zoutao:** correcciones para el traductor ARM64 de Google.
- **maartix1:** una protección del kernel, activada por defecto.

Si quieres apoyar al autor original, los datos están en
[Support the original author](README.md#support-the-original-author).

## Licencia

El código propio de WSA-Rust tiene [licencia MIT](LICENSE.md). Los archivos cuya cabecera indica otra
licencia la conservan: los parches de AOSP siguen con Apache 2.0. El icono usa el robot de Android,
reproducido o modificado a partir de una obra creada y compartida por Google y usada según la licencia
Creative Commons 3.0 Atribución.

WSA-Rust no está afiliado a Microsoft ni a Google. El paquete de Windows de WSA y su imagen vendor son de
Microsoft, el kernel Linux tiene licencia GPL-2.0 y las aplicaciones y los servicios de Google son de
Google: la licencia MIT no los cubre. Los detalles están en [License](README.md#license).
