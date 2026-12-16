# Características de WSA-Next y su traslado a Rust

Inventario de las funciones actuales, tomado de `README.md`, `CHANGELOG.md` y la ayuda de la CLI
(`src/app/Cli.cpp`). Para cada función se indica el módulo C++ actual, el crate Rust de destino,
las APIs de Windows implicadas y la fase del [plan](plan-migracion-rust.md) en que se migra.

La migración **no añade ni quita funciones**. Cada fila debe comportarse igual antes y después.

## 1. Instalación, actualización y mantenimiento

| Característica | CLI | Módulo actual | Crate destino | APIs Windows | Fase |
|---|---|---|---|---|---|
| Estado del sistema: Windows, Virtual Machine Platform, modo desarrollador, WSA instalado, versiones de app y Android, aviso de x64 emulado en ARM64 | `status` | `core/System`, `support/Wmi` | `wsa-core`, `wsa-win` | WMI, registro, `IsWow64Process2` | F2 |
| Leer el manifiesto y planificar solo lo que cambió | `check` | `core/Manifest`, `core/Release` | `wsa-manifest`, `wsa-core` | — | F2 |
| Verificar la firma del manifiesto (catálogo); un exe oficial rechaza versiones sin firmar | — | `support/Signature` | `wsa-win::trust` | WinTrust, `mscat` | F1–F2 |
| Descarga con reanudación, 5 intentos, SHA-256, IPv6→IPv4, HTTP/2↔1.1 | `install` | `net/Downloader` | `wsa-net` | WinHTTP, `iphlpapi` | F2 |
| Descomprimir mientras se descarga lo siguiente (regla de Johnson), zstd `--long=31` a `<nombre>.new` | `install` | `install/Unpack`, `third_party/zstd` | `wsa-unpack` | — | F2 |
| Conmutación atómica (renombrar todo al final; un fallo deja la versión anterior intacta) | `install` | `core/Install` | `wsa-core` | Restart Manager | F2 |
| Registro del paquete WSA, dependencias (VCLibs, UI.Xaml), modo desarrollador y VMP | `install` | `install/Package`, `install/Setup` | `wsa-core` | `Windows.Management.Deployment` | F2 |
| Orígenes: local, mirror, github o una URL (`--source`, `--dir`, `--files-only`, `--keep-downloads`, `--older`) | opciones | `app/Cli`, `core/Release` | `wsa-cli`, `wsa-core` | — | F2 |
| Verificar que el Android instalado es oficial y no fue modificado | `verify` | `core/Install` | `wsa-core` | — | F2 |
| Desinstalar conservando o borrando los datos | `uninstall [--all]` | `core/Uninstall` | `wsa-core` | Deployment, Task Scheduler | F2 |
| Copia de seguridad, restauración y descarte de los datos sustituidos | `backup`, `restore`, `discard-previous` | `core/Backup` | `wsa-core` | — | F2 |
| Revertir a la versión Android anterior (`components-<versión>`) | GUI | `core/Release`, `core/Update` | `wsa-core` | — | F2 |
| Autoactualización de WSA-Next (entrada `app` del manifiesto, `minimum`) | — | `host/Updates`, `core/Update` | `wsa-host`, `wsa-core` | MSI | F2/F5 |
| Integración con el MSI (parar hosts, desinstalar por SID) | `msi …` | `app/SetupActions` | `wsa-cli` | Windows Installer | F2 |
| Memoria de la VM, mantener activo, autoapagado, parar WSA | `memory`, `keep-running`, `auto-stop`, `stop` | `core/System`, `host/*` | `wsa-core`, `wsa-host` | HCS, registro | F2/F5 |

## 2. Apps Android

