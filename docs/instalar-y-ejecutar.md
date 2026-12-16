# Instalar y ejecutar WSA-Rust: pruebas en local y producción

| Quiero… | Ve a |
|---|---|
| Probarlo en mi PC con el certificado de prueba | [Parte A](#parte-a-probar-en-local) |
| Publicarlo para otras personas | [Parte B](#parte-b-producción) |

**Estado (2026-12-15).** Esta guía se irá ajustando con las pruebas reales:

- La **instalación real funciona** en un PC con Windows 11: Android arranca y el host conecta con él.
- La **ventana** está integrada, pero es nueva: se ha comprobado con imágenes, aún no con uso real.
- **Producción todavía no es posible**: faltan el certificado y una versión de Android publicada (parte B).

---

## Parte A. Probar en local

### A.1 Requisitos

| Requisito | Cómo comprobarlo |
|---|---|
| Windows 11 | `bin\WSA-Rust.exe status` → `Supported yes` |
| Virtualización activada en la BIOS/UEFI y «Plataforma de máquina virtual» | `status` → `Virtual Machine Platform yes`. La instalación la activa si falta, y entonces hay que reiniciar |
| 8 GB de RAM (mejor 16) y unos 10 GB libres en `C:` | Android descarga 1,2 GB y ocupa 3,7 GB, más tus apps |
| PowerShell 7 y Rust, para compilar | [instalar-rust.md](instalar-rust.md) |
| **El WSA-Next oficial y el WSA de Microsoft Store, desinstalados** | Usan el mismo paquete de Windows: solo puede funcionar uno. Si tienes datos en ellos, haz antes una copia |

### A.2 Compilar y firmar

Desde la raíz del repositorio, en PowerShell 7 **normal** (sin administrador):

```powershell
pwsh .\scripts\build.ps1 -TestPublisher
pwsh .\scripts\sign-test.ps1 -File bin\WSA-Rust.exe
pwsh .\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1
bin\WSA-Rust.exe status
```

`status` debe decir `WSA-Rust build   test build (test certificate)`. Si dice `unofficial` o `modified`, el
host en segundo plano no arrancará: repite los tres primeros pasos **en ese orden**.

El mensaje `UnknownError` al firmar es normal: Windows no confía en el certificado de prueba, pero esta
compilación sí lo reconoce. No hace falta instalar ningún certificado.

### A.3 Instalar el programa

```powershell
msiexec /i "$PWD\bin\WSA-Rust.msi" /l*v "$env:TEMP\wsa-rust-msi.log"
```

Windows pedirá permiso de administrador con **editor desconocido**: es lo esperado con el certificado de
prueba. El programa queda en `C:\Program Files\WSA`.

### A.4 Instalar Android

El MSI instala solo el programa; Android se descarga aparte. En PowerShell 7 **como administrador**:

```powershell
$wsa = 'C:\Program Files\WSA\WSA-Rust.exe'
& $wsa check   --source mirror    # opcional: qué se va a descargar
& $wsa install --source mirror    # descarga, verifica, descomprime y registra
$LASTEXITCODE                     # 0 = bien; 5 = instalado, reinicia Windows antes de abrir Android
```

Android queda registrado para la cuenta que ejecuta `install`. Si tu usuario no es administrador y Windows te
pide la contraseña de **otra** cuenta, se registrará para esa otra.

`--source mirror` es necesario por ahora: la fuente normal es `github.com/rtaparay/wsa`, que todavía no
tiene ninguna versión de Android publicada (error 404). El espejo sirve el Android del proyecto original,
y se comprueba su firma.

### A.5 Ejecutar y comprobar

**Con la ventana:** menú Inicio › WSA-Rust, o `bin\WSA-Rust.exe` sin argumentos. Windows pide permiso de
administrador. La primera vez, elige **Origen › Servidor espejo kvc.pl**: con el origen por
defecto dirá que no encuentra ninguna versión, porque `rtaparay/wsa` aún no tiene ninguna publicada.

**Con la línea de comandos:**

Desde aquí, en una consola normal:

```powershell
$wsa = 'C:\Program Files\WSA\WSA-Rust.exe'
& $wsa launch      # abre Android
& $wsa status      # «Installed release» y «Release check (host)»
Get-ScheduledTask -TaskName WSA-Rust                          # el host, al iniciar sesión
Get-Content "$env:LOCALAPPDATA\WSA-Rust\bluetooth.log" -Tail 30   # registro del host
```

| Prueba | Comando |
|---|---|
| Instalar una app | `& $wsa install-apk C:\ruta\app.apk` |
| Ver las apps | `& $wsa apps` |
| Google Play | `& $wsa register`, y abrir después la Play Store |
| adb | `& $wsa developer-mode on`, `& $wsa stop` (administrador), `& $wsa launch`, `adb connect 127.0.0.1:58526` |
| USB | `& $wsa usb --list`, `& $wsa usb --attach <id>` (administrador) |
| NFC, módem, Windows Hello | `& $wsa nfc --list-readers`, `& $wsa modem`, `& $wsa hello --check` |
| Detener Android | `& $wsa stop` (administrador) |

Todos los comandos: `& $wsa help`.

### A.6 Probar un cambio en el código

Repite A.2 y A.3. El MSI nuevo sustituye al instalado, aunque tenga el mismo número de versión, y conserva
Android y sus datos. No hace falta repetir A.4.

Para probar solo la línea de comandos, sin instalar nada: `cargo run -p wsa-platform -- status`.

### A.7 Copia de seguridad y desinstalación

```powershell
& $wsa backup D:\Copias       # administrador; detiene Android mientras copia
```

- **Conservando las apps y sus datos:** Configuración › Aplicaciones › WSA-Rust › Desinstalar.
- **Borrando también los datos de Android:** ejecuta el **mismo** MSI con el que instalaste, elige quitar y
  marca la casilla de los datos. **No se puede deshacer.**

### A.8 Problemas frecuentes

| Síntoma | Causa y solución |
|---|---|
| `cannot update the lock file … --locked` | `Cargo.lock` no está al día: `cargo metadata --offline --format-version 1 > $null` y compila otra vez |
| `check` o `install` da 404 | Falta `--source mirror` |
| Un comando sale con código 3 | No disponible: falta administrador, el dispositivo, o una compilación firmada. El mensaje lo dice |
| Bluetooth, USB, NFC o el keymapper no funcionan y Android sí | El host no está en marcha. Mira su registro: `not an official build` significa que el `.exe` no está firmado (A.2) |
| Android no arranca | Virtualización desactivada en la BIOS/UEFI, o reinicio pendiente |
| El MSI falla | Busca `Return value 3` en `%TEMP%\wsa-rust-msi.log` |

---

## Parte B. Producción

> **Nunca publiques una compilación hecha con `-TestPublisher`.** Confía en un certificado de prueba, y quien
> tuviera su clave podría firmar programas que esas copias aceptarían.

### B.1 Qué falta antes de poder publicar

| # | Falta | Dónde se explica |
|---|---|---|
| 1 | Probar la parte A completa en un PC real, también con la ventana | [plan](plan-migracion-rust.md), ola 6 |
| 2 | Comprar un certificado de firma de código | [firma-codigo.md](firma-codigo.md), sección 3 |
| 3 | Poner sus datos en `crates/wsa-win/src/signature.rs` | [firma-codigo.md](firma-codigo.md), secciones 6 y 7 |
| 4 | Decidir de dónde sale Android (B.2) | Aquí |
| 5 | Compilar la imagen Android con la corrección de seguridad L20 | [compilacion.md](compilacion.md), sección 3.4 |

Sin los puntos 2 y 3, una compilación normal abre Android, pero el host no arranca: no hay Bluetooth, USB, NFC,
Windows Hello, keymapper ni root.

### B.2 De dónde sale Android

| Opción | Qué implica |
|---|---|
| **Publicar tu propia versión** en `rtaparay/wsa` | Es la fuente por defecto del programa. Las imágenes incluyen software de Microsoft y, en la variante con Play, de Google: **comprueba que puedes redistribuirlo** antes de subirlo |
| Usar el espejo del proyecto original | Dependes de sus versiones, y hay que seguir aceptando su firma: hoy `signature.rs` admite un solo editor, así que habría que ampliarlo a dos |

### B.3 Compilar y firmar

```powershell
pwsh .\scripts\build.ps1 -Rebuild                                      # SIN -TestPublisher
pwsh C:\privado\firmar.ps1 -File bin\WSA-Rust.exe                      # tu certificado
pwsh .\scripts\build_msi.ps1 -SignScript C:\privado\firmar.ps1         # SIN -AllowUnsigned
bin\WSA-Rust.exe status                                                # «official (publisher signature)»
```

`firmar.ps1` es tuyo y no va en el repositorio. Con el certificado en el almacén de Windows basta con:

```powershell
param([Parameter(Mandatory)][string]$File)
$signtool = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe'
& $signtool sign /fd SHA256 /sha1 <THUMBPRINT> /tr <servidor de tiempo de tu CA> /td SHA256 $File
if ($LASTEXITCODE) { throw "No se pudo firmar $File" }
```

El sello de tiempo (`/tr`) es obligatorio en la práctica: sin él, las firmas dejan de valer cuando caduca el
certificado. Para Windows en ARM, añade `-Platform ARM64` a los dos scripts.

### B.4 Publicar

1. **Android.** Genera los componentes `.zst` y `manifest.json` (las opciones, en `cargo xtask help`):

   ```powershell
   cargo xtask package --images <imágenes> --wsa <paquete WSA 2407> --initrd <initrd.img> --out release --version 15.0.AAAAMMDD --wsl Ubuntu
   ```

2. **El programa, en el manifiesto**, con su tamaño y su SHA-256, para que WSA-Rust ofrezca la actualización:

   ```powershell
   Copy-Item bin\WSA-Rust.msi release\
   cargo xtask app --manifest release\manifest.json --msi release\WSA-Rust.msi --version 0.5.0
   ```

   El MSI debe estar ya firmado con tu certificado, y llamarse `WSA-Rust….msi`: el programa ignora los
   instaladores de otros productos.
3. **El catálogo**, cuando el manifiesto ya no vaya a cambiar, y la comprobación de todo:

   ```powershell
   cargo xtask catalog --manifest release\manifest.json
   pwsh C:\privado\firmar.ps1 -File release\manifest.cat
   cargo xtask check --dir release
   ```

4. **GitHub (`rtaparay/wsa`).** Son dos publicaciones:

   | Etiqueta | Contenido |
   |---|---|
   | `components` (ARM64: `arm64-preview`) | `manifest.json`, `manifest.cat`, los `.zst` y `WSA-Rust.msi`. **No** la marques como «latest» |
   | `v0.5.0`, «latest» | `WSA-Rust.msi`, `WSA-Rust.zip` y las notas |

### B.5 Comprobar antes de anunciar

En un PC limpio, sin Rust ni certificados de prueba:

- [ ] El MSI muestra tu editor, no «editor desconocido».
- [ ] `WSA-Rust.exe check` (sin `--source`) encuentra la versión y dice `official (publisher signature)`.
- [ ] `install`, `launch` y `verify` terminan con código 0.
- [ ] El host arranca al iniciar sesión, y funcionan Bluetooth, USB y Windows Hello.
- [ ] Actualizar desde la versión anterior conserva las apps y sus datos.
- [ ] Desinstalar conserva los datos, o los borra si se marca la casilla.

### B.6 Qué hace el usuario final

1. Descarga `WSA-Rust.msi` de la página de versiones y lo instala.
2. Abre WSA-Rust y pulsa **Instalar**, o ejecuta `WSA-Rust.exe install` como administrador.
3. Reinicia Windows si se lo pide, y abre Android.

A partir de ahí, el host arranca solo con Windows y WSA-Rust avisa cuando hay una versión nueva.

Instalación desatendida: `msiexec /i WSA-Rust.msi /qn /norestart DESKTOPSHORTCUT=""` instala el programa, y
`WSA-Rust.exe install --yes --no-progress`, como administrador, instala Android **para la cuenta que lo
ejecuta**.
