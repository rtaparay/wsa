# Documentación de la migración de WSA-Next a Rust

Esta carpeta documenta la migración de WSA-Next (C++) a WSA-Rust. El estado real de cada parte está en
la sección 0 de [plan-migracion-rust.md](plan-migracion-rust.md). El código C++ sigue
siendo la referencia de comportamiento: está en `legacy/`, una carpeta local que no se sube al
repositorio (el original está en [wesmar/wsa-next](https://github.com/wesmar/wsa-next)).

| Documento | Contenido |
|---|---|
| [instalar-rust.md](instalar-rust.md) | Cómo instalar Rust (rustup, MSVC, targets y herramientas del proyecto) en Windows y Linux. **Empieza aquí** |
| [instalar-y-ejecutar.md](instalar-y-ejecutar.md) | **Instalar y ejecutar WSA-Rust**: pruebas en local con el certificado de prueba, y qué hace falta para producción |
| [plan-migracion-rust.md](plan-migracion-rust.md) | Estrategia, alcance, fases con criterios de salida, estimaciones, riesgos y decisiones pendientes |
| [arquitectura.md](arquitectura.md) | Arquitectura actual y arquitectura objetivo en Rust: workspace, crates, capas, puente FFI de transición, lado Android |
| [caracteristicas.md](caracteristicas.md) | Inventario de funciones de WSA-Next y cómo se traslada cada una: módulo actual, crate destino, APIs de Windows, fase |
| [historias-de-usuario.md](historias-de-usuario.md) | Historias de usuario por épica, con criterios de aceptación |
| [compilacion.md](compilacion.md) | Cómo compilar en Windows, Linux y macOS (nativo, cruzado y pruebas), durante la transición y al final |
| [android-16.md](android-16.md) | Crear una imagen de Android 16 (experimental): requisitos, pasos del script, parches que faltan y cómo adaptarlos |
| [firma-codigo.md](firma-codigo.md) | Conseguir un certificado de firma de código propio: opciones, ensayo con certificado de prueba, qué firmar (`signtool`, `New-FileCatalog -CatalogVersion 2.0`), cómo sacar los valores del editor para el código y la identidad de la app |

> **Actualización 2026-12-12:** la estrategia cambió a reescritura al lado del C++: el código C++
> está en `legacy/` y la raíz es el workspace Rust (crate de la app: `wsa-platform`; el ejecutable es `WSA-Rust.exe`). Ver la
> sección 0 de [plan-migracion-rust.md](plan-migracion-rust.md). El punto 3 de abajo describe la
> estrategia anterior.

## Resumen en cinco puntos

1. **Qué se migra.** El ejecutable de Windows `WSA-Next.exe`: unas 40 500 líneas de C++23 en
   `src/`, sin contar `third_party/`. De forma opcional, y en una fase posterior, los daemons y HAL
   propios de Android: unas 7 500 líneas en `android/device/wsa/wsa_x86_64/`.
2. **Qué no se migra.** Los parches de AOSP (`android/patches/`), los parches del kernel, la política
   SELinux, los makefiles de producto, los overlays, la app Java de registro y los parches gráficos
   (ANGLE y Mesa). Son cambios a proyectos ajenos y siguen en su lenguaje.
3. **Cómo.** Se migra de forma incremental, sin reescribir todo de golpe. Una biblioteca estática de
   Rust (`wsa-ffi`) se enlaza dentro del `WSA-Next.exe` actual y sustituye módulo a módulo,
   empezando por el código que analiza datos no confiables: manifiesto, descargas, APK y
   protocolos que llegan desde Android. En la última fase `main` pasa a Rust y desaparece
   `WSA-Next.vcxproj`. Cada fase termina con un ejecutable publicable.
4. **Diseño clave.** La lógica se separa de la E/S. Los protocolos, los parsers y las máquinas de
   estado son crates portables, compilables y probables en Windows, Linux y macOS. Solo una capa
   fina toca Win32 y WinRT. El crate `wsa-proto` define una sola vez los formatos que hoy están
   duplicados entre `src/<x>/Protocol.h` y `android/.../<x>/protocol.h`.
5. **Plataformas.** El producto final solo se ejecuta en Windows 11 (x64 y ARM64), porque depende
   de Hyper-V y de WSA 2407. Linux y macOS sirven como hosts de desarrollo: compilan y prueban los
   crates portables, y compilan el `.exe` en cruzado con `cargo-xwin`. La imagen Android y los
   daemons en Rust se compilan en Linux, con AOSP. Las versiones oficiales firmadas se compilan
   siempre en Windows.
