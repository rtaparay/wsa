# Plan de migración de WSA-Next a Rust

## 0. Estrategia revisada (2026-12-12): `legacy/` + reescritura en la raíz

Esta sección **sustituye** a la estrategia de biblioteca estática dentro del exe C++ (`wsa-ffi`,
apartado 4.1, tareas de `wsa-ffi` en la fase 0 y `arquitectura.md` §3.6). El resto del plan
(crates, orden por riesgo, pruebas, riesgos y decisiones) sigue vigente.

| Antes | Ahora |
|---|---|
| Rust se enlaza dentro de `WSA-Next.exe` como `wsa_ffi.lib` y sustituye módulos uno a uno | El C++ completo vive en `legacy/` y sigue siendo el producto publicado; la raíz es un workspace Rust nuevo que se reescribe al lado |
| Cada fase publica un exe híbrido | Se publica desde `legacy/` hasta que el `WSA-Next.exe` de Rust alcance paridad; entonces se cambia |
| Binario final `wsa-next` | Crate **`wsa-platform`** (`apps/wsa-platform`); el ejecutable y el producto **siguen llamándose `WSA-Next.exe` / WSA-Next** (compatibilidad con el MSI, las actualizaciones, los scripts y `HKCU\Software\KVC\WSA-Next`) |

Estructura actual del repositorio (rama `rust-migration`):

```
/                     workspace Rust: Cargo.toml, rust-toolchain.toml, .cargo/config.toml
  crates/             crates portables de la ola 1 (y los de Windows en olas siguientes)
  apps/wsa-platform/  binario WSA-Next.exe (por ahora solo `version`)
  resources/          iconos, app.rc, en.rc, resource.h y los 20 .lng (copia principal)
  android/ graphics/ images/   sin cambios: no son código legado
  legacy/             src/, third_party/, installer/, WSA-Next.vcxproj(.filters), .slnx,
                      build.ps1, build_msi.ps1 (rutas ajustadas a ../android y ../LICENSE.md)
```

Decisiones tomadas:

| Fecha | Decisión |
|---|---|
| 2026-12-12 | Solo Windows: no se prepara una versión para Linux |
| 2026-12-12 | El crate de la app es `wsa-platform` |
| 2026-12-13 | **Producto separado: WSA-Rust.** Ejecutable `WSA-Rust.exe`; clave de ajustes `HKCU\Software\KVC\WSA` (y `HKLM\Software\KVC\WSA` para la caché de digests); carpeta de instalación por defecto `C:\Program Files\WSA`. Recursos (`app.rc`, `app.manifest` → `KVC.WSARust`, `en.rc`, 20 `.lng`) renombrados de WSA-Next a WSA-Rust, salvo las líneas de copyright. El UpgradeCode propio del MSI queda para la ola 6 |
| 2026-12-15 | **Editor «WSA-Rust» y certificado de prueba.** Hasta comprar un certificado, las compilaciones de prueba (`build.ps1 -TestPublisher` + `scripts/sign-test.ps1`) aceptan el de `certs/`; la compilación normal no |
| 2026-12-15 | **`wsa-app`**: lo que comparten la línea de comandos y la ventana (`System`, ajustes del host, Google Play), sacado de `apps/wsa-platform` |
| 2026-12-15 | **Primera instalación real.** WSA-Rust (MSI de prueba) instalado en un PC con Windows 11: Android 15 arranca, el host se inicia con Windows, valida la versión como oficial y conectan identidad, Wi-Fi, registro de Google Play, huella y bloqueo. Sin probar aún: USB, Bluetooth, NFC, módem (no hay), keymapper, root, copia de seguridad, actualización y desinstalación |
| 2026-12-15 | **Los scripts de compilación viven en `scripts/`** (`build.ps1`, `build_msi.ps1`, `sign-test.ps1`). Se ejecutan desde la raíz: `pwsh .\scripts\build.ps1`. Los de la imagen Android y el kernel, en `scripts/android/`; `check.sh` y `sync.sh` se llaman ahora `check-daemons.sh` y `sync-crates.sh` |
| 2026-12-12 | Carpetas de Windows en Android: se **sigue usando el servidor Plan9 de Windows** (`vp9fs.dll`, el de WSL). La ola 3 porta solo el control (WSFD, ya en `wsa_9p::control`) y el proceso `folders-server` (COM `IPlan9FileSystem`); el servidor 9P2000.L de `wsa-9p` queda en reserva, sin uso |
| 2026-12-12 | Nuevas direcciones del proyecto: repositorio **`github.com/rtaparay/wsa`** (API: `https://api.github.com/repos/rtaparay/wsa/releases/latest`) y página **`https://wsa.factueco.com/wsa`**. Centralizadas en `wsa_manifest::sources` (port de `Config.h`). El mirror `kvc.pl/android*` no cambia. `legacy/` sigue con las antiguas. `rtaparay/wsa` aún no tiene la versión `components` publicada |
| 2026-12-15 | **El nombre WSA-Next pasa a WSA-Rust** en la aplicación, la imagen Android, los scripts y la documentación. Se quedan: el copyright del autor original, `legacy/`, los parches de `graphics/`, los enlaces a `wesmar/wsa-next`, las menciones al producto original y los identificadores técnicos: etiquetas criptográficas (número de serie y unidad de Android), la cuenta SMB `wsa-next`, `org.wsanext.*`, `WsaNextRegistration`, `wsa-next-touch` y `wsa-next-bluetooth.certificate`. Cambiar esos rompería datos guardados, la imagen ya publicada o código de `vendor/wsa` que no está en el repositorio |
| 2026-12-15 | **`legacy/` no se sube al repositorio** (está en `.gitignore`): queda como copia local de referencia. Los tests que comparan con el C++ no comprueban nada si la carpeta no existe |

Resultado de la ola 1 y pendientes que surgieron:

| Crate | Tests | Dependencias | Notas y pendientes |
|---|---:|---|---|
| `wsa-proto` | 68 | ninguna | 19 puertos. **Fallo real en `legacy/`:** WSEV admite 2048 bytes en Windows, pero el daemon puede enviar hasta 2060 (`elevated.cpp` 173–177 frente a `ElevationProtocol.h` `kMaxPayload`); Windows corta la conexión. Otras diferencias menores entre lados documentadas en el crate |
| `wsa-lang` | 21 | ninguna | `lng-check`/`lng-export` idénticos al C++. Pendiente: ¿exigir el orden de `{}`? (el C++ no lo hace); `lng-check` de un archivo ilegible no da error (fallo del C++) |
| `wsa-manifest` + `wsa-unpack` | 98 (+1 ignorado de 2 GiB) | serde, serde_json, ruzstd, sha2 | zstd en Rust puro (`ruzstd`, ventana de 2 GiB). Pendiente: probar con un `.zst` real `--long=31` y medir velocidad; JSON con claves duplicadas ahora se rechaza |
| `wsa-apk` | 75 | miniz_oxide, crc32fast | Más estricto que el C++ con ZIP malformados. Pendiente: CRC activado por defecto; nombres peligrosos se omiten en vez de rechazar el archivo |
| `wsa-usbip` + `wsa-nci` | 66 | ninguna | Todos los tests del C++ portados. Pendiente: ¿límite propio del búfer de salida del exportador USB? |
| `wsa-at` + `wsa-9p` | 60 | ninguna | AT idéntico al C++. Carpetas: se mantiene el servidor Plan9 de Windows (ver decisiones) |
| `wsa-bt-stack` | 67 | aes | Las 5 prioridades hechas (HCI, controlador, cripto LE, L2CAP/ATT/SMP, SDP/RFCOMM). Queda la parte WinRT para la ola 4 |

Fallos encontrados en `legacy/` durante la migración (sin corregir en el C++):

