# Conseguir un certificado de firma de código

Guía para firmar la versión Rust de WSA-Next (repositorio `github.com/rtaparay/wsa`) con un
certificado **propio**, separado del proyecto original.

> **Regla:** la versión nueva se firma con la identidad de quien la publica. No se puede firmar
> con el nombre ni el certificado del autor original, ni presentarse como él.

## 1. Por qué hace falta

La política de firma del C++, portada tal cual a `crates/wsa-win/src/signature.rs`, da por
**oficial** un archivo (el ejecutable o el catálogo `manifest.cat` de una versión) solo si se
cumplen todas estas condiciones:

- La firma Authenticode es válida (WinVerifyTrust sin red: `WTD_REVOKE_NONE`, `WTD_CACHE_ONLY_URL_RETRIEVAL`).
- La cadena tiene más de un certificado.
- El nombre del certificado firmante es exactamente `PUBLISHER`, que hoy vale «Open Source Developer Marek Wesołowski».
- El nombre de la raíz empieza por `ROOT_PREFIX`, que hoy vale «Certum Trusted Network CA».
- El SHA-256 de la clave pública de la raíz (DER SubjectPublicKeyInfo) está en `ROOT_KEYS`, que hoy contiene las dos raíces de Certum.

Mientras esas constantes sean las del original, `WSA-Rust.exe` en Rust rechazará cualquier
versión que no firme él: las tuyas incluidas. Con tu propio certificado, cambias esas tres
constantes (sección 6) y firmas tus versiones (sección 5).

## 2. Requisitos comunes de cualquier certificado

- **Verificación de identidad.** La autoridad de certificación (CA) comprueba quién eres, como
  persona o como empresa, antes de emitirlo. Ten a mano los documentos que pida: documento de
  identidad y, según la CA, un justificante de domicilio o los datos de la empresa.
- **Clave privada en hardware.** Desde el 1 de junio de 2023, las normas del CA/Browser Forum
  exigen que la clave de los certificados de firma de código esté en un dispositivo seguro: token
  o tarjeta USB, o un HSM en la nube. No se entrega como un archivo `.pfx` normal, así que la
  firma se hace donde esté el token o a través del servicio en la nube de la CA.
- **Sello de tiempo.** Firma siempre con sello de tiempo (`/tr` en `signtool`). Así la firma
  sigue siendo válida cuando el certificado caduque.
- **Reputación en SmartScreen.** Un certificado nuevo no tiene reputación. Durante un tiempo,
  Windows puede mostrar el aviso de SmartScreen a quien descargue el MSI, hasta que haya
  suficientes descargas.

## 3. Opciones

| Opción | Coste aproximado | Para quién | Notas |
|---|---|---|---|
| **Certum Open Source Code Signing** | Bajo (decenas de € al año) | Desarrolladores individuales de código abierto | El mismo tipo que usa el proyecto original. La clave va en una tarjeta física o en el servicio en la nube SimplySign. El nombre del certificado sale como «Open Source Developer <tu nombre>» |
| **Certificado OV comercial** (Sectigo, SSL.com, DigiCert…) | Unos cientos de € al año | Personas o empresas | Token USB o HSM en la nube, según el proveedor |
| **Microsoft Trusted Signing** (Azure) | Cuota mensual baja | Personas o empresas que cumplan los requisitos de país y verificación | Firma en la nube, cómoda desde GitHub Actions. Revisa la disponibilidad para tu país |
| **SignPath Foundation** | Gratis para código abierto aceptado | Proyectos de código abierto | Firma desde CI. El proyecto tiene que solicitarlo y ser aceptado |
| **Certificado de prueba propio** | Gratis | Solo pruebas | Windows no confía en él. Ya hay uno creado (sección 4, `certs/`) |

Precios, requisitos y disponibilidad cambian: confírmalos en la web de cada proveedor antes de
comprar.

**Recomendación para empezar: Certum Open Source Code Signing.** Es barato, sirve para una
persona que publica código abierto y produce la misma estructura de cadena (raíz Certum Trusted
Network CA) que el código ya sabe validar. Solo cambian `PUBLISHER` y, si la raíz es otra,
`ROOT_KEYS`.

