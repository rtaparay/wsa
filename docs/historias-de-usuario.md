# Historias de usuario: migración a Rust

Formato: **Como** <rol>, **quiero** <capacidad>, **para** <beneficio>, seguido de los criterios de
aceptación (CA). La columna «Fase» remite al [plan](plan-migracion-rust.md).

Roles:

- **Usuario:** persona que instala y usa WSA-Rust en Windows 11.
- **Usuario avanzado:** usa la CLI, scripts, root o adb.
- **Mantenedor:** publica versiones, firma y revisa PRs.
- **Contribuidor:** compila y modifica el código, en Windows, Linux o macOS.
- **Traductor:** mantiene los archivos `.lng`.
- **Auditor de seguridad:** revisa el código que concede privilegios.

---

## Épica E0: base del proyecto Rust

### HU-0.1: compilar el proyecto híbrido con un solo comando (F0)
**Como** contribuidor, **quiero** que `pwsh .\scripts\build.ps1` compile el workspace de Rust y el
proyecto C++ y los enlace en un solo `WSA-Rust.exe`, **para** no cambiar mi forma de trabajar
durante la transición.
- CA1: `build.ps1` ejecuta `cargo build` del crate `wsa-ffi` antes de MSBuild, para el target que
  corresponda a `-Platform` (x64 o ARM64).
- CA2: un error de Rust detiene el script con un código distinto de cero y un mensaje claro.
- CA3: `-Clean` y `-Rebuild` también limpian o recompilan `target/`.
- CA4: `bin\build-receipt.json` incluye la versión de `rustc`, `Cargo.lock`,
  `rust-toolchain.toml` y los hashes de `crates/**`.

### HU-0.2: mantener el endurecimiento del binario (F0)
**Como** mantenedor, **quiero** que el código Rust se compile con CFG, CET, CRT estática y salida
reproducible, **para** no perder ninguna protección respecto a la versión C++.
- CA1: `dumpbin /headers /loadconfig` muestra CFG activo, y en x64 también CET compatible.
- CA2: dos compilaciones limpias desde el mismo commit producen el mismo SHA-256.
- CA3: el ejecutable no depende de `vcruntime*.dll` ni `ucrtbase.dll` más que hoy.

### HU-0.3: CI en tres sistemas operativos (F0)
**Como** contribuidor, **quiero** que cada PR ejecute `cargo test`, `clippy`, `fmt` y `cargo-deny`
en Windows, Linux y macOS, **para** detectar regresiones sin tener una máquina con WSA.
- CA1: los crates portables se prueban en los tres sistemas.
- CA2: la compilación completa del `.exe` (x64 y ARM64) corre en un runner Windows.
- CA3: en Linux también se comprueba la compilación cruzada con `cargo-xwin`.

### HU-0.4: pruebas de referencia de la versión C++ (F0)
**Como** mantenedor, **quiero** grabar la salida de cada comando de la CLI y las trazas vsock de
cada puente con la última versión C++, **para** demostrar la paridad de cada módulo migrado.
- CA1: existen fixtures para cada comando de `help`, incluida la propia ayuda.
- CA2: existe al menos una traza por puente (WSBT, WSFP, WSEV, WSRL, WSMM, WSRG, WSAP, WSSM,
  WSFD/WSP9, WSKM, WSWF, WSPX/WSPD, WSNF, WSUB).
- CA3: los fixtures no contienen datos personales: IMEI, números de teléfono, identificadores
  de dispositivo o rutas de usuario.

---

## Épica E1: fundaciones y localización

### HU-1.1: definir cada protocolo una sola vez (F1)
**Como** contribuidor, **quiero** que los formatos de los puentes se definan solo en `wsa-proto`,
**para** no tener que mantener a mano los pares `Protocol.h`/`protocol.h`.
- CA1: `wsa-proto` es `no_std` y no tiene dependencias, salvo `zerocopy` opcional.
- CA2: `cargo xtask check-protocols` regenera los `protocol.h` de Android con `cbindgen` y falla
  si difieren de los versionados.
- CA3: todas las cabeceras tienen una prueba de tamaño (`size_of`) y de codificación
  little-endian.