| # | Fallo | Dónde | Efecto | En Rust |
|---|---|---|---|---|
| L1 | **Corregido 2026-12-13.** El daemon de elevación puede enviar peticiones de hasta 2060 bytes; Windows admitía 2048 | `android/.../elevate/elevated.cpp` 173–177 frente a `legacy/src/biometrics/ElevationProtocol.h` (`kMaxPayload`) | Windows corta la conexión en vez de pedir Windows Hello, si la lista de paquetes y el comando son largos a la vez | Corregido en los dos: `legacy/src/biometrics/ElevationProtocol.h` (`kMaxPayload` = 4+4+2+1024+2+1024 = 2060, `static_assert`; compilado con MSVC) y `wsa-proto` (`MAX_PAYLOAD` = 2060, tests). Entrada en `CHANGELOG.md` (Unreleased) |
| L2 | `ErrorText` busca `wmiutils.dll` en `System32`, pero está en `System32\wbem` | `legacy/src/support/Common.cpp` 27 | Todos los errores de WMI (`WBEM_E_*`) se muestran como «unknown error» | Corregido en `wsa-win` (ruta completa) |
| L3 | `lng-check` de un archivo que no se puede leer no da error ni mensaje | `legacy/src/app/Cli.cpp` | Un archivo ausente pasa la comprobación | Igual que el C++, por paridad (pendiente de decidir) |
| L4 | **Corregido 2026-12-13.** `restore`: si no se podía apartar un disco actual, la limpieza borraba en LocalCache todos los archivos con nombre de disco de la copia, incluido el disco que no se movió y los siguientes | `legacy/src/core/Backup.cpp` 170–183 | **Pérdida de los datos actuales de Android** al fallar una restauración | Corregido en `legacy/` (solo se devuelven los discos movidos; las copias parciales se borran solo tras un fallo de copia; compilado con MSVC `/W4 /WX /sdl`) y en `wsa-core`. Entrada en `CHANGELOG.md` |
| L5 | **Corregido 2026-12-13.** La desinstalación añadía dos veces el mismo aviso de APK sobrantes | `legacy/src/core/Uninstall.cpp` 255–256 | Aviso duplicado | Corregido en `legacy/` (`Uninstall.cpp`, compilado con MSVC) y en `wsa-core` |
| L6 | **Corregido 2026-12-13.** `memory <GB>` desbordaba: `(gb << 30) + (4 << 30)` da la vuelta (`17179869184` → 0 bytes); `wcstoull` acepta `-N`/`+N`; `default` distingue mayúsculas | `legacy/src/app/Cli.cpp` 1595–1601 | Memoria de la VM incorrecta con valores enormes | Corregido en `legacy/` (`Cli.cpp`: solo dígitos, máximo 6, comparación en GB, `default` sin distinguir mayúsculas; compilado con MSVC) y en `wsa-cli` |
| L7 | **Corregido 2026-12-13.** `--version` en cualquier posición sustituye al comando (`uninstall --yes --version` solo imprime la versión); la ayuda solo se reconoce en `argv[1]`; `refresh-google-play x` sale con 2 sin mensaje | `legacy/src/app/Cli.cpp` 113, 1270, 1775 | Comportamiento confuso de la CLI | Corregido en `legacy/` y `wsa-cli`: `--version` solo en el lugar del comando, ayuda (`--help`, `-h`, `/?`…) en cualquier posición, `refresh-google-play x` explica el error |
| L8 | **Corregido 2026-12-13.** Instalar APK podía responder «ocupado» sin esperar: entre dos clientes el host cierra una instancia de la tubería y crea la siguiente, y en ese instante `WaitNamedPipeW` falla con `ERROR_FILE_NOT_FOUND` | `legacy/src/apk/Transfer.cpp` 320–324 y 688–717 | `IDS_APK_BUSY` espurio | Corregido en `legacy/` (`Transfer.cpp`: se espera hasta el plazo aunque la tubería desaparezca un momento) y en `wsa-bridges`, con un test que reproduce el hueco entre instancias (falla con la lógica antigua) |
| L9 | **Corregido 2026-12-13.** Una conexión del proxy que termina de conectar después de cerrarse la sesión se une igualmente y la sesión espera a que se cierre | `legacy/src/proxy/ProxyBridge.cpp` 211–226 y 118–128 | La sesión del proxy no termina a tiempo | Corregido en `wsa-bridges` y en `legacy/` (`ProxyBridge.cpp`: `Join` no se une si `m_ending` ya está activo, comprobado bajo el mutex) |
| L10 | **Revisado 2026-12-13: no era una carrera real.** Posible carrera de datos en `released`: se escribe desde el hilo del callback de parada y se lee en el hilo de vigilancia sin sincronización | `legacy/src/nfc/NfcBridge.cpp` (`ReaderWatch::Run`) | Ninguno: el destructor de `std::stop_callback` espera al callback y su escritura ocurre antes de la lectura | `std::atomic<bool>` en `legacy/` (`NfcBridge.cpp`) y `AtomicBool` en `wsa-bridges`, solo por claridad |
| L11 | **Corregido 2026-12-13.** Sin letra de unidad libre, el log dice «mapping  failed (error 1248)» con la letra vacía | `legacy/src/host/Share.cpp` | Cosmético | Corregido en `legacy/` (`Share.cpp`) y `wsa-bridges`: «no free drive letter» |
| L12 | **Corregido 2026-12-15.** La línea `ERR` del relay de MMS podía superar los 1024 bytes que lee Android | `legacy/src/telephony/`: `MmsRelay.cpp` 76, 295 | Android mostraba «answer too long» en vez del motivo | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L13 | **Corregido 2026-12-15.** Un APN con IPv4 e IPv6 solo usaba IPv4 | `legacy/src/telephony/`: `MmsRelay.cpp` 129, 298 | Servidor MMS solo IPv6 inalcanzable | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L14 | **Corregido 2026-12-15.** Uso tras liberar: un evento del módem en curso seguía llamando a la sesión terminada | `legacy/src/telephony/`: `Modem.cpp` 427 (`Stop`) | Posible caída del host | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L15 | **Corregido 2026-12-15.** Dos SMS simultáneos podían llegar al RIL en otro orden que el registrado | `legacy/src/telephony/`: `ModemBridge.cpp` 63–80 | `AT+CNMA` borraba o rechazaba el mensaje equivocado | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L16 | **Corregido 2026-12-15.** Parar el host esperaba hasta 2 minutos a un SMS en envío | `legacy/src/telephony/`: `Modem.cpp` 514 | Cierre lento | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony`; en C++ una desconexión del RIL aún espera |
| L17 | **Corregido 2026-12-15.** Longitud de cabecera WSP escrita en un byte y no como `uintvar` | `legacy/src/telephony/`: `Modem.cpp` 181 | Aviso MMS erróneo con tipos de contenido de 127+ caracteres | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L18 | **Corregido 2026-12-15.** Los SMS de clase 0 comparten índice 0: un segundo sin confirmar, o uno rechazado, se perdía | `legacy/src/telephony/`: `Modem.cpp` 319 | SMS perdido | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L19 | **Corregido 2026-12-15.** SMS de más de 255 bytes truncado en la longitud; registro del router sin limpiar al fallar; envíos caducados nunca retirados | `legacy/src/telephony/`: `Modem.cpp` 507, 420, 515 | Varios menores | Corregido en `legacy/` (compilado con MSVC) y en `wsa-telephony` |
| L20 | **Corregido 2026-12-15.** **Seguridad, imagen Android.** Seis servicios aceptaban como «Windows» a cualquier proceso que conectara por vsock, sin comprobar el CID: root (WSEV), registro (WSRG), huella (WSFP), Bluetooth, MMS y el módem (RIL) | `elevated.cpp`, `WsaFingerprint.cpp`, `BluetoothHci.cpp`, `wsa-mms.cpp`, parche 0001 de `device/google/cuttlefish` | Un proceso de Android con permiso para abrir vsock podría aprobarse root o la huella a sí mismo | Solo se acepta `VMADDR_CID_HOST`. Los tres parches de cuttlefish se aplican sobre `android-15.0.0_r36`; `wsa-mms.cpp` compila en Linux con cabeceras mínimas. **Falta compilar en AOSP y publicar una imagen nueva** |
| L21 | **Corregido 2026-12-15.** **Seguridad.** El código 0 del proceso auxiliar de Windows Hello significaba «verificado»: cualquier salida limpia concedía; una verificación simultánea a una cancelación contaba | `WindowsHello.cpp` (`VerifyAsUser`, `RunVerifyHelper`, `RequestVerification`) | Root o huella concedidos sin verificación | `legacy/` y `wsa-biometrics`: cada resultado tiene su código, 0 es un fallo |
| L22 | **Corregido 2026-12-15.** **Seguridad.** El diálogo de root podía mostrar un comando cortado sin avisar, comillas falsas o caracteres invisibles; además, «ocupado» espurio, periodo de bloqueo leído tarde, minutos de recuerdo sin validar y reconexión en bucle de la ventana de bloqueo | `ElevationBridge.cpp`, `HelloBridge.cpp`, `AndroidLock.cpp` | El usuario podía aprobar un comando distinto del que leía | `legacy/` y `wsa-biometrics` |
| L23 | **Corregido 2026-12-15.** USB: adaptador serie listado con la identidad del hub, copia de controlador ofrecida cuando no sirve o caducada, pérdida de datos a baja velocidad, ajustes COM de otro programa y «offline» falso | `Inventory.cpp`, `DriverBinding.cpp`, `Exporter.cpp`, `UsbBridge.cpp` | Varios | `legacy/` y `wsa-usb` |
| L24 | **Corregido 2026-12-15.** Bluetooth: emparejamiento sin respuesta tras una excepción, aplazamiento sin completar, datos escritos justo antes de cerrar RFCOMM perdidos, log detenido tras una rotación fallida | `ClassicLink.cpp`, `LeLink.cpp`, `Log.cpp` | Varios | `legacy/` y `wsa-bluetooth` |
| L25 | **Corregido 2026-12-15.** Host: 15 fallos de arranque, parada y bandeja (ajuste o parada perdidos durante el arranque, `Restart` con éxito falso, icono que no aparece, tarea desactivada contada como activa…) | `Host.cpp`, `Tray.cpp`, `LastWindow.cpp` | Varios | `legacy/` y `wsa-host` |
| L26 | **Corregido 2026-12-15.** Keymapper: 17 fallos, dos de memoria (índice fuera de rango al borrar un control mientras se arrastra; nombre de tecla con NUL leído fuera de límites) y varios dedos o botones que quedaban pulsados | `Mapper.cpp`, `Session.cpp`, `Overlay.cpp`, `Profile.cpp`, `TouchLink.cpp`, `GameWindow.cpp` | Varios | `legacy/` y `wsa-keymap` |
| L27 | **Corregido 2026-12-15.** Los errores de red de WinHTTP (12xxx) salían como «unknown error»; DLL de la tabla de importación cargables desde la carpeta del `.exe`; `bluetooth --list-vms` callaba el error | `Common.cpp`, `WSA-Next.vcxproj`, `Cli.cpp` | Mensajes inútiles; suplantación de DLL en copias portátiles | `legacy/` (`/DEPENDENTLOADFLAG:0x800`) y Rust. L2 (WMI) queda corregido también en el C++ |
| L28 | **Corregido 2026-12-15. Seguridad.** El MSI ejecutaba como LocalSystem la ruta de `[EXISTINGEXE]`, una propiedad pública que puede fijar quien lo inicia sin elevación; además la carpeta «fija» se podía mover con `INSTALLDIR=`, una instalación silenciosa no impedía volver a una versión anterior, y el script fallaba si el nombre de usuario tiene tildes | `build_msi.ps1` | Posible escalada de privilegios (no probada, deducida del diseño) | `legacy/` (tablas comprobadas en un MSI de prueba; **sin instalar**) y el `build_msi.ps1` nuevo |
| L29 | **Corregido 2026-12-15.** WSA-Rust reconocía como suyo el Android del WSA-Next oficial (ambos escribían `wsa-next.json`): desinstalar uno borraba el otro. Además, quitar todo cambiaba el driver Vulkan y GLES 3.1 del WSA de otro producto | `Uninstall.cpp`, `wsa-core/src/uninstall.rs` | Pérdida de los datos de Android del otro producto | WSA-Rust usa `wsa-rust.json`; lo de Vulkan/GLES, en ambos |
| L30 | **Corregido 2026-12-15.** **Seguridad.** La ventana, elevada, ejecutaba `shutdown.exe` sin ruta completa; y la etiqueta de un APK podía falsificar líneas de la pregunta de instalación con saltos o caracteres de dirección | `MainWindowCommands.cpp`, `ApkDialog.cpp` | Posible ejecución de otro programa como administrador (deducido, no probado); pregunta engañosa | `legacy/` (cada archivo compilado con MSVC, sin enlazar) y `wsa-gui`, `wsa-window`, `wsa-dialogs` |
| L31 | **Corregido 2026-12-15.** **Pérdida de datos.** El acceso directo de una app sustituía cualquier archivo del escritorio con el mismo nombre; tras «Quitar todo» se volvían a escribir ajustes | `AppsPanel.cpp`, `MainWindowState.cpp`, `MainWindowLayout.cpp` | Accesos directos ajenos borrados | `legacy/` (cada archivo compilado con MSVC, sin enlazar) y `wsa-gui`, `wsa-window`, `wsa-dialogs` |
| L32 | **Corregido 2026-12-15.** La ventana se congelaba al detener WSA mientras leía la versión; podían solaparse dos trabajos; botones que quedaban desactivados; Enter no pulsaba el botón enfocado, y en un diálogo pulsaba Aceptar aunque el foco estuviera en Cancelar | `MainWindow*.cpp`, `Dialogs.cpp` | Bloqueos y confirmaciones no deseadas | `legacy/` (cada archivo compilado con MSVC, sin enlazar) y `wsa-gui`, `wsa-window`, `wsa-dialogs` |
| L33 | **Corregido 2026-12-15.** Unos 35 fallos más de la GUI: menús reconstruidos mientras estaban abiertos (posible uso tras liberar), destino Direct2D perdido que no se rehacía, foco perdido, colores del otro tema, teclas repetidas en el panel de apps, errores borrados en el diálogo USB, código de salida de `open-apk` | `legacy/src/gui/` | Varios | `legacy/` (cada archivo compilado con MSVC, sin enlazar) y `wsa-gui`, `wsa-window`, `wsa-dialogs` |
| L34 | **Corregido 2026-12-15, imagen Android.** Los comandos de root heredaban `SIGPIPE` ignorada (`yes \| head -1` daba «Broken pipe»); `wsa-mms` terminaba si MmsService cerraba a medias; el nombre de paquete `..` se aceptaba al copiar datos OBB | `elevate/exec.cpp`, `telephony/wsa-mms.cpp` | Comandos que fallan, MMS detenido; lo último solo con un host de Windows malicioso | C++ (compilado en Linux con cabeceras mínimas) y Rust |
| L35 | **Solo corregido en Rust.** Un mensaje a medias de Windows bloquea el daemon entero | `proxy.cpp` 245, `wifi.cpp` 166, `touch.cpp` 245 | Servicio parado hasta reconectar; solo Windows puede provocarlo | Los daemons en Rust leen sin bloquear |
| L36 | **Corregido 2026-12-15, imagen Android.** Si Windows se desconectaba mientras Android enviaba, el proceso de Bluetooth terminaba (SIGPIPE o el `LOG_ALWAYS_FATAL` de AOSP en `H4Protocol::Send`); con más de 128 KB pendientes al colgar, la desconexión no se notificaba nunca | `bluetooth/BluetoothHci.cpp` 227, 382 | Bluetooth de Android caído, o dado por conectado sin estarlo | C++: los dos fallos reproducidos y corregidos en Linux con el `h4_protocol.cc` real de AOSP. También en la HAL en Rust |
| L37 | **Corregido 2026-12-15.** Si `SHA256SUMS.txt` no acababa en salto de línea, el último archivo del overlay no se aplicaba, sin aviso | `scripts/android/package-release.sh` 128 | Versión publicada con una DLL sin sustituir | Script y `cargo xtask package` |
| L38 | **Corregido 2026-12-15, imagen Android.** Con el disco de datos lleno no se contaban los arranques con KernelSU-Next, así que la protección contra dos arranques fallidos no actuaba nunca | `kernelsu/wsa-kernelsu.sh` 80 | Android podía quedar sin arrancar | Corregido en el script y en `kernelsu/rust` |
| L39 | **Corregido 2026-12-15.** `build.ps1 -Rebuild` y `-Clean` no limpiaban la aplicación: `cargo clean --profile` ignora `--target` y vaciaba `target\release` | `scripts/build.ps1` 170 | Una recompilación «completa» reutilizaba lo anterior | Script y `cargo xtask build` |
| L40 | **Solo corregido en Rust.** Fallos de los scripts de herramientas: `deploy-test.ps1` detenía WSA y retiraba discos antes de comprobar las entradas; `integrate-play-apps.sh` aceptaba `..` en los nombres de `play-apps.json` (podía escribir o borrar fuera de su carpeta) y podía sobrescribir el `base.apk` recogido; `fetch_gms.sh` y `extract_images.sh` daban por buenas descargas y extracciones a medias; `dexcompat.py` ignoraba los errores de `aapt2` | `scripts/android/` | Solo afectan a quien compila la imagen | Usar los comandos `cargo xtask` |
| L41 | **Solo en WSA-Rust, corregido 2026-12-15.** OpenGL ES 3.1 no tenía efecto: WSA-Rust guardaba `GraphicsBackend` en `KVC\WSA`, pero `libGLESv2.dll` lo lee de `KVC\WSA-Next`, clave compilada en la DLL | `wsa-core/src/wsa_settings.rs` | La opción aparecía activada y Android seguía en OpenGL ES 3.0 | Se escribe en las dos claves |
| — | **Solo en WSA-Rust, corregido 2026-12-15.** El manifiesto del espejo anuncia `WSA-Next.msi`: con una versión mayor que la de WSA-Rust, se habría ofrecido instalar el otro producto como actualización | `wsa-core/src/update.rs` | Actualización al producto equivocado | `own_setup`: solo se ofrece un `WSA-Rust*.msi` |

Estado de los tests (2026-12-12): `cargo test --workspace` → **todos pasan**; de los 5 ignorados se ejecutaron a mano:

| Test ignorado | Resultado |
|---|---|
| `wsa-net` `fetches_over_the_internet` | Pasa |
| `wsa-win` `opens_the_project_page` | Pasa |
| `wsa-unpack` `window_of_exactly_2_gib_is_accepted` | Pasa |
| `wsa-win` `official_release_vouches` | Pasa con la versión oficial firmada de `wesmar/wsa-next` (`components`): firma del editor reconocida y manifiesto presente en el catálogo |
| `wsa-hyperv` `finds_wsa_and_connects_to_adbd` (como administrador) | **Pasa (2026-12-13)** tras activar el modo desarrollador de WSA (`WSA-Next.exe developer-mode on`) y reiniciar WSA: encuentra la VM por HCS y conecta con adbd por socket de Hyper-V (vsock 5555). El modo desarrollador queda activado |

Para ejecutar los ignorados:

```powershell
cargo test --workspace                                  # todo
cargo test -p wsa-win -p wsa-hyperv -p wsa-net          # solo la ola 2 (los de la ola 1 ya pasaron: 455)
cargo test -p wsa-win -- --ignored                      # ignorados: abre el navegador / necesita WSA_NEXT_RELEASE_DIR
cargo test -p wsa-hyperv -- --ignored                   # necesita WSA en marcha y administrador
cargo test -p wsa-net -- --ignored                      # necesita internet
```

Reglas mientras convivan:

- `legacy/` solo recibe correcciones, no funciones nuevas. Cada corrección se apunta para portarla
  al crate Rust correspondiente.
- Las traducciones se editan en `resources/language/`; `legacy/src/resources/` queda congelada.
- Los parsers y protocolos se validan contra el comportamiento de `legacy/` (pruebas de referencia).

Olas de trabajo (subagentes en paralelo, cada uno con su carpeta exclusiva):

| Ola | Contenido | Estado |
|---|---|---|
| 0 | Rama, mover a `legacy/`, workspace, endurecimiento (CFG, CET, `/Brepro`, CRT estática) verificado con `dumpbin` | Hecha |
| 1 | `wsa-proto`, `wsa-lang`, `wsa-manifest` + `wsa-unpack`, `wsa-apk`, `wsa-usbip` + `wsa-nci`, `wsa-at` + `wsa-9p`, `wsa-bt-stack` | Hecha (455 tests, clippy y fmt limpios, ~38 000 líneas) |
| 2 | `wsa-win` (errores, registro, COM, WinTrust y catálogos, caché de digests, WMI, BCrypt), `wsa-hyperv` (HCS, sockets de Hyper-V, `StopToken`) y `wsa-net` (descargas WinHTTP). Únicos crates con `unsafe` (cada bloque con `// SAFETY:`). Compila, clippy y fmt limpios. Tests ejecutados el 2026-12-12: 6 fallaban y se corrigieron (WMI aplicaba `CoSetProxyBlanket` al `IUnknown` en vez de a cada interfaz → `WBEM_E_ACCESS_DENIED`; tests que suponían catálogos de Microsoft y `kernel32.dll` sin firma incrustada) | Hecha |
| 3 | `wsa-core` (instalación, actualización, desinstalación, copias, verificación, estado, Magisk/KernelSU, registro del paquete, ApkStore, apps en el menú Inicio; 74 tests), `wsa-bridges` (proxy, Wi-Fi, NFC, relay de adb, registro e identidad, unidad Z:, carpetas con el servidor Plan9 de Windows, transferencia de APK; 72 tests) y `wsa-cli` (CLI idéntica salvo nombre y carpeta, `main` de `WSA-Rust.exe`, recursos; 56 tests). Workspace: **778 tests pasan**, 14 ignorados; `WSA-Rust.exe` Release 715 KB (x64) / 690 KB (ARM64) con CFG y CET | Hecha |
| 4 | `wsa-usb` (44 tests), `wsa-telephony` (37), `wsa-biometrics` (87; Hello, root WSEV, ventana de desbloqueo WSLK), `wsa-bluetooth` (39; WinRT sobre `wsa-bt-stack`). **Sin probar con hardware real ni con un Android en marcha**: solo simulaciones | Hecha (2026-12-15) |
| 5 | `wsa-keymap` (101 tests), `wsa-host` (38; RunBackground, instancia única, tarea de inicio de sesión, bandeja, avisos) y la integración en `apps/wsa-platform`: `background.rs` enchufa los 21 puentes, todos los comandos de la CLI están conectados y funcionan los modos `host --background`, `folders-server` y `hello-verify`. Workspace: **1 164 tests pasan**, 28 ignorados; `WSA-Rust.exe` Release 2,5 MB. En Release el host exige la firma del editor (código 3 sin ella): falta decidir el certificado de WSA-Rust (`docs/firma-codigo.md`) | Hecha (2026-12-15) |
| 6 | `wsa-gui` (59 tests; base Direct2D/UIA), `wsa-window` (39; ventana principal), `wsa-dialogs` (44; panel de apps, diálogos de APK, USB y compartir), conectados a `WSA-Rust.exe`; `build.ps1` y `build_msi.ps1` (UpgradeCode propio, x64 y ARM64, 20 idiomas). Workspace: 1 309 tests. `WSA-Rust.exe` Release 3,0 MB. Comprobado dibujando la ventana en imágenes; **falta usarla en una pantalla real** | Hecha (2026-12-15) |
| 7 | Lado Android en Rust junto al C++: `wsa-guest` (biblioteca común), los diez programas `wsa-proxy`, `-wifi`, `-touch`, `-usb`, `-folders`, `-smbd`, `-mms`, `-elevated`, `-elevate-exec` y `-zero`, y las tres HAL AIDL (Bluetooth, huella, NFC; el tag `android-15.0.0_r36` tiene el backend Rust). Compilan para x86_64 y aarch64 con rustc 1.81, el de AOSP r36 (`common/rust/check.sh`); 150 tests en Linux y 25 pruebas de extremo a extremo del root. **Desactivados por defecto**: `WSA_RUST_DAEMONS=true scripts/android/build.sh`. **Sin compilar en AOSP ni ejecutar en Android**: Soong, SELinux, VINTF y binder solo los prueba una imagen real | Código hecho (2026-12-15); falta la imagen |
| 8 | `crates/xtask`: `cargo xtask package` (sustituye a `package-release.sh`, también en Windows), `app` (el MSI en el manifiesto), `catalog` y `check`; 15 tests y comparación con el script real. Los scripts Python se dejaron entonces porque portarlos no aporta nada (`dexcompat.py`, `dexmodel.py`, `split_ms_classes.py`: análisis a mano; `patch-ndk-translation.py`: solo se usa en `build.sh`); `patch-wsldevicehost.py` está además dentro de `xtask` | Hecha (2026-12-15) |
| 9 | **Todo el código propio en Rust** (petición del usuario, 2026-12-15). Android: el proxy de WebView del traductor ARM, los arranques de Magisk y KernelSU-Next, el punto de montaje de Houdini (tras `WSA_RUST_DAEMONS`), el `app_process64` del traductor y la prueba USB/IP del kernel. Herramientas: cada script de `scripts/` tiene su comando en `cargo xtask`, comparado con el original sobre datos reales o simulados. `build` y `msi` dan el mismo ejecutable byte a byte y un MSI con las mismas tablas y los mismos 34 transforms que los scripts (x64 y ARM64). Los originales se conservan en `scripts/` como referencia. Workspace: **1 419 tests pasan**. Siguen siendo procesos externos: `makecab`, `qemu-img`, `e2fsprogs`, `adb`, las herramientas de AOSP y, en `sign-test` y `catalog`, un PowerShell que llama a `Set-AuthenticodeSignature` y `New-FileCatalog`. **Sin probar:** una compilación real de AOSP o del kernel, un WSA real con `deploy`/`appcompat`/`collect-play` y las descargas de `gms` | Código hecho (2026-12-15); falta la imagen |