| Característica | CLI | Módulo actual | Crate destino | APIs Windows | Fase |
|---|---|---|---|---|---|
| Lanzar Android con la app elegida (Play Store, Ajustes o un launcher como Lawnchair) | `launch`, `launch-app` | `app/Cli`, `host/*` | `wsa-cli`, `wsa-host` | Shell | F5 |
| Abrir los Ajustes y el gestor de archivos de Android | `settings`, `files` | `app/Cli` | `wsa-cli` | — | F5 |
| Listar apps del usuario | `apps` | `core/ApkStore`, `host/Guest` | `wsa-core`, `wsa-bridges::apk` | — | F2/F3 |
| Instalar APK, APKS, XAPK y OBB; inspeccionar un archivo antes de instalarlo | `install-apk`, `apk-info` | `apk/*`, `third_party/puff` | `wsa-apk`, `wsa-bridges::apk` (WSAP) | — | F2 |
| Desinstalar o borrar los datos de una app | `uninstall-apk`, `clear-data` | `core/ApkStore` | `wsa-core` | — | F2 |
| Abrir `.apk` desde el Explorador, compartir archivos con una app y menú «Compartir» | `share` | `apk/Transfer`, `host/Share`, `gui/ShareMenu` | `wsa-bridges`, `wsa-gui` | Shell, `IShellExtInit` | F3/F6 |
| Apps de Android en el menú Inicio de Windows (carpeta de accesos) | `apps-in-windows`, `apps-folder` | `apk/AppsInWindows` | `wsa-core` | Shell links | F2 |
| Registrar el PC en Google Play y refrescar Google Play | `register`, `refresh-google-play` | `host/Registration`, `host/Identity` | `wsa-bridges::registration` (WSRG) | DPAPI | F3 |
| Modo desarrollador y relay de adb (`127.0.0.1:58526` → vsock 5555) | `developer-mode` | `host/AdbRelay` | `wsa-bridges::adb_relay` | Winsock, Hyper-V sockets | F3 |

## 3. Archivos y red

| Característica | CLI | Módulo actual | Crate destino | Protocolo | Fase |
|---|---|---|---|---|---|
| Unidades y carpetas de Windows en `/sdcard/PC` (9P2000.L servido por el servidor Plan9 de Windows, `vp9fs.dll`; se mantiene) | `windows-folders`, `share-folders` | `host/Folders` (+ `folders-server`) | `wsa-9p`, `wsa-bridges::folders` | WSFD/WSP9 | F3/F5 |
| Almacenamiento de Android como unidad `Z:` en Windows (SMB por 127.0.0.1) | `android-drive` | `host/*` | `wsa-bridges::smb` | WSSM | F3 |
| Wi-Fi de Windows visible en Android (conexión y escaneos, solo lectura) | — | `wifi/WifiBridge` | `wsa-bridges::wifi` | WSWF | F3 |
| Android sigue el proxy de Windows | `proxy` | `proxy/ProxyBridge` | `wsa-bridges::proxy` | WSPX/WSPD | F3 |

## 4. Hardware del PC para Android

| Característica | CLI | Módulo actual | Crate destino | APIs Windows | Protocolo | Fase |
|---|---|---|---|---|---|---|
| Adaptador Bluetooth del PC: LE/GATT, clásico/RFCOMM, inquiry, A2DP/HFP vistos desde Windows | `bluetooth`, `--list-vms` | `bluetooth/*` (5 700 líneas) | `wsa-bt-stack`, `wsa-bridges::bluetooth` | WinRT Bluetooth, GATT, RFCOMM, BCrypt | WSBT | F4 |
| Windows Hello como sensor de huella de Android; recordar la verificación (`off`, 5, 30, `lock`) | `hello`, `--check`, `--test`, `remember` | `biometrics/WindowsHello`, `HelloBridge` | `wsa-bridges::hello` | `UserConsentVerifier`, WTS | WSFP | F4 |
| Pantalla de bloqueo de Android con PIN, contraseña o patrón (también con el ratón) en una ventana de Windows | — | `host/AndroidLock` | `wsa-host`, `wsa-gui` | Win32 | WSFP | F5 |
| Lector NFC/PC-SC del PC como NFC de Android (contacto y sin contacto, ATQA de UID de 10 bytes) | `nfc`, `nfc reader` | `nfc/NfcBridge`, `NciController` | `wsa-nci`, `wsa-bridges::nfc` | `winscard` | WSNF | F3 |
| Un dispositivo USB de Windows en Android (USB/IP), cambio a WinUSB | `usb --list/--status/--attach/--detach/--switch-driver` | `usb/*` | `wsa-usbip`, `wsa-bridges::usb` | SetupAPI, cfgmgr32, WinUSB, HID, `newdev` | WSUB | F4 |
| Módem de banda ancha móvil: SIM, red, señal, SMS y MMS | `modem` | `telephony/*` | `wsa-at`, `wsa-bridges::telephony` | `mbnapi`, `Windows.Devices.Sms`, ConnectivityManager | WSRL, WSMM | F4 |