### Pasos generales (Certum u otro OV)

1. Comprar el certificado de firma de código. Para Certum, elegir la variante en la nube
   (SimplySign) o la de tarjeta con lector.
2. Completar la verificación de identidad que pida la CA.
3. Activar el certificado:
   - **En la nube:** instalar la aplicación de escritorio de la CA (en Certum, SimplySign
     Desktop) e iniciar sesión. El certificado aparece en el almacén de Windows mientras la
     sesión está abierta.
   - **Con tarjeta:** instalar el software de la tarjeta y conectarla.
4. Comprobar que Windows lo ve, en PowerShell:

   ```powershell
   Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert | Format-List Subject, Thumbprint, NotAfter
   ```

   Apunta el `Thumbprint`: se usa para elegir el certificado al firmar.

## 4. Certificado de prueba con OpenSSL (procedimiento manual)

Para ensayar el flujo sin comprar nada se usa una cadena de prueba generada a mano con **OpenSSL**:
una **CA raíz de prueba** que emite un **certificado de firma de código**. La cadena tiene así 2
certificados, igual que la política de WSA-Rust exige («más de un certificado»), y permite probar la
política completa con valores de prueba. Windows no confía en ella: **nunca se publica nada firmado
con ella**.

### 4.0 Cadena actual (creada el 2026-12-13)

| Certificado | Sujeto | Thumbprint (SHA-1) | Caduca |
|---|---|---|---|
| Raíz | `CN=WSA Rust Test Root CA (OpenSSL), O=Pruebas locales` | `79B7985881225F1C76FDF6F20385D44DEEFBE301` | 2028-12-12 |
| Firma de código | `CN=WSA Rust Test Signing (OpenSSL), O=Pruebas locales` | `40433051F750F065C9147BE5CCEC927A0334FEBC` | 2027-12-13 |

| Dónde | Archivo | Qué es |
|---|---|---|
| `certs/` | `wsa-test-root-openssl.cer`, `wsa-test-signing-openssl.cer` | Certificados públicos (DER) |
| `certs/openssl/` | `wsa-test-root-openssl.crt`, `wsa-test-signing-openssl.crt` | Los mismos en PEM |
| `certs/openssl/` | `root.cnf`, `leaf.cnf` | Configuración de OpenSSL (sujetos y extensiones) |
| `certs/` | `valores-wsa-rust-openssl.txt` | `PUBLISHER`, `ROOT_PREFIX`, `ROOT_KEYS` |
| `%USERPROFILE%\.wsa-firma\` | `root.key`, `leaf.key` | Claves privadas **cifradas con AES-256** (se conservan) |
| `%USERPROFILE%\.wsa-firma\` | `leaf.pfx` | Clave de firma + cadena, para `signtool /f` |
| `%USERPROFILE%\.wsa-firma\` | `root.crt`, `leaf.crt`, `root.srl` | Copias de los certificados y número de serie de la raíz |
| `%USERPROFILE%\.wsa-firma\` | `root.pass.dpapi`, `leaf.pass.dpapi` | Las contraseñas de esta cadena, cifradas con DPAPI (ver 4.9) |

Hubo antes una cadena de prueba hecha con `New-SelfSignedCertificate`. Se **borró** el
2026-12-13: su raíz se había quedado sin clave privada y ya no servía.

### 4.1 ¿Hace falta poner contraseña a las claves privadas?

**Sí, y más si se conserva la clave de la raíz.**

- Una clave de raíz sin contraseña permite a cualquiera que lea el archivo emitir certificados en
  los que tu Windows confiará, si confías en esa raíz (paso 4.7).
- `pathlen:0` solo impide crear CA intermedias, no emitir certificados finales de cualquier tipo.
- Una clave de firma sin contraseña permite firmar en tu nombre a quien la copie.

Protecciones de esta cadena:

1. **Claves cifradas con AES-256** (`-aes-256-cbc`), con una contraseña **distinta** para la raíz
   y para la firma.
2. **Raíz restringida a firma de código** (`extendedKeyUsage = codeSigning` en `root.cnf`).
   Windows intersecta los EKU de la cadena: aunque `root.key` se filtrara, los certificados de
   servidor web emitidos con ella no serían válidos.
3. **Claves fuera del repositorio**, en `%USERPROFILE%\.wsa-firma\`, carpeta sin permisos heredados
   y solo para tu usuario. En `certs/` van únicamente las partes públicas, y su `.gitignore`
   bloquea `.key`, `.pem`, `.pfx`, `.p12`, `.dpapi`, `.srl` y `.csr`.
4. **Contraseñas fuera de los archivos de comandos**: OpenSSL las pide por teclado. Guárdalas en un
   gestor de contraseñas, porque sin ellas las claves no sirven.

### 4.2 Preparar (PowerShell 7, sin administrador)

OpenSSL viene con Git para Windows. En la consola de PowerShell:

```powershell
Set-Alias openssl 'C:\Program Files\Git\mingw64\bin\openssl.exe'
openssl version                                   # OpenSSL 3.5.6 en la máquina de referencia