## 1. Objetivo y motivación

WSA-Next es un instalador, una interfaz y un host en segundo plano que pasa a Android, a través de
sockets de Hyper-V, hardware y servicios de Windows: Bluetooth, Windows Hello, NFC, USB, módem, Wi-Fi,
proxy, carpetas y otros. Gran parte del código analiza bytes que no controla:

- **Lo que llega por red:** `manifest.json`, componentes zstd, tar, el MSI de actualización.
- **Archivos que elige el usuario:** APK, APKS, XAPK y OBB.
- **Flujos que envía la VM de Android:** HCI, L2CAP, SDP y RFCOMM de Bluetooth; USB/IP; NCI de
  NFC; comandos AT del módem; 9P2000.L de carpetas; SMB; marcos de cada puente.

Varios de esos caminos corren con privilegios de administrador. Rust elimina por construcción las
clases de error más graves en ese tipo de código: desbordamientos, uso tras liberar y carreras de
datos. Además permite probar la lógica fuera de Windows, que hoy es imposible porque los tests son
programas sueltos compilados con `cl`.

**Objetivos medibles**

| # | Objetivo | Medida |
|---|---|---|
| O1 | Paridad funcional | Cada comando de la CLI y cada puente se comporta igual que en la última versión C++ (pruebas de referencia, sección 6) |
| O2 | Salida de la CLI idéntica | La salida en inglés de la CLI coincide byte a byte, porque los scripts de los usuarios la analizan |
| O3 | Sin `unsafe` fuera de las capas FFI | `unsafe` solo en `wsa-win`, `wsa-ffi` y los envoltorios de APIs; `#![forbid(unsafe_code)]` en los crates portables |
| O4 | Endurecimiento igual o mejor | CFG (`/guard:cf`), CET en x64, compilación reproducible y recibo de compilación con hashes |
| O5 | Tamaño | `WSA-Next.exe` ≤ 4 MB en Release x64 (hoy ~2 MB; ver riesgo R3) |
| O6 | Lógica probable en cualquier SO | `cargo test` de los crates portables pasa en Windows, Linux y macOS en CI |
| O7 | Un solo origen de verdad para los protocolos | `wsa-proto` sustituye los pares `Protocol.h`/`protocol.h` |