## 5. Root y personalización

| Característica | CLI | Módulo actual | Crate destino | Protocolo | Fase |
|---|---|---|---|---|---|
| Root para apps con el comando `0`, confirmado con Windows Hello; alias `su` opcional | `elevation`, `elevation su` | `biometrics/ElevationBridge` | `wsa-bridges::elevation` | WSEV | F4 |
| Modo Magisk (Magisk oficial antes de zygote) | `elevation magisk` | `core/Magisk` | `wsa-core` | WSEV | F2/F4 |
| Modo KernelSU-Next (carga `kernelsu.ko`, módulos, perfiles) | `elevation kernelsu` | `core/KernelSu` | `wsa-core` | WSEV | F2/F4 |
| Keymapper: teclas y ratón como toques en juegos; editor con `Ctrl+Shift+K` | `keymapper` | `keymap/*` | `wsa-keymap` | WSKM | F5 |
| Gráficos experimentales: OpenGL ES 3.1 y Vulkan para apps | `gles31`, `vulkan-apps` | `core/System` | `wsa-core` | — | F2 |

## 6. Interfaz y localización

| Característica | Módulo actual | Crate destino | APIs Windows | Fase |
|---|---|---|---|---|
| GUI Direct2D: temas claro y oscuro de Windows 11, Mica, DPI por monitor | `gui/*` | `wsa-gui` | Direct2D, DirectWrite, DWM, UxTheme, WIC | F6 |
| Panel de apps, diálogo de APK, diálogo USB, menús, tooltips | `gui/AppsPanel`, `ApkDialog`, `UsbDialog`, `Menus`, `Tooltip` | `wsa-gui` | Win32 | F6 |
| Accesibilidad (UI Automation, Narrador) | `gui/Accessibility`, `MainWindowAccess` | `wsa-gui` | UIA | F6 |
| Icono en la bandeja del sistema | `host/Tray` | `wsa-host` | Shell_NotifyIcon | F5 |
| 21 idiomas (inglés incrustado + 20 `.lng`), selección automática, **Ver › Idioma** | `support/Text`, `resources/*` | `wsa-lang` | `GetUserPreferredUILanguages` | F1 |
| Herramientas de traducción | `app/Cli` (`lng-export`, `lng-check`) | `wsa-lang`, `wsa-cli` | — | F1 |
| CLI en inglés, estable para scripts, con ayuda agrupada y en color (`help`, `--help`, `/?`) | `app/Cli`, `app/Console` | `wsa-cli` | Consola (VT) | F2–F5 |

## 7. Lado Android (fase 7, opcional)

| Componente | Hoy | Destino | Dependencias AOSP previstas |
|---|---|---|---|
| `wsa-proxy`, `wsa-wifi`, `wsa-touch`, `wsa-usb` | `cc_binary` | `rust_binary` | `liblog_rust`, `libandroid_logger`, `libnix`, `libwsa_proto` |
| `wsa-folders`, `wsa-smbd`, `wsa-mms` | `cc_binary` | `rust_binary` | + `libselinux` (vía bindings) donde haga falta |
| `wsa-elevated`, `wsa-elevate-exec`, `wsa-zero` | `cc_binary` (2 200 líneas, root) | `rust_binary` | `libbinder_rs`, SQLite (verificar el crate disponible) |
| HAL Bluetooth, huella, NFC | `cc_binary` AIDL NDK | `rust_binary` AIDL Rust si el `aidl_interface` lo permite | `android.hardware.*-V*-rust` |
| Audio ARM64, proxy de WebView para el traductor NDK | C++ | **Se quedan en C++** (integración con bibliotecas C++ del sistema) | — |

## 8. Lo que no cambia

- El formato de `manifest.json` y de `manifest.cat`, los nombres de los componentes y las URL de
  publicación.
- Los puertos y formatos de los puentes vsock. `wsa-proto` los define, pero no los modifica.
- `HKCU\Software\KVC\WSA-Next`, las ubicaciones de logs y la carpeta de instalación.
- El formato `.lng`, los IDs numéricos de las cadenas y la salida de la CLI.
- Los nombres `WSA-Next.exe`, `WSA-Next.msi`, `WSA-Next-arm64.msi` y `WSA-Next.zip`.