$repo = 'C:\proyectos\proyecto_subsystem_rust\wsa-rust'
$keys = "$env:USERPROFILE\.wsa-firma"

# Carpeta de las claves: sin permisos heredados, acceso solo para el usuario actual
New-Item -ItemType Directory -Force $keys | Out-Null
icacls $keys /inheritance:r /grant:r "${env:USERNAME}:(OI)(CI)F"
Set-Location $keys
```

Ejecuta los comandos en **PowerShell** (o `cmd`). En Git Bash (mintty), OpenSSL a veces no muestra
la petición de contraseña; si te pasa, antepón `winpty` a cada comando.

### 4.3 Configuración (`certs/openssl/root.cnf` y `leaf.cnf`)

Ya están en el repositorio. Su contenido esencial:

```ini
# root.cnf
[req]
distinguished_name = dn
prompt             = no
x509_extensions    = v3_root
[dn]
CN = WSA Rust Test Root CA (OpenSSL)
O  = Pruebas locales
[v3_root]
basicConstraints     = critical, CA:TRUE, pathlen:0
keyUsage             = critical, keyCertSign, cRLSign, digitalSignature
extendedKeyUsage     = codeSigning
subjectKeyIdentifier = hash
```

```ini
# leaf.cnf
[req]
distinguished_name = dn
prompt             = no
[dn]
CN = WSA Rust Test Signing (OpenSSL)
O  = Pruebas locales
[v3_leaf]
basicConstraints       = critical, CA:FALSE
keyUsage               = critical, digitalSignature
extendedKeyUsage       = codeSigning
subjectKeyIdentifier   = hash
authorityKeyIdentifier = keyid
```

### 4.4 Generar la raíz

```powershell
# 1. Clave privada de la raíz, cifrada. Pide la contraseña de la RAÍZ dos veces.
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -aes-256-cbc -out root.key

# 2. Certificado autofirmado de la raíz, válido 2 años. Pide la contraseña de la raíz.
openssl req -x509 -new -key root.key -sha256 -days 730 -config "$repo\certs\openssl\root.cnf" -out root.crt
```

### 4.5 Generar el certificado de firma de código

```powershell
# 3. Clave privada de firma, cifrada. Pide una contraseña DISTINTA (la de FIRMA) dos veces.
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -aes-256-cbc -out leaf.key

# 4. Solicitud de certificado (CSR). Pide la contraseña de firma.
openssl req -new -key leaf.key -config "$repo\certs\openssl\leaf.cnf" -out leaf.csr

# 5. La raíz emite el certificado de firma, válido 1 año. Pide la contraseña de la RAÍZ.
openssl x509 -req -in leaf.csr -CA root.crt -CAkey root.key -CAcreateserial -CAserial root.srl `
  -days 365 -sha256 -extfile "$repo\certs\openssl\leaf.cnf" -extensions v3_leaf -out leaf.crt

# 6. La CSR ya no hace falta
Remove-Item leaf.csr

# 7. PFX para signtool (clave de firma + cadena), cifrado con AES-256.
#    Pide la contraseña de firma (para leer leaf.key) y la del PFX dos veces (puede ser la misma).
openssl pkcs12 -export -inkey leaf.key -in leaf.crt -certfile root.crt `
  -name 'WSA Rust Test Signing (OpenSSL)' -keypbe AES-256-CBC -certpbe AES-256-CBC -macalg SHA256 -out leaf.pfx