## 2. Alcance

### Dentro del alcance

- **Ejecutable de Windows (`src/`, ~40 500 líneas, C++23).** Incluye la CLI, la GUI Direct2D, el
  host en segundo plano y sus catorce puentes más el relay de adb, el núcleo de
  instalación/actualización/copia de seguridad, el soporte de APK, el keymapper y las traducciones.
- **Recursos de Windows.** `app.rc`, iconos, manifiesto y tabla de cadenas se conservan y se
  compilan desde `build.rs`.
- **Herramientas de compilación.** `build.ps1` pasa a invocar `cargo`; `build_msi.ps1` se adapta.
- **Opcional (fase 7): daemons y HAL de Android** en `android/device/wsa/wsa_x86_64/`, ~7 500 líneas.
  Son `wsa-elevated`, `wsa-proxy`, `wsa-wifi`, `wsa-touch`, `wsa-usb`, `wsa-folders`, `wsa-smbd`,
  `wsa-mms` y las HAL de Bluetooth, huella y NFC.

### Fuera del alcance

| Elemento | Motivo |
|---|---|
| `android/patches/**` | Parches a AOSP (Java/C++ de Google): se mantienen como parches |
| `android/tools/kernel/**` | Parches y configuración del kernel Linux (C) |
| `sepolicy`, `.rc`, `.mk`, RRO | Configuración, no programas |
| `registration/*.java`, `tools/locales/SetLocales.java` | Android solo arranca esas piezas como clases Java (DEX), que Rust no genera |
| `wsa_arm64/audio/service.cpp` | HIDL (`libhidl`) solo existe para C++ y Java; desde Rust haría falta este mismo archivo en C++ |
| `kernelsu/mount-guard-test.c` | Prueba funciones de una cabecera C del kernel incluyéndola |
| `graphics/patches/**` | Parches a ANGLE y Mesa |
| ~~Scripts Python/shell~~ | Entraron en la ola 9: `cargo xtask` |
| `third_party/zstd`, `third_party/puff` | Se sustituyen por crates, no se traducen |

