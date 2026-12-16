# Crear una imagen de Android 16 para WSA-Rust

Guía de `scripts/android16/build-android16.ps1`. Es **experimental**: el script está escrito y su lógica se
ha probado con WSL y la compilación simulados, pero nadie ha compilado todavía un Android 16 con él.

## Estado (2026-12-16)

**Todavía no se puede obtener una imagen que funcione.** Faltan dos cosas que el script no puede resolver:

| Qué falta | Por qué importa | Cómo se consigue |
|---|---|---|
| **`vendor/wsa`** | Es la capa de integración del proyecto original y no está en este repositorio. Lleva los servicios del sistema, la SystemUI y las reglas de SELinux que WSA necesita. Sin ella la máquina virtual se apaga y las aplicaciones no tienen ventana. También hace falta para una imagen propia de Android 15 | Pedirla al autor de [WSA-Next](https://github.com/wesmar/wsa-next) o escribir una propia. En los dos casos hay que adaptarla a Android 16. Su contenido está descrito en [el README](../README.md#the-private-integration-layer-vendorwsa) |
| **23 de los 60 parches** | Se escribieron para Android 15 y no encajan en `android-16.0.0_r4` | Adaptarlos uno a uno ([cómo](#adaptar-un-parche)) |

Empieza por `vendor/wsa`: sin ella no compensa descargar 160 GB.

Lo que sí se ha comprobado con el código oficial de Android 16:

- Los otros 37 parches encajan. Encajar no garantiza que compilen ni que hagan lo mismo.
- Android 16 conserva las piezas para la partición vendor de WSA, que es de Android 13: las bibliotecas
  VNDK 33, las reglas de SELinux 33.0 y su matriz de compatibilidad.
- La configuración de compilación se llama `bp4a` (en Android 15 era `bp1a`). El script la detecta solo.

## Requisitos

| Requisito | Detalle |
|---|---|
| Windows 11 con PowerShell 7 | el script no funciona con Windows PowerShell 5.1 |
| WSL 2 con Ubuntu | `wsl --install -d Ubuntu`; otra distribución, con `-Distro` |
| Disco | unos **285 GB** libres en la unidad donde está la distribución, más el archivo de intercambio |
| Memoria para WSL | al menos 16 GB, y 32 GB sumando el intercambio |
| `vendor/wsa` para Android 16 | ver [Estado](#estado-2026-12-16) |

### Memoria de WSL

Se configura en `%USERPROFILE%\.wslconfig`. Cambia o añade estas líneas en la sección `[wsl2]` y deja las
demás como estén:

```ini
[wsl2]
memory=20GB
swap=32GB
```

El intercambio ocupa hasta 32 GB más de disco. Para aplicar el cambio, ejecuta `wsl --shutdown`. **Cierra
todo lo que esté en marcha en WSL, incluido Docker Desktop.**

### Disco

Si `C:` no tiene espacio suficiente, mueve la distribución a otra unidad:

```powershell
wsl --shutdown
wsl --manage Ubuntu --move D:\wsl\ubuntu
```

### Herramientas en Linux

`-Step Check` dice cuáles faltan. En Ubuntu:

```sh
sudo apt update && sudo apt install -y git curl rsync python3 zip unzip bc bison flex build-essential \
    qemu-utils cpio dwarves xsltproc libxml2-utils fontconfig zlib1g-dev libssl-dev libelf-dev clang lld llvm
git config --global user.name "Tu nombre"
git config --global user.email "tu-correo@ejemplo.com"
```

Falta además `repo`, la herramienta de descarga de Google:
[instrucciones oficiales](https://source.android.com/docs/setup/download).

## Pasos

En PowerShell 7, desde la raíz del repositorio. Cada paso se lanza a mano.

```powershell
.\scripts\android16\build-android16.ps1                 # 1. ver el plan; no hace nada
.\scripts\android16\build-android16.ps1 -Step Check     # 2. revisar el PC y los parches
.\scripts\android16\build-android16.ps1 -Step Kernel    # 3. kernel y módulos
.\scripts\android16\build-android16.ps1 -Step Sync      # 4. descargar Android 16
.\scripts\android16\build-android16.ps1 -Step Build -VendorWsa D:\wsa\vendor-wsa-16   # 5. compilar
```

| Paso | Qué hace | Disco |
|---|---|---|
| `Check` | comprueba WSL, herramientas, disco y memoria, y compara los 60 parches con Android 16. Descarga solo los archivos que tocan | unos MB |
| `Kernel` | compila el kernel 6.18 de WSA-Rust, KernelSU-Next y los módulos USB, iguales que en Android 15 | 15 GB |
| `Sync` | descarga el código de Android 16 con `repo` | 160 GB |
| `Build` | aplica los parches, compila y copia el resultado | 110 GB más |

- **Si un paso falla,** repítelo: `Sync` y `Build` siguen desde donde estaban.
- **`Build` no empieza** si algún parche no encaja, si falta `vendor/wsa` o si no están los pasos anteriores.
- **Resultado:** `bin\android16`, con `system.vhdx`, `system_ext.vhdx`, `product.vhdx` y `kernel`.

### Opciones

| Opción | Para qué sirve | Por defecto |
|---|---|---|
| `-Tag` | versión de Android 16 en AOSP | `android-16.0.0_r4` |
| `-Distro` | distribución de WSL | `Ubuntu` |
| `-WorkDir` | carpeta de trabajo en Linux; no puede estar en `/mnt` | `~/wsa-android16` |
| `-VendorWsa` | carpeta de Windows con la capa de integración | |
| `-WithoutVendorWsa` | compila sin ella, solo para ver si el resto compila. **No instales esa imagen** | |
| `-RustDaemons` | los programas de WSA-Rust dentro de Android, en Rust en lugar de C++ | C++ |
| `-Variant` | `userdebug` o `user` | `userdebug` |
| `-Out` | carpeta de las imágenes | `bin\android16` |
| `-Jobs` | descargas en paralelo de `Sync`; Google rechaza demasiadas | 4 |
| `-Force` | seguir aunque falte disco | |

La ayuda completa: `Get-Help .\scripts\android16\build-android16.ps1 -Full`.

### Qué no toca

Ni el WSA instalado, ni la imagen de Android 15, ni los archivos del repositorio. Todo se hace en una copia
dentro de WSL. La variante con Google Play no está incluida: `fetch_gms.sh` es para Android 15.

## Los 23 parches que no encajan

Los 9 marcados con ● fallan por sí mismos. Los otros 14 van detrás de uno de ellos en el mismo proyecto, así
que algunos pueden encajar cuando se adapte el anterior. Por eso conviene seguir el orden.

| Proyecto | Parche | Para qué sirve |
|---|---|---|
| `art` | ● 0003 | funciones nativas de aplicaciones ARM fuera de su espacio de nombres |
| `art` | 0004, 0005 | proteger las tablas JNI en aplicaciones traducidas |
| `device/google/cuttlefish` | ● 0001 | la SIM y los SMS, por el módem de Windows |
| `frameworks/base` | ● 0002 | el menú de imagen en imagen en cualquier pantalla |
| `frameworks/base` | 0008 | mantener el diálogo de huella mientras pregunta Windows Hello |
| `frameworks/base` | 0010, 0011 | escalar las aplicaciones de tamaño fijo, como los juegos |
| `frameworks/base` | 0014 | eventos del ratón de Windows |
| `frameworks/base` | 0015 | cerrar ventanas sin que se quede la transición a medias |
| `frameworks/base` | 0016 | bloqueo de pantalla sin vista propia |
| `frameworks/base` | 0017 | extraer las bibliotecas nativas de aplicaciones ARM |
| `frameworks/native` | ● 0001 | los datos con los que WSA crea cada ventana |
| `frameworks/native` | 0004 | Vulkan para aplicaciones |
| `frameworks/native` | 0005 | ventanas de aplicaciones ARM64 |
| `packages/modules/Bluetooth` | ● 0001 | contar los auriculares conectados en Windows |
| `packages/modules/Bluetooth` | 0002, 0003 | avisar de sus cambios y contarlos también como manos libres |
| `packages/modules/Connectivity` | ● 0002 | DHCP cuando Windows no da una dirección |
| `system/core` | ● 0002 | informes de fallos en la carpeta de Windows |
| `system/core` | 0003 | lo mismo, con otros errores |
| `system/linkerconfig` | ● 0001 | que Android encuentre Houdini, el traductor ARM |
| `system/sepolicy` | ● 0001 | reglas de SELinux del Bluetooth |

El motivo de cada parche está en [AOSP patches](../README.md#aosp-patches). La lista puede cambiar con otra
`-Tag`; `-Step Check` da siempre la actual.

## Adaptar un parche

No hace falta descargar todo Android: basta con el proyecto del parche. Este ejemplo, con
`system/linkerconfig`, descarga unos 3 MB. Se hace en WSL:

```sh
REPO=/mnt/c/proyectos/proyecto_subsystem_rust/wsa-rust     # este repositorio
PROYECTO=system/linkerconfig
PARCHE=0001-Permit-vendor-native-bridge-in-system-namespace.patch

git clone --depth 1 -b android-16.0.0_r4 https://android.googlesource.com/platform/$PROYECTO ~/adaptar
cd ~/adaptar

# Aplica lo que encaja y deja el resto en archivos .rej
git apply --reject "$REPO/android/patches/$PROYECTO/$PARCHE"
find . -name '*.rej'
```

La dirección de `device/google/cuttlefish` no lleva `platform/`.

1. **Abre cada `.rej`** y pasa su cambio a mano al archivo. En el ejemplo, Android 16 reescribió la función
   con una lista de rutas, y el bloque nuevo va después del bucle que la recorre.
2. **Guarda el parche nuevo** con el mismo nombre:

   ```sh
   find . -name '*.rej' -delete
   git add -A
   mkdir -p "$REPO/android/patches-16/$PROYECTO"
   git diff --cached --binary > "$REPO/android/patches-16/$PROYECTO/$PARCHE"
   ```

3. **Comprueba el resultado** con `-Step Check`: debe haber un parche menos en la lista.

Para el siguiente parche del mismo proyecto, ejecuta antes `git commit -m anterior`. Así el parche nuevo
solo contiene su propio cambio. Si entre los dos hay otros que sí encajan, aplícalos y confírmalos también,
en orden.

### Cómo se combinan las carpetas

| En `android/patches-16/<proyecto>/` | Efecto |
|---|---|
| un parche con el mismo nombre que en `android/patches` | lo sustituye |
| un archivo vacío con el mismo nombre | ese parche no se aplica |
| un nombre nuevo | se añade, en orden alfabético |

`android/patches` no cambia, así que Android 15 se sigue compilando igual. Omite un parche solo si
Android 16 ya incluye ese cambio o si aceptas perder esa función.

## Probar la imagen

> [!CAUTION]
> **No la pruebes sobre un Android con datos que te importen.** Cuando Android 16 abre los datos de
> Android 15 los convierte, y después Android 15 ya no puede usarlos. Usa otro PC o datos nuevos, y haz
> antes una copia de seguridad.

En PowerShell 7 como administrador. Necesita `adb` y el modo de desarrollador de WSA activado:

```powershell
$wsa = 'C:\Program Files\WSA\WSA-Rust.exe'
& $wsa backup D:\copias

.\scripts\android\deploy-test.ps1 -ImagesDir .\bin\android16 -Kernel .\bin\android16\kernel `
    -WsaDir 'C:\Program Files\WSA' -FreshData
```

`deploy-test.ps1` detiene WSA, guarda los discos que sustituye en `C:\backup\wsa-deploy` y arranca con datos
nuevos. Los datos anteriores quedan renombrados, sin borrar.

Con una imagen propia **no funcionarán Bluetooth, Windows Hello, root, SIM ni SMS**: el programa solo da esas
funciones a una versión oficial firmada y sin cambios. Es normal, no un fallo de la imagen.

### Volver a Android 15

No uses `install` para esto: solo compara su registro de versiones, no el contenido de los discos, así que
diría que Android ya está al día. Devuelve los discos que guardó `deploy-test.ps1`, cambiando `<fecha>` por
el nombre de la carpeta:

```powershell
$wsa = 'C:\Program Files\WSA\WSA-Rust.exe'
$copia = 'C:\backup\wsa-deploy\<fecha>'

& $wsa stop
Copy-Item "$copia\system.vhdx", "$copia\system_ext.vhdx", "$copia\product.vhdx" 'C:\Program Files\WSA'
Copy-Item "$copia\kernel" 'C:\Program Files\WSA\Tools'
& $wsa restore D:\copias\<carpeta de la copia> --yes
```

`status` debe mostrar después `official release, unchanged`.

## Problemas frecuentes

| Mensaje | Qué hacer |
|---|---|
| `WSL has no distribution named Ubuntu` | `wsl --list` muestra las que hay; usa `-Distro` |
| `missing: ...` | instala lo que indica, en Linux |
| `too little: at least 16 GB...` | [memoria de WSL](#memoria-de-wsl) |
| `Sync needs about 160 GB...` | libera espacio o [mueve la distribución](#disco) |
| `... answered 429` o `the download did not finish` | el servidor de Google está limitando las descargas. Espera y repite el paso; prueba con `-Jobs 2` |
| `port the patches above to android/patches-16 first` | [adapta](#adaptar-un-parche) los parches de la lista |
| `... is not the integration layer: it has no wsa-vendor.mk` | `-VendorWsa` no apunta a la carpeta correcta |
| La compilación termina con `Killed` | falta memoria: sube `memory` o `swap` |

## Recuperar el espacio

El código y la compilación están en `~/wsa-android16`. Para borrarlos, en WSL:

```sh
rm -rf ~/wsa-android16
```

WSL no devuelve ese espacio a Windows por sí solo: el disco virtual conserva su tamaño hasta que se
compacta.