```

### 4.6 Copiar las partes públicas al repositorio y verificar

```powershell
# 8. Certificados públicos: PEM en certs\openssl\, DER (.cer) en certs\
Copy-Item root.crt "$repo\certs\openssl\wsa-test-root-openssl.crt"
Copy-Item leaf.crt "$repo\certs\openssl\wsa-test-signing-openssl.crt"
openssl x509 -in root.crt -outform der -out "$repo\certs\wsa-test-root-openssl.cer"
openssl x509 -in leaf.crt -outform der -out "$repo\certs\wsa-test-signing-openssl.cer"

# 9. Verificaciones
openssl verify -CAfile root.crt leaf.crt                                  # leaf.crt: OK
openssl x509 -in root.crt -noout -subject -enddate -ext basicConstraints,keyUsage,extendedKeyUsage
Get-Content root.key -TotalCount 1      # -----BEGIN ENCRYPTED PRIVATE KEY-----
Get-Content leaf.key -TotalCount 1      # -----BEGIN ENCRYPTED PRIVATE KEY-----
icacls $keys                            # solo <equipo>\<usuario>:(OI)(CI)(F)

# 10. Valores para crates/wsa-win/src/signature.rs (sección 7)
openssl x509 -in leaf.crt -noout -subject -nameopt multiline   # commonName → PUBLISHER
openssl x509 -in root.crt -noout -subject -nameopt multiline   # commonName → ROOT_PREFIX
openssl x509 -in root.crt -noout -pubkey | openssl pkey -pubin -outform der | openssl dgst -sha256   # ROOT_KEYS
```

`PUBLISHER` es el nombre simple que muestra Windows, que para estos certificados es el `CN`. La
huella de `ROOT_KEYS` que da OpenSSL (SHA-256 del SubjectPublicKeyInfo en DER) se comprobó idéntica
a la que calcula .NET (`PublicKey.ExportSubjectPublicKeyInfo()`).

Resultado de la cadena actual, en `certs/valores-wsa-rust-openssl.txt`:

```text
PUBLISHER   : WSA Rust Test Signing (OpenSSL)
ROOT_PREFIX : WSA Rust Test Root CA (OpenSSL)
ROOT_KEYS   : 7d1cd97d27cef6aafda4f42cf01b0128b2dfe971231d36c2f7d9e5ffdc8f883d
```

### 4.7 Confiar en la raíz de prueba (opcional)

Mientras Windows no confíe en la raíz, las firmas se aplican pero se verifican como no válidas
(`Get-AuthenticodeSignature` → `UnknownError`). Para ensayar también la verificación, añade la raíz
a las raíces de confianza **de tu usuario**. Windows pide confirmación con una advertencia de
seguridad, que debes responder tú:

```powershell
certutil -user -addstore Root "$repo\certs\wsa-test-root-openssl.cer"
```

También puedes hacer doble clic en el `.cer` › **Instalar certificado** › **Usuario actual** ›
**Colocar todos los certificados en el siguiente almacén** › **Entidades de certificación raíz de
confianza**.

### 4.8 Firmar con el certificado de prueba

```powershell
$signtool = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe'

# Con el PFX (pide la contraseña con /p; pásala tú, no la dejes escrita en un script)
& $signtool sign /fd SHA256 /f "$keys\leaf.pfx" /p '<contraseña del PFX>' WSA-Rust.exe

# O importando el PFX una vez al almacén (pide la contraseña) y firmando por thumbprint:
Import-PfxCertificate -FilePath "$keys\leaf.pfx" -CertStoreLocation Cert:\CurrentUser\My `
  -Password (Read-Host -AsSecureString 'Contraseña del PFX')
& $signtool sign /fd SHA256 /sha1 40433051F750F065C9147BE5CCEC927A0334FEBC WSA-Rust.exe

# Catálogo del manifiesto (versión 2.0 = SHA-256, obligatorio; ver sección 5)
New-FileCatalog -Path manifest.json -CatalogFilePath manifest.cat -CatalogVersion 2.0
& $signtool sign /fd SHA256 /f "$keys\leaf.pfx" /p '<contraseña del PFX>' manifest.cat

Get-AuthenticodeSignature WSA-Rust.exe, manifest.cat | Format-Table Path, Status, SignerCertificate
```