## 3. Situación actual (línea base)

| Área | Ruta | Líneas C++ | Datos no confiables | Prioridad de seguridad |
|---|---|---:|---|---|
| GUI Direct2D | `src/gui` | 9 160 | No | Baja |
| Bluetooth (pila HCI propia sobre WinRT) | `src/bluetooth` | 5 738 | Sí (desde Android) | **Alta** |
| Host en segundo plano | `src/host` | 3 961 | Sí (9P, SMB, adb) | **Alta** |
| Keymapper | `src/keymap` | 3 262 | No | Baja |
| Núcleo (install/update/backup/root) | `src/core` | 2 784 | Sí (manifiesto) | **Alta** |
| App/CLI | `src/app` | 2 456 | Argumentos | Media |
| Instalación de paquetes | `src/install` | 2 416 | Sí (zstd, tar) | **Alta** |
| Soporte (JSON, SHA-256, firma, ajustes, WMI) | `src/support` | 2 113 | Sí (JSON) | **Alta** |
| APK/AAB/ZIP | `src/apk` | 1 828 | Sí (archivos del usuario) | **Alta** |
| Telefonía (módem, SIM, MMS) | `src/telephony` | 1 626 | Sí (AT, MMS) | **Alta** |
| USB/IP | `src/usb` | 1 467 | Sí (USB/IP) | **Alta** |
| Windows Hello y elevación | `src/biometrics` | 1 144 | Sí | **Alta** (concede root) |
| Descargador WinHTTP | `src/net` | 464 | Sí | Media |
| Proxy | `src/proxy` | 455 | Sí | Media |
| Wi-Fi | `src/wifi` | 434 | Poco | Media |
| NFC | `src/nfc` | 383 (+826 NCI compartido) | Sí (NCI) | **Alta** |

