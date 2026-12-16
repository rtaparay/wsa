# Certificados de prueba (solo para desarrollo)

Partes **públicas** de la cadena de prueba creada con OpenSSL el 2026-12-13 para ensayar la firma de
la versión Rust de WSA-Rust. Cómo se genera a mano, paso a paso:
[`docs/firma-codigo.md`](../docs/firma-codigo.md), sección 4.

| Archivo | Qué es | Thumbprint (SHA-1) | Caduca |
|---|---|---|---|
| `wsa-test-root-openssl.cer` (PEM: `openssl/wsa-test-root-openssl.crt`) | CA raíz de prueba `CN=WSA Rust Test Root CA (OpenSSL), O=Pruebas locales` (RSA 3072, `CA:TRUE`, `pathlen:0`, EKU **solo firma de código**) | `79B7985881225F1C76FDF6F20385D44DEEFBE301` | 2028-12-12 |
| `wsa-test-signing-openssl.cer` (PEM: `openssl/wsa-test-signing-openssl.crt`) | Certificado de firma de código emitido por esa raíz `CN=WSA Rust Test Signing (OpenSSL), O=Pruebas locales` | `40433051F750F065C9147BE5CCEC927A0334FEBC` | 2027-12-13 |
| `valores-wsa-rust-openssl.txt` | Valores de la política de firma de WSA-Rust para esta cadena (`PUBLISHER`, `ROOT_PREFIX`, `ROOT_KEYS`) | — | — |
| `openssl/root.cnf`, `openssl/leaf.cnf` | Configuración de OpenSSL (sujetos y extensiones) usada en los comandos manuales | — | — |

- **No hay claves privadas aquí, y no deben añadirse nunca.** El `.gitignore` de esta carpeta
  bloquea `.pfx`, `.p12`, `.pvk`, `.key`, `.pem`, `.snk`, `.dpapi`, `.srl` y `.csr`.
- Las claves privadas **se conservan**, también la de la raíz, para poder emitir más certificados
  de prueba. Están en `%USERPROFILE%\.wsa-firma\`, fuera del repositorio, en una carpeta con
  permisos solo para su usuario, y **cifradas con AES-256** con contraseñas distintas para la raíz
  y la firma.
- La raíz lleva `extendedKeyUsage = codeSigning`: aunque su clave se filtrara, Windows no aceptaría
  certificados de servidor web emitidos por ella.
- Windows no confía en estos certificados. Firmar con ellos sirve para probar el flujo y la política
  con valores de prueba, nunca para publicar.
- Solo las compilaciones hechas con `scripts/build.ps1 -TestPublisher` aceptan este certificado; se firman con
  `scripts/sign-test.ps1`.
- La cadena de prueba anterior, hecha con `New-SelfSignedCertificate`, se borró el 2026-12-13: su
  raíz ya no tenía clave privada.
