# WSA-Next © 2026 Marek Wesołowski - wesmar
#Requires -Version 7.0
<#
.SYNOPSIS
    Signs a test build (an .exe, the .msi or a .cat) with the project's test certificate.

.DESCRIPTION
    The key is %USERPROFILE%\.wsa-firma\leaf.pfx and its password leaf.pass.dpapi, which only the Windows
    user who made them can read (docs\firma-codigo.md, section 4). Nothing is added to the certificate
    stores and the password is never shown or put on a command line. Windows does not trust the
    test root, so the signature reads as UnknownError; WSA-Rust.exe accepts it only when it was built
    with build.ps1 -TestPublisher. Never sign a release with it.

.EXAMPLE
    .\scripts\build.ps1 -TestPublisher
    .\scripts\sign-test.ps1 -File bin\WSA-Rust.exe
    .\scripts\build_msi.ps1 -AllowUnsigned -SignScript .\scripts\sign-test.ps1
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$File)
$ErrorActionPreference = 'Stop'

$keys = Join-Path $HOME '.wsa-firma'
$password = Get-Content -LiteralPath (Join-Path $keys 'leaf.pass.dpapi') -Raw | ForEach-Object Trim | ConvertTo-SecureString
$certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new((Join-Path $keys 'leaf.pfx'), $password)
try {
    # The root goes into the signature: WSA-Rust.exe recognizes it there by its key.
    $result = Set-AuthenticodeSignature -LiteralPath $File -Certificate $certificate -HashAlgorithm SHA256 -IncludeChain All
    if ($result.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) { throw "$File was not signed: $($result.StatusMessage)" }
    Write-Host "$File signed with the test certificate ($($result.Status))." -ForegroundColor Green
}
finally { $certificate.Dispose() }