Comprobado el 2026-12-13: `signtool` → «Successfully signed» con `leaf.pfx` sobre una copia del
`WSA-Rust.exe` de Rust (Release x64). Estado `UnknownError` porque la raíz aún no es de confianza
(paso 4.7).

#### Compilación de pruebas de WSA-Rust (decidido el 2026-12-15)

Mientras no haya un certificado comprado, WSA-Rust se prueba completo así, sin confiar en la raíz en
Windows y sin escribir la contraseña:

```powershell
pwsh .\scripts\build.ps1 -TestPublisher                                              # 1. acepta el certificado de prueba
pwsh .\scripts\sign-test.ps1 -File bin\WSA-Rust.exe                        # 2. lo firma con leaf.pfx
pwsh .\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1    # 3. MSI y ZIP firmados
bin\WSA-Rust.exe status                                                      # «test build (test certificate)»
```

- `-TestPublisher` activa la opción `test-publisher` de `wsa-win`, **apagada por defecto**. Acepta una
  firma solo si está intacta, es de «WSA Rust Test Signing (OpenSSL)» y su raíz tiene la huella de clave
  fijada en `signature.rs`. La firma del editor original también se sigue aceptando.
- `scripts\sign-test.ps1` lee la contraseña de `leaf.pass.dpapi` y no cambia los almacenes de certificados.
  Windows muestra `UnknownError` («raíz no confiable»): es lo esperado.
- Comprobado el 2026-12-15: la compilación de pruebas firmada se acepta; la misma sin firmar o modificada
  en un byte, no; y una compilación normal firmada con el certificado de prueba, tampoco.
- **No la repartas**: quien tuviera `leaf.key` o `root.key` podría firmar programas que esa copia
  aceptaría. `scripts\build_msi.ps1` se niega a empaquetarla sin `-AllowUnsigned`.

`signtool` dejó el 2026-12-13 una copia de la raíz en los certificados **intermedios** del usuario. No da
confianza a nada; se quita con
`certutil -user -delstore CA 79B7985881225F1C76FDF6F20385D44DEEFBE301`.

### 4.9 Emitir otro certificado de prueba con la raíz conservada

```powershell
Set-Location $keys
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -aes-256-cbc -out otro.key
openssl req -new -key otro.key -subj '/CN=Otro certificado de prueba/O=Pruebas locales' -out otro.csr
openssl x509 -req -in otro.csr -CA root.crt -CAkey root.key -CAserial root.srl `
  -days 365 -sha256 -extfile "$repo\certs\openssl\leaf.cnf" -extensions v3_leaf -out otro.crt
Remove-Item otro.csr
```

**Contraseñas de la cadena actual.** Las claves del 2026-12-13 se generaron con contraseñas
aleatorias, sin mostrarlas, y cada una se guardó cifrada con DPAPI (`root.pass.dpapi`,
`leaf.pass.dpapi`). Solo tu usuario de Windows, en esta máquina, puede leerlas:

```powershell
function Unprotect-WsaPass([string]$Name) {
    [System.Net.NetworkCredential]::new('', (Get-Content "$env:USERPROFILE\.wsa-firma\$Name.pass.dpapi" | ConvertTo-SecureString)).Password
}
Unprotect-WsaPass root     # contraseña de root.key
Unprotect-WsaPass leaf     # contraseña de leaf.key y de leaf.pfx
```

Cópialas a un gestor de contraseñas: si reinstalas Windows o cambias de usuario, los `.dpapi` dejan
de servir. Si prefieres contraseñas propias, regenera la cadena con los pasos 4.2 a 4.6, después de
borrar la actual (4.10).

### 4.10 Borrar la cadena de prueba

```powershell
Remove-Item -Recurse -Force "$env:USERPROFILE\.wsa-firma"                     # claves, pfx y contraseñas
certutil -user -delstore Root 79B7985881225F1C76FDF6F20385D44DEEFBE301        # si se confió en la raíz (4.7)
Get-ChildItem Cert:\CurrentUser\My | Where-Object Thumbprint -eq 40433051F750F065C9147BE5CCEC927A0334FEBC | Remove-Item -DeleteKey   # si se importó el PFX
```

Y los archivos públicos de `certs/` si ya no se quieren.

## 5. Qué firmar en cada versión, y cómo

`signtool` viene con el Windows SDK (paso 1.3 de `instalar-rust.md`):
`C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe`.

```powershell
$signtool = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe'
$thumb    = '<THUMBPRINT de tu certificado>'
$ts       = 'http://time.certum.pl'   # el servidor de sellado de tiempo de tu CA