### HU-1.2: conservar las traducciones existentes (F1)
**Como** traductor, **quiero** que los 20 archivos `.lng` actuales sigan funcionando sin cambios,
**para** no rehacer mi trabajo.
- CA1: los IDs numéricos `IDS_*` se generan desde `resource.h` y no cambian.
- CA2: `WSA-Rust.exe lng-check` da exactamente el mismo informe que la versión C++ para cada
  archivo.
- CA3: `WSA-Rust.exe lng-export xx.lng` produce un archivo idéntico byte a byte al de la versión
  C++.
- CA4: una cadena ausente o rota sigue cayendo al inglés de una en una.

### HU-1.3: probar la lógica de idiomas fuera de Windows (F1)
**Como** traductor que trabaja en Linux o macOS, **quiero** ejecutar la comprobación de
marcadores sin Windows, **para** validar mi traducción antes de enviarla.
- CA1: `cargo run -p wsa-lang --example lng-check -- src/resources/language/xx.lng` funciona en
  Linux y macOS.
- CA2: detecta marcadores `{}` reordenados o añadidos y marcadores `{0}` ausentes, con las mismas
  reglas que hoy.

---

## Épica E2: instalación y actualización seguras

### HU-2.1: instalar WSA-Rust igual que siempre (F2)
**Como** usuario, **quiero** que la instalación desde la GUI o con `install` funcione igual tras la
migración, **para** no notar ningún cambio.
- CA1: descarga solo los componentes que cambiaron, los verifica con SHA-256 y descomprime cada
  uno mientras se descarga el siguiente.
- CA2: un corte de red se reanuda con peticiones de rango. Hay hasta 5 intentos, con retroceso de
  IPv6 a IPv4 y alternancia HTTP/2↔1.1.
- CA3: un fallo o una cancelación antes de la conmutación deja la versión anterior intacta y WSA
  funcionando.
- CA4: la barra de progreso y los mensajes coinciden con los actuales, en los 21 idiomas.

### HU-2.2: rechazar versiones manipuladas (F2)
**Como** usuario, **quiero** que un `WSA-Rust.exe` oficial rechace un manifiesto sin la firma del
editor, **para** que nadie me instale un Android modificado.
- CA1: el catálogo `manifest.cat` se verifica con WinTrust antes de planificar nada.
- CA2: un manifiesto malformado, con campos fuera de rango o con rutas peligrosas (`..`, letras de
  unidad, nombres de dispositivo) se rechaza con un mensaje localizado.
- CA3: los parsers de manifiesto, tar y zstd pasan 24 h de fuzzing sin fallos antes de publicarse.

### HU-2.3: instalar APK de forma segura (F2)
**Como** usuario, **quiero** abrir un `.apk`, `.apks` o `.xapk` y ver qué se va a instalar,
**para** decidir con información y sin riesgo para mi PC.
- CA1: `apk-info` muestra la app, sus APK y sus OBB igual que hoy.
- CA2: un ZIP malicioso (bomba de compresión, entradas solapadas, rutas absolutas, AXML
  truncado) se rechaza sin colgar ni agotar la memoria.
- CA3: el parser APK/AXML tiene un objetivo de fuzzing en CI.

### HU-2.4: copia de seguridad y reversión (F2)
**Como** usuario, **quiero** hacer una copia de seguridad, restaurarla y volver a la versión
Android anterior, **para** recuperarme si una actualización me falla.
- CA1: `backup`, `restore --yes` y `discard-previous --yes` funcionan igual que hoy.
- CA2: **Revertir** en la GUI instala `components-<versión>`.

### HU-2.5: actualizar desde la versión C++ (F2–F6)
**Como** usuario, **quiero** que el MSI de la versión Rust actualice mi instalación C++, **para**
conservar mis ajustes, carpetas y modo de root.
- CA1: se conservan `HKCU\Software\KVC\WSA`, la tarea programada del host y los `.lng`.
- CA2: el host en segundo plano C++ se detiene antes de reemplazar el ejecutable (`msi stop-hosts`).

---

## Épica E3: puentes de hardware y servicios

### HU-3.1: proxy y Wi-Fi (F3)
**Como** usuario detrás de un proxy corporativo, **quiero** que Android siga el proxy de Windows,
**para** que mis apps tengan red.
- CA1: el cambio de proxy en Windows llega a Android sin reiniciar WSA.
- CA2: la información de Wi-Fi (conexión y escaneos) sigue siendo de solo lectura.