Datos de compilación que la migración debe conservar:

- **Compilador y CRT:** MSVC toolset v145, C++ latest, CRT estática (`/MT`), subsistema Windows.
- **Opciones:** `/W4 /WX /sdl /guard:cf`, CET en x64, `/Brepro`,
  `/experimental:deterministic` y `/pathmap`.
- **Recibo de compilación:** `bin\build-receipt.json` con los hashes de entradas y salidas.
- **Plataformas:** x64 (versiones oficiales) y ARM64 (`bin\arm64`).
- **Traducciones:** 20 archivos `.lng` con IDs numéricos (`IDS_*` en `resource.h`); el inglés está
  incrustado en `en.rc`.
- **Ajustes:** `HKCU\Software\KVC\WSA-Next`.

## 4. Estrategia

### 4.1 Migración incremental con biblioteca estática (patrón estrangulador)

No se hace una reescritura paralela completa: con ~40 000 líneas y un producto que publica a
menudo, tardaría más de un año sin entregar valor, y su paridad sería difícil de demostrar. Se usa
este esquema:

1. Se crea un workspace de Cargo en la raíz. El crate `wsa-ffi` (`crate-type = ["staticlib"]`)
   produce `wsa_ffi.lib`.
2. `build.ps1` ejecuta `cargo build` antes de MSBuild, y `WSA-Next.vcxproj` enlaza `wsa_ffi.lib`.
3. Cada módulo C++ se sustituye por una función `extern "C"` de Rust con la misma semántica. Las
   cabeceras C se generan con `cbindgen`. El `.cpp` antiguo se borra en el mismo PR que lo
   sustituye, para que nunca haya dos implementaciones activas.
4. Orden de sustitución: primero las hojas del grafo de dependencias (soporte, parsers), después
   los consumidores (núcleo, puentes) y por último la orquestación y la GUI.
5. En la fase 6 se invierte el control: `main` pasa a Rust (crate `wsa-platform`, binario) y desaparece
   el proyecto de Visual Studio.

**Reglas de la frontera FFI**

- Se usan solo tipos C: punteros con longitud, `u16` para UTF-16 y códigos de error.
- Se compila con `panic = "abort"`. Toda función exportada envuelve su cuerpo en `catch_unwind`.
- Rust se compila con `-C target-feature=+crt-static`, para usar la misma CRT estática que `/MT`.
- No se mezclan dos zstd. Mientras convivan, la descompresión vive solo en un lado (ver R6).

### 4.2 Separar la lógica de la E/S ("sans-IO")

Cada protocolo y cada parser se escribe como una máquina de estado pura: recibe bytes y devuelve
eventos o bytes de salida, sin sockets, sin handles y sin WinRT. La E/S de Windows queda en una
capa fina. Esto permite:

- probar con `cargo test` en Linux y macOS, en CI barato;
- fuzzing con `cargo-fuzz` (libFuzzer) en Linux;
- reutilizar el mismo código en los daemons Android de la fase 7.

### 4.3 Un solo origen para los protocolos vsock

`wsa-proto` es un crate `#![no_std]`, sin dependencias externas salvo, opcionalmente, `zerocopy`
(presente en `external/rust/crates` de AOSP). Define puertos, magics, versiones, cabeceras y mensajes
de los puentes WSBT, WSFP, WSEV, WSRL, WSMM, WSRG, WSAP, WSSM, WSFD/WSP9, WSKM, WSWF, WSPX/WSPD,
WSNF y WSUB. Hasta que el lado Android se migre, `cbindgen` genera desde ese crate los
`protocol.h` de Android, con una prueba de CI que falla si el archivo generado difiere del
versionado. Así se acaba con el "kept in step" manual.

### 4.4 Elección de bibliotecas