# 1. El ejecutable
& $signtool sign /fd SHA256 /sha1 $thumb /tr $ts /td SHA256 bin\WSA-Rust.exe

# 2. El instalador
& $signtool sign /fd SHA256 /sha1 $thumb /tr $ts /td SHA256 bin\WSA-Rust.msi

# 3. El catálogo del manifiesto de la versión: lo que hace que WSA-Rust acepte la versión
New-FileCatalog -Path release\manifest.json -CatalogFilePath release\manifest.cat -CatalogVersion 2.0
& $signtool sign /fd SHA256 /sha1 $thumb /tr $ts /td SHA256 release\manifest.cat

# Verificación
& $signtool verify /pa /v bin\WSA-Rust.exe
Get-AuthenticodeSignature release\manifest.cat | Format-List Status, SignerCertificate
```

- **`-CatalogVersion 2.0` es obligatorio.** La versión 2.0 usa SHA-256, y `wsa-win`
  (`member_vouches`, port de `VouchesFile`) exige que el miembro del catálogo tenga el OID SHA-256
  (`2.16.840.1.101.3.4.2.1`) y que su digest sea el SHA-256 del `manifest.json`. Un catálogo 1.0
  (SHA-1) no lo acepta.
- **Firma el catálogo después de terminar el manifiesto.** Cualquier cambio posterior en
  `manifest.json` invalida la versión.
- Con firma en la nube (Trusted Signing, SignPath), los pasos 1–3 se hacen con su herramienta o su
  acción de CI en vez de `signtool /sha1`. El resultado es el mismo.

## 6. Sacar los valores que necesita el código

Con cualquier archivo firmado con tu certificado real (por ejemplo el `manifest.cat` de la sección
5), este script de PowerShell 7 muestra los tres valores que hay que poner en
`crates/wsa-win/src/signature.rs`:

```powershell
# firma-valores.ps1: uso  pwsh -File firma-valores.ps1 -Path <archivo firmado>
param([Parameter(Mandatory)][string]$Path)
$sig = Get-AuthenticodeSignature -LiteralPath $Path
if (-not $sig.SignerCertificate) { throw "$Path no tiene firma Authenticode." }
$chain = [System.Security.Cryptography.X509Certificates.X509Chain]::new()
$chain.ChainPolicy.RevocationMode = 'NoCheck'
[void]$chain.Build($sig.SignerCertificate)
$leaf = $chain.ChainElements[0].Certificate
$root = $chain.ChainElements[$chain.ChainElements.Count - 1].Certificate
$spki = $root.PublicKey.ExportSubjectPublicKeyInfo()
$hash = [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($spki)).ToLowerInvariant()
"Estado de la firma : $($sig.Status)"
"Certificados       : $($chain.ChainElements.Count)"
"PUBLISHER          : $($leaf.GetNameInfo('SimpleName', $false))"
"Raiz (nombre)      : $($root.GetNameInfo('SimpleName', $false))"
"ROOT_KEYS (SHA-256): $hash"
```

**Comprobado** con el `manifest.cat` oficial de `wesmar/wsa-next` (versión `components`): devuelve
`Valid`, 3 certificados, la raíz «Certum Trusted Network CA 2» y la huella
`6b3b57e9…7f3b2b52`, idéntica a la primera entrada de `ROOT_KEYS`.

**Ojo con los caracteres especiales:** la consola puede mostrar mal letras como «ł» (salió
«Wesolowski»). Para copiar `PUBLISHER` sin errores, guarda la salida en un archivo UTF-8:

```powershell
pwsh -File firma-valores.ps1 -Path release\manifest.cat | Out-File -Encoding utf8 valores.txt
```

## 7. Cambios en el código Rust

En `crates/wsa-win/src/signature.rs`:

```rust
pub const PUBLISHER: &str = "<nombre del certificado, tal cual sale en PUBLISHER>";
pub const ROOT_PREFIX: &str = "<inicio común del nombre de la raíz>";
pub const ROOT_KEYS: [&str; N] = ["<huella SHA-256 de la raíz>", /* … */];
```

- Si la raíz admite una cadena cruzada (como Certum, que puede terminar en «Certum Trusted Network
  CA 2» o en su predecesora «Certum Trusted Network CA»), incluye la huella de cada raíz posible.
  Firma en dos máquinas distintas, o revisa la cadena en las dos rutas, para obtenerlas.
- **Decidir si se aceptan también las versiones del proyecto original.** Si no, quita sus valores.
  Si sí, la política tendría que admitir una lista de editores (hoy admite uno).
- **Tests:** `official_release_vouches` (ignorado) pasará a necesitar una versión firmada por ti
  (`WSA_NEXT_RELEASE_DIR=<carpeta con manifest.json y manifest.cat>`). Con la versión de
  `wesmar/wsa-next` debe fallar: es lo correcto. Los tests de política pura (`decide`,
  `is_publisher`) usan las constantes, así que se adaptan solos.

## 8. Identidad de la app (decidida el 2026-12-13)

Decisión (2026-12-13): **WSA-Rust es un producto separado** que convive con el WSA-Next oficial.

| Qué | WSA-Next oficial (C++, `legacy/`) | WSA-Rust |
|---|---|---|
| Nombre y ejecutable | WSA-Next, `WSA-Next.exe` | **WSA-Rust**, **`WSA-Rust.exe`** |
| Clave de ajustes | `HKCU\Software\KVC\WSA-Next` | **`HKCU\Software\KVC\WSA`** (`wsa_win::settings::REG_KEY`) |
| Caché de digests del equipo | `HKLM\Software\KVC\WSA-Next\Digests` | **`HKLM\Software\KVC\WSA\Digests`** |
| Carpeta de instalación | `C:\Program Files\WSA-Next` | **`C:\Program Files\WSA`** |
| Repositorio de versiones | `wesmar/wsa-next` | **`rtaparay/wsa`** |
| UpgradeCode del MSI | `{8F4A9E21-6C3D-4B7A-9E12-5D8A1C3F4E90}` | **Hecho (2026-12-15):** `{82096204-73F1-44AB-958E-4123E79C42F5}` (`scripts\build_msi.ps1` y `wsa_core::config::SETUP_UPGRADE_CODE`). No debe cambiar nunca más |

**Editor (decidido el 2026-12-15): «WSA-Rust».** Es el `CompanyName` de `resources/app.rc`, de donde el MSI
toma el fabricante. El aviso de copyright del autor original se mantiene.

Además, los archivos Rust nuevos llevan la cabecera `© 2026 Marek Wesołowski`, por la convención
del repositorio. La licencia MIT exige conservar el aviso de copyright original en el proyecto,
pero el código nuevo de tu versión puede llevar tu propio aviso.

## 9. Lista de comprobación

- [ ] Elegir proveedor y comprar el certificado (sección 3).
- [ ] Completar la verificación de identidad y activar el certificado.
- [x] Crear la cadena de prueba con OpenSSL, claves cifradas y conservadas (sección 4, 2026-12-13).
- [ ] (Opcional) Confiar en la raíz de prueba y ensayar la verificación (secciones 4.7 y 4.8).
- [ ] Firmar un archivo y sacar `PUBLISHER`, `ROOT_PREFIX` y `ROOT_KEYS` (sección 6).
- [ ] Cambiar las constantes en `signature.rs` y decidir si se acepta el original (sección 7).
- [ ] Decidir la identidad de la app: sustituir o convivir (sección 8).
- [ ] Publicar en `rtaparay/wsa` la versión `components` con `manifest.json` y `manifest.cat` firmado.
- [ ] Ejecutar `official_release_vouches` con esa versión.