### HU-3.2: carpetas de Windows y unidad Z: (F3)
**Como** usuario, **quiero** ver mis unidades de Windows en `/sdcard/PC` y Android como `Z:`,
**para** mover archivos en ambas direcciones.
- CA1: el servidor 9P2000.L (`wsa-9p`) pasa la suite de trazas y el fuzzing.
- CA2: `windows-folders add/remove` y `android-drive on/off` se comportan igual que hoy.

### HU-3.3: lector NFC (F3)
**Como** usuario, **quiero** usar el lector NFC/PC-SC de mi PC desde Android, **para** pagar,
leer tarjetas o firmar con mi DNI electrónico.
- CA1: `wsa-nci` sustituye a `NciController.cpp`, y la HAL de Android sigue funcionando con él.
- CA2: un lector de contacto elegido por nombre sigue permitiendo comandos de PIN, con el aviso
  de la CLI.
- CA3: el test de tarjeta simulada (`CardTest`) se reescribe como prueba de integración de Rust.

### HU-3.4: dispositivo USB en Android (F4)
**Como** usuario avanzado, **quiero** pasar un dispositivo USB a Android y devolverlo a Windows,
**para** usar accesorios que solo tienen app Android.
- CA1: `usb --list/--status/--attach/--detach/--switch-driver` funcionan igual que hoy.
- CA2: se respetan los límites de 64 KiB por transferencia y de 32 operaciones pendientes, y se
  cancela todo al perder el flujo.
- CA3: los tests `InventoryTest`, `HostTest` y `ExporterTest` pasan como pruebas de Rust.

### HU-3.5: módem, SMS y MMS (F4)
**Como** usuario con un PC con LTE o 5G, **quiero** que Android use la SIM del PC, **para**
enviar y recibir SMS y MMS.
- CA1: `modem` muestra SIM, red, señal y centro de SMS.
- CA2: el parser AT (`wsa-at`) tiene pruebas portables y un objetivo de fuzzing.

### HU-3.6: Bluetooth (F4)
**Como** usuario, **quiero** que Android use el adaptador Bluetooth del PC, **para** conectar
pulseras, mandos y auriculares desde apps Android.
- CA1: HCI, LE/GATT y clásico/RFCOMM pasan las pruebas de aceptación de `src/bluetooth/README.md`.
- CA2: los parsers H4, HCI, L2CAP, SDP y RFCOMM son sans-IO, tienen pruebas en Linux y macOS y
  objetivos de fuzzing.
- CA3: se entrega en tres partes (HCI y controlador, LE, clásico), cada una publicable.

### HU-3.7: Windows Hello como huella (F4)
**Como** usuario, **quiero** desbloquear apps Android con Windows Hello, **para** no escribir
contraseñas.
- CA1: `hello --check`, `hello --test` y `hello remember` funcionan igual que hoy.
- CA2: el aviso biométrico de Android sigue visible mientras Windows Hello pregunta.

---

## Épica E4: root y privilegios

### HU-4.1: root confirmado con Windows Hello (F4)
**Como** usuario avanzado, **quiero** que cada petición de `0` (o `su`) se confirme en Windows con
Windows Hello, **para** que ninguna app obtenga root sin mi permiso.
- CA1: el puente WSEV en Rust no tiene `unsafe` fuera de `wsa-win`.
- CA2: un auditor de seguridad revisa el puente antes de publicarlo; los hallazgos quedan
  resueltos o aceptados por escrito.
- CA3: los modos Magisk y KernelSU-Next se activan y desactivan igual que hoy.

### HU-4.2: daemon de elevación en Rust (F7, opcional)
**Como** auditor de seguridad, **quiero** que `wsa-elevated` (root en Android) esté escrito en
Rust, **para** eliminar errores de memoria en el componente más privilegiado del invitado.
- CA1: `rust_binary` con el mismo nombre, ruta, `.rc` y contexto SELinux (`wsa_elevate`).
- CA2: conserva el paso de terminal y stdio con `pidfd_getfd`, sin que ningún descriptor de la
  app pase por el daemon.