| Necesidad | Hoy | En Rust | Nota |
|---|---|---|---|
| Win32, COM, WinRT | Win32 SDK, C++/WinRT, WRL | `windows` (WinRT/COM) y `windows-sys` (Win32 plano) | Crates oficiales de Microsoft. `windows-sys` reduce el tiempo de compilación y el tamaño |
| Registro | `Settings.cpp` | `windows-registry` | Misma clave `HKCU\Software\KVC\WSA-Next` |
| JSON | `support/Json.cpp` | `serde` + `serde_json` | Validación estricta: `deny_unknown_fields` donde proceda |
| SHA-256 | BCrypt | `sha2`, o BCrypt mediante `windows-sys` | Decidir por tamaño y por FIPS (D4) |
| zstd | `third_party/zstd` | `zstd` (enlaza libzstd) o `ruzstd` (Rust puro) | `--long=31` requiere una ventana de 2 GiB: verificar soporte en `ruzstd` (spike F0) |
| Deflate de APK | `third_party/puff` | `miniz_oxide` | Rust puro |
| ZIP/APK | `apk/Zip.cpp` | Parser propio sobre `miniz_oxide`, o `zip` | El parser propio tiene límites estrictos: tamaños, rutas, zip bombs |
| tar | `install/Unpack.cpp` | `tar` + validación propia de rutas | Mantener el rechazo de `..`, letras de unidad y nombres de dispositivo |
| HTTP | WinHTTP | WinHTTP mediante `windows-sys` | Conserva el proxy del sistema, el reintento IPv6→IPv4 y el cambio HTTP/2↔1.1 (#66). No se usa `reqwest` |
| Firma | WinTrust, catálogos | WinTrust mediante `windows-sys` | Sin equivalente portable fiable |
| Hilos y cancelación | `std::jthread`, `std::stop_token` | `std::thread` + un token de cancelación propio | Sin runtime async (D2) |
| CLI | Parser propio | Parser propio o `lexopt` | `clap` cambiaría el formato de la ayuda (O2) |
| GUI | Direct2D, DirectWrite, UIA | Las mismas APIs mediante `windows` | Conserva el aspecto Windows 11, Mica y la accesibilidad (D1) |
| Recursos `.rc` | `rc.exe` | `embed-resource` o `winresource` en `build.rs` | En compilación cruzada requiere `llvm-rc` |
| Registro de eventos | Archivos de log propios | `log` y un backend propio mínimo | Mismo formato y ubicación de logs |

**Política de dependencias.** `cargo-deny` revisa licencias (MIT, Apache-2.0 o BSD) y avisos de
seguridad. `cargo vendor` permite compilar las versiones oficiales sin red. `Cargo.lock` se
versiona y entra en el recibo de compilación.

## 5. Fases

Las estimaciones son en **semanas de una persona** con experiencia en Rust y Win32, solo para dar
orden de magnitud. Cada fase termina con un `WSA-Next.exe` publicable y con su entrada en
`CHANGELOG.md`.

### Fase 0: preparación (2–3 semanas)

- Workspace de Cargo, `rust-toolchain.toml` (versión estable fijada, edición 2024), `wsa-ffi`
  vacío enlazado al `.vcxproj`.
- `build.ps1` ejecuta `cargo` con las opciones de endurecimiento: `-Ccontrol-flow-guard`,
  `/CETCOMPAT`, `/Brepro`, `--remap-path-prefix` y `+crt-static`. Añade al recibo `Cargo.lock`,
  `rust-toolchain.toml`, `rustc -vV` y los hashes de `rust/**`.
- CI: Windows (x64 y ARM64) para la compilación completa; Linux y macOS para `cargo test` de los
  crates portables, `clippy`, `fmt`, `cargo-deny` y la compilación cruzada con `cargo-xwin` como
  comprobación.
- **Spikes de cobertura de API** en `windows-rs`. Cada uno es una prueba de una tarde:
  - HCS (`HcsEnumerateComputeSystems`) y `AF_HYPERV`/`SOCKADDR_HV`;
  - `IUserConsentVerifierInterop`;
  - `Windows.Devices.Sms` y `mbnapi`;
  - Bluetooth LE/RFCOMM;
  - `Windows.Management.Deployment`;
  - `wlanapi`, `winscard`, `winusb` y `cfgmgr32`.
- **Pruebas de referencia de la versión C++:** salidas de la CLI, trazas de marcos vsock de cada
  puente y manifiestos o APK de ejemplo con su resultado esperado (sección 6).
- Registrar las decisiones D1–D6 (sección 8) como ADR en `docs/adr/`.

**Salida.** El exe C++ con `wsa_ffi.lib` vacía compila igual, el recibo incluye Rust y la CI está en
verde en los tres sistemas operativos.

### Fase 1: fundaciones portables (4–6 semanas)

- `wsa-proto`: todos los protocolos y la generación de los `protocol.h` de Android con `cbindgen`.
- `wsa-lang`: parser de `.lng`, reglas de marcadores `{}` y `{0}`, `lng-check` y `lng-export`.
  `build.rs` genera las constantes `IDS_*` desde `resource.h`.
- `wsa-win` (base): handles RAII, cadenas UTF-16, registro (`Settings`), WMI, consulta de firma
  Authenticode.
- `wsa-support`: `Json` sobre serde, `Sha256`, `Text`.
- Sustituciones mediante FFI: `support/Json`, `support/Sha256`, `support/Settings`,
  `support/Signature` y la carga y comprobación de `.lng`.

**Salida.** `lng-check` y `lng-export` producen salida idéntica, y los `protocol.h` generados
coinciden con los actuales.

### Fase 2: cadena de publicación e instalación (8–12 semanas)

- `wsa-manifest`: modelo y validación de `manifest.json` (componentes `disk`, `file`, `archive`;
  `app`, `kernelsu`, `minimum`; firma por catálogo).
- `wsa-unpack`: zstd en streaming con límite de tamaño y SHA-256 al vuelo, tar con validación de
  rutas, escritura a `<nombre>.new` y conmutación atómica.
- `wsa-apk`: ZIP, AXML (`AndroidManifest.xml` binario), APKS/XAPK/OBB y `apk-info`.
- `wsa-net`: descargador WinHTTP con reanudación por rangos, 5 intentos, IPv6→IPv4 y HTTP/2↔1.1.
- `wsa-core`: `Install`, `Update`, `Uninstall`, `Backup`/`Restore`, `Release`, `System`,
  `Magisk`, `KernelSu`.
- Fuzzing continuo de `wsa-manifest`, `wsa-unpack` y `wsa-apk`.
- Comandos de la CLI que pasan a Rust: `status`, `check`, `install`, `verify`, `uninstall`,
  `backup`, `restore`, `discard-previous`, `apk-info`, `install-apk`, `apps` y `msi`.

**Salida.** Instalación limpia, actualización incremental, reversión y desinstalación verificadas
en una máquina de prueba con WSA 2407. El fuzzing sin hallazgos abiertos.

### Fase 3: puentes sencillos (4–6 semanas)

- `wsa-host-io`: `Guest::Serve` y `Guest::Connect` (HCS + Hyper-V sockets), con cancelación.
- Puentes: `proxy` (WSPX/WSPD), `wifi` (WSWF), `nfc` (WSNF, con `wsa-nci` sustituyendo a
  `NciController.cpp`), `folders` (control WSFD con `wsa_9p::control` + proceso `folders-server` que aloja el servidor Plan9 de Windows por COM; WSP9 lo sirve `vp9fs.dll`), `share`, `AdbRelay` y `TouchLink` (WSKM).
- `NciController` deja de compartirse como C++. Mientras la HAL de NFC de Android siga en C++,
  consume `wsa-nci` mediante una biblioteca estática C, o se conserva el `.cpp` congelado
  (decisión en F3).

**Salida.** Cada puente pasa sus trazas de referencia y una prueba manual en WSA.

### Fase 4: puentes complejos (12–18 semanas)

- `wsa-usbip` + `usb`: inventario PnP, cambio de controlador a WinUSB, exportador USB/IP con los
  límites actuales (64 KiB por transferencia, 32 operaciones pendientes, SUBMIT/UNLINK).
- `wsa-at` + `telephony`: módem AT, SIM, `mbnapi`, SMS por WinRT, relay de MMS.
- `biometrics`: Windows Hello (WSFP) y el puente de elevación (WSEV), que concede root y requiere
  revisión de seguridad dedicada.
- `wsa-bt-stack` + `bluetooth`: H4, HCI, L2CAP, SDP, RFCOMM, cripto LE, inquiry y enlaces LE y
  clásicos sobre WinRT. Es el módulo más grande; se divide en tres entregas: HCI y controlador,
  LE/GATT, clásico/RFCOMM.

**Salida.** Paridad con las pruebas de aceptación de `src/usb/README.md` y `src/bluetooth/README.md`,
y fuzzing de los parsers HCI, L2CAP, SDP, RFCOMM, USB/IP, AT y NCI.

### Fase 5: host en segundo plano y keymapper (8–12 semanas)

- `wsa-host`: `RunBackground`, ciclo de vida de los puentes, `Tray`, `Updates`, `Registration`,
  `Identity`, `AndroidLock` (ventana de desbloqueo), `LastWindow`, `Folders` y el servidor de
  carpetas (`folders-server`).
- `wsa-keymap`: perfiles, mapeador, overlay, `GameWindow`, sesión y atajo `Ctrl+Shift+K`.
- La CLI completa en Rust (`wsa-cli`). El `main` C++ solo despacha a la GUI.

**Salida.** El host en segundo plano 100 % en Rust funciona tras iniciar sesión, y la CLI
completa es idéntica a la de referencia.

### Fase 6: GUI e inversión del control (12–16 semanas)

- `wsa-gui`: `MainWindow` (layout, menús, estado, comandos, accesibilidad UIA), `AppsPanel`,
  `ApkDialog`, `UsbDialog`, `ShareMenu`, `Theme` (claro/oscuro, Mica, DPI por monitor), tooltips
  y widgets propios Direct2D/DirectWrite.
- Binario `wsa-platform` en Rust con `main` propio. Se eliminan `WSA-Next.vcxproj`, `.filters` y `.slnx`.
- `build.ps1` compila solo con `cargo`. `build_msi.ps1` empaqueta `target\...\WSA-Rust.exe` con
  el nombre `WSA-Next.exe`.

**Salida.** Ningún `.cpp` en `src/`, el MSI se instala y actualiza desde la última versión C++, y
la accesibilidad está verificada con Narrador.

### Fase 7 (opcional): lado Android en Rust (10–16 semanas)

Orden recomendado, del menor al mayor riesgo:

1. `wsa-proxy`, `wsa-wifi`, `wsa-touch`, `wsa-usb` (`rust_binary` + `liblog_rust`, `libnix`,
   `libwsa_proto`).
2. `wsa-folders`, `wsa-smbd`, `wsa-mms`.
3. `wsa-elevated`, `wsa-elevate-exec`, `wsa-zero`: el root de las apps, el mayor beneficio de
   seguridad (`libbinder_rs`, SQLite).
4. HAL AIDL de Bluetooth, huella y NFC, si el `aidl_interface` correspondiente expone el backend
   `rust` en `android-15.0.0_r36`. Si no lo expone, la HAL se queda en C++ y su lógica se mueve a
   una biblioteca Rust con interfaz C.

Requisitos:

- `build.sh` sincroniza `crates/wsa-proto` en `device/wsa/common/rust/` con un `Android.bp`
  (`rust_library`).
- Soong no usa Cargo: los crates del lado Android solo pueden depender de crates presentes en
  `external/rust/crates` y no pueden tener `build.rs`.

### Fase 8 (opcional): herramientas

Reevaluar `package-release.sh` (podría pasar a `cargo xtask package`) y `dexcompat.py`/`dexmodel.py`.
Solo si aporta algo; no es necesario para los objetivos.

### Resumen de calendario

| Fase | Semanas (1 persona) | Acumulado |
|---|---:|---:|
| F0 Preparación | 2–3 | 2–3 |
| F1 Fundaciones | 4–6 | 6–9 |
| F2 Publicación e instalación | 8–12 | 14–21 |
| F3 Puentes sencillos | 4–6 | 18–27 |
| F4 Puentes complejos | 12–18 | 30–45 |
| F5 Host y keymapper | 8–12 | 38–57 |
| F6 GUI e inversión | 12–16 | 50–73 |
| F7 Android (opcional) | 10–16 | 60–89 |

Con dos personas, F3/F4 (puentes) y F6 (GUI) pueden avanzar en paralelo tras F2, lo que acorta el
calendario a unas 35–45 semanas para F0–F6.

## 6. Estrategia de pruebas

| Tipo | Qué cubre | Dónde corre |
|---|---|---|
| Unitarias (`cargo test`) | Parsers, máquinas de estado, `wsa-proto`, `wsa-lang`, `wsa-manifest`, `wsa-unpack`, `wsa-apk`, `wsa-bt-stack`, `wsa-usbip`, `wsa-at`, `wsa-nci` | Windows, Linux, macOS |
| Referencia (golden) | Salida de cada comando de la CLI y ayuda (`help`), con fixtures grabados desde la versión C++ en F0 | Windows |
| Trazas de protocolo | Secuencias de marcos vsock grabadas por puente y reproducidas contra la implementación Rust, con un guest simulado sobre un socket local | Windows (E/S) y cualquier SO (lógica) |
| Diferenciales | Durante la convivencia: el mismo input al parser C++ y al Rust mediante FFI; los resultados deben coincidir | Windows |
| Fuzzing (`cargo-fuzz`) | Manifiesto, tar, zstd, ZIP/AXML, HCI/L2CAP/SDP/RFCOMM, USB/IP, NCI, AT, 9P | Linux (CI nocturno) |
| Integración en WSA real | Sustituye a los tests independientes actuales (`src/usb/tests`, `src/nfc/tests`), que pasan a `tests/` de cada crate. Además, `scripts/android/deploy-test.ps1` y las pruebas de aceptación de cada README | Máquina Windows 11 con WSA 2407 |
| Accesibilidad | Narrador e Inspect (UIA) sobre la GUI | Windows |

## 7. Riesgos

| # | Riesgo | Impacto | Mitigación |
|---|---|---|---|
| R1 | Una API usada no está bien cubierta por `windows-rs` (HCS, `hvsocket`, `IUserConsentVerifierInterop`, `Windows.Devices.Sms`) | Alto | Spikes en F0. Si faltan, se declaran a mano con `windows-core`/`#[link]` en `wsa-win` |
| R2 | La paridad de comportamiento se rompe en casos borde (reintentos de red, desconexiones de la VM, orden de los apagados) | Alto | Pruebas de referencia y de trazas desde F0; un módulo por PR; borrar el `.cpp` en el mismo PR |
| R3 | El binario crece, sobre todo por WinRT (`windows`) y la GUI | Medio | `windows-sys` donde baste, `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip`; presupuesto O5 vigilado en CI |
| R4 | Hilos y apartamentos COM/WinRT mal gestionados (STA/MTA) | Medio | Envoltorios en `wsa-win` que fijan el apartamento por hilo; reglas documentadas en `arquitectura.md` |
| R5 | La GUI propia (9 000 líneas de widgets Direct2D y accesibilidad UIA) es la parte más costosa y la de menor beneficio de seguridad | Medio | Va al final (F6), puede quedarse en C++ más tiempo enlazada como estática y es independiente del resto |
| R6 | Símbolos duplicados o dos zstd durante la convivencia | Bajo | Solo un lado descomprime; si se usa el crate `zstd`, se retira `third_party/zstd` en el mismo PR |
| R7 | La firma o la reproducibilidad de las versiones oficiales cambia | Alto | Las versiones oficiales se compilan solo en Windows con MSVC. El recibo incluye la toolchain de Rust. Se comprueba la reproducibilidad compilando dos veces y comparando hashes |
| R8 | En el lado Android, Soong no admite el crate o la dependencia deseada | Medio | `wsa-proto` sin dependencias; verificar `external/rust/crates` del tag usado antes de cada daemon |
| R9 | Las traducciones se desincronizan | Bajo | Se mantienen los IDs numéricos y los `.lng`; `lng-check` en CI |

## 8. Decisiones pendientes (registrar como ADR en F0)

| # | Decisión | Recomendación |
|---|---|---|
| D1 | GUI: portar Direct2D tal cual, o usar un framework (Slint, egui, WinUI) | **Portar Direct2D/DirectWrite** con `windows`: conserva el aspecto, Mica, UIA y el tamaño. Un framework cambiaría la UX y la accesibilidad |
| D2 | Hilos frente a async (`tokio`) | **Hilos y token de cancelación**, como hoy con `std::jthread`. Los puentes hacen E/S bloqueante sobre pocos sockets; un runtime añade tamaño sin beneficio claro |
| D3 | FFI: `extern "C"` + `cbindgen` frente a `cxx` | **`extern "C"` + `cbindgen`**: el código usa mucho `std::wstring` y `cxx` no lo admite. La frontera es temporal |
| D4 | SHA-256 y criptografía: `sha2` frente a BCrypt | **BCrypt** en Windows (FIPS, tamaño) detrás de un trait, con `sha2` en las pruebas portables |
| D5 | zstd: `zstd` (C) frente a `ruzstd` | **`ruzstd`** si soporta la ventana de `--long=31` con rendimiento aceptable (spike F0); si no, `zstd` |
| D6 | Ubicación del workspace | **Raíz del repo** (`Cargo.toml`, `crates/`, `apps/`). Los daemons Android en Rust, en sus carpetas actuales de `android/device/wsa/` |

## 9. Definición de terminado (global)

- [ ] `src/` sin C++, `WSA-Next.vcxproj` eliminado y `build.ps1` compila solo con `cargo`.
- [ ] Objetivos O1–O7 cumplidos y medidos en CI.
- [ ] El MSI actualiza desde la última versión C++ sin perder ajustes (`HKCU\Software\KVC\WSA-Next`),
      host programado, carpetas compartidas ni configuración de root.
- [ ] `CLAUDE.md` y `README.md` actualizados (comandos, arquitectura, pruebas).
- [ ] Revisión de seguridad de los puentes que conceden privilegios (WSEV, USB, NFC) y del
      instalador elevado.