---

## Épica E5: host en segundo plano, keymapper y CLI

### HU-5.1: host en segundo plano (F5)
**Como** usuario, **quiero** que el host arranque al iniciar sesión y conecte todos los puentes en
cuanto la VM de WSA esté activa, **para** no hacer nada a mano.
- CA1: detecta la VM por HCS y reconecta cuando Android reinicia.
- CA2: el uso de CPU en reposo no supera al de la versión C++. Nada sondea mientras ambos lados
  están activos.
- CA3: el icono de bandeja, las actualizaciones y la ventana de desbloqueo funcionan igual que hoy.

### HU-5.2: keymapper (F5)
**Como** jugador, **quiero** mapear teclas y ratón a toques, **para** jugar con teclado.
- CA1: `Ctrl+Shift+K` abre el editor con cada pulsación (la repetición de tecla no lo alterna).
- CA2: los perfiles existentes se cargan sin conversión.

### HU-5.3: CLI estable para scripts (F2–F5)
**Como** usuario avanzado, **quiero** que la CLI acepte la misma sintaxis y produzca la misma
salida, **para** que mis scripts no se rompan.
- CA1: todos los alias de ayuda (`help`, `--help`, `-h`, `-?`, `/?`, `/h`, `/help`) funcionan.
- CA2: las pruebas de referencia (HU-0.4) pasan byte a byte, salvo el número de versión.
- CA3: los códigos de salida coinciden con los de la versión C++.

---

## Épica E6: interfaz gráfica y cierre de la migración

### HU-6.1: misma interfaz, mismo aspecto (F6)
**Como** usuario, **quiero** que la ventana se vea y se comporte igual (tema claro y oscuro, Mica,
DPI por monitor), **para** no tener que aprender nada nuevo.
- CA1: capturas comparadas con las de la versión C++ en 100 %, 150 % y 200 % de escala, en ambos
  temas.
- CA2: los menús, el panel de apps y los diálogos de APK y USB conservan sus atajos.

### HU-6.2: accesibilidad (F6)
**Como** usuario de lector de pantalla, **quiero** que Narrador lea todos los controles, **para**
poder instalar y configurar WSA-Rust.
- CA1: Inspect (UIA) muestra nombre, rol y estado de cada control, igual que hoy.
- CA2: toda la interfaz se puede usar solo con el teclado.

### HU-6.3: proyecto 100 % Rust (F6)
**Como** mantenedor, **quiero** eliminar `WSA-Next.vcxproj` y todo el C++ de `src/`, **para**
tener una sola toolchain y una sola forma de compilar.
- CA1: `build.ps1` solo invoca `cargo`, y `build_msi.ps1` empaqueta el binario como
  `WSA-Rust.exe`.
- CA2: `CLAUDE.md` y `README.md` describen la nueva compilación y arquitectura.
- CA3: el tamaño del ejecutable Release x64 es de 4 MB o menos.

---

## Épica E7: desarrollo multiplataforma

### HU-7.1: contribuir desde Linux o macOS (F0–F6)
**Como** contribuidor sin Windows, **quiero** compilar y probar la lógica y generar un `.exe` en
cruzado, **para** poder aportar cambios.
- CA1: `cargo test --workspace --exclude <crates windows>` pasa en Linux y macOS (ver
  [compilacion.md](compilacion.md)).
- CA2: `cargo xwin build --release --target x86_64-pc-windows-msvc -p wsa-platform` produce un `.exe`
  que arranca en Windows 11.
- CA3: la documentación indica qué no se puede hacer fuera de Windows: firmar la versión oficial,
  generar el MSI y ejecutar la integración con WSA.

### HU-7.2: daemons Android en Rust (F7)
**Como** contribuidor de la imagen Android, **quiero** compilar los daemons Rust en AOSP con
`scripts/android/build.sh`, **para** que entren en la imagen igual que los de C++.
- CA1: `build.sh` sincroniza `wsa-proto` en `device/wsa/common/rust/`.
- CA2: cada daemon migrado conserva el nombre de módulo, el `.rc` y la política SELinux.
- CA3: los daemons sin AIDL se pueden compilar fuera de AOSP con `cargo ndk` para pruebas rápidas.
