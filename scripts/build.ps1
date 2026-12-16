# WSA-Next © 2026 Marek Wesołowski - wesmar
#Requires -Version 7.0
<#
.SYNOPSIS
    Builds WSA-Rust.exe (GUI, command line and background host in one executable) with cargo, for x64
    (bin\) or for Windows on ARM with -Platform ARM64 (bin\arm64\).

.DESCRIPTION
    cargo alone builds a working executable: .cargo\config.toml holds the hardening (static CRT,
    Control Flow Guard, CET on x64, /Brepro). This script adds what a release needs:

      * --locked: exactly the crates of Cargo.lock;
      * reproducible output without this PC's paths: the paths of the repository, of cargo's
        registry, of the target folder and of the Rust library sources are remapped (release builds;
        a debug build keeps them, so that a debugger finds the sources);
      * WSA-Rust.exe and language\*.lng side by side in bin\, as the Setup packages them;
      * a check of the result: hardening flags in the executable, no CRT DLLs, no local paths;
      * build-receipt.json (build-receipt_debug.json): toolchain, hashes of every input and of every output. The build is thrown
        away when a source changes while it runs.

    The toolchain is the one of rust-toolchain.toml (rustup), with the MSVC linker it finds.
    CARGO_TARGET_DIR is respected; by default cargo works in target\.

.PARAMETER Configuration
    Release (default) -> WSA-Rust.exe; Debug -> WSA-Rust_debug.exe with its WSA_Rust.pdb.

.PARAMETER Platform
    x64 (default) or ARM64.

.PARAMETER TestPublisher
    A test build: WSA-Rust.exe also takes the project's test certificate (certs\) for the publisher's, so
    that it runs whole once signed with scripts\sign-test.ps1. Never for other people.

.PARAMETER Rebuild
    Compiles everything again, instead of what changed.

.PARAMETER Clean
    Removes cargo's output for the platform and what this script and build_msi.ps1 put in bin\.
#>
[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [ValidateSet('x64', 'ARM64')][string]$Platform = 'x64',
    [switch]$TestPublisher,
    [switch]$Rebuild,
    [switch]$Clean
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
$arm64 = $Platform -eq 'ARM64'
$target = if ($arm64) { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$release = $Configuration -eq 'Release'
$bin = if ($arm64) { Join-Path $root 'bin\arm64' } else { Join-Path $root 'bin' }
$targetDir = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $root) } else { Join-Path $root 'target' }
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $HOME '.rustup' }

$cargo = Join-Path $cargoHome 'bin\cargo.exe'
if (-not (Test-Path -LiteralPath $cargo)) { $cargo = (Get-Command cargo.exe -ErrorAction SilentlyContinue).Source }
if (-not $cargo) { throw 'cargo was not found: install Rust with rustup (docs\instalar-rust.md).' }
$rustc = Join-Path (Split-Path $cargo) 'rustc.exe'

function Invoke-Native([string]$what, [scriptblock]$command) {
    & $command
    if ($LASTEXITCODE) { throw "$what failed ($LASTEXITCODE)." }
}

# --- Inputs ---------------------------------------------------------------------------------------
# The crates of this workspace that WSA-Rust.exe is built from (other crates may change freely).
function Get-InputFolders {
    # --locked refuses a Cargo.lock older than the Cargo.toml files: say what to do about it.
    & $cargo metadata --locked --format-version 1 --filter-platform $target 2>&1 | Out-Null
    if ($LASTEXITCODE) {
        & $cargo metadata --locked --format-version 1 --filter-platform $target | Out-Null  # shows cargo's own error
        throw 'cargo refused the workspace (above). If Cargo.lock is out of date - a Cargo.toml changed - run "cargo metadata --offline --format-version 1 > $null", look at what changed in Cargo.lock, and build again.'
    }
    $metadata = Invoke-Native 'cargo metadata' { & $cargo metadata --locked --format-version 1 --filter-platform $target } | ConvertFrom-Json
    $packages = @{}; foreach ($p in $metadata.packages) { $packages[$p.id] = $p }
    $nodes = @{}; foreach ($n in $metadata.resolve.nodes) { $nodes[$n.id] = $n }
    $queue = [Collections.Generic.Queue[string]]::new()
    $queue.Enqueue(($metadata.packages | Where-Object { $_.name -eq 'wsa-platform' -and -not $_.source }).id)
    $seen = [Collections.Generic.HashSet[string]]::new()
    while ($queue.Count) {
        $id = $queue.Dequeue()
        if (-not $seen.Add($id)) { continue }
        if (-not $packages[$id].source) { Split-Path $packages[$id].manifest_path }  # a crate of this repository
        foreach ($d in $nodes[$id].deps) { if ($d.dep_kinds | Where-Object { $_.kind -ne 'dev' }) { $queue.Enqueue($d.pkg) } }
    }
}
function Get-Inputs([string[]]$folders) {
    $paths = @(Get-ChildItem -LiteralPath $folders -Recurse -File | Select-Object -ExpandProperty FullName)
    $paths += 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.cargo\config.toml' | ForEach-Object { Join-Path $root $_ }
    $paths += $PSCommandPath
    @($paths | Sort-Object -Unique | ForEach-Object {
        [pscustomobject]@{ path = [IO.Path]::GetRelativePath($root, $_); sha256 = (Get-FileHash -LiteralPath $_).Hash }
    })
}

# --- What the linker really made ------------------------------------------------------------------
# The security properties of a PE32+ file, read from its headers.
function Get-Hardening([string]$path) {
    $b = [IO.File]::ReadAllBytes($path)
    $u16 = { param($o) [int][BitConverter]::ToUInt16($b, $o) }
    $u32 = { param($o) [long][BitConverter]::ToUInt32($b, $o) }
    $pe = & $u32 0x3C
    $optional = $pe + 24
    if ((& $u16 $optional) -ne 0x20B) { throw "$path is not a 64-bit executable." }
    $sections = for ($i = 0; $i -lt (& $u16 ($pe + 6)); $i++) {
        $s = $optional + (& $u16 ($pe + 20)) + 40 * $i
        [pscustomobject]@{ Va = & $u32 ($s + 12); Size = & $u32 ($s + 16); Raw = & $u32 ($s + 20) }
    }
    $offset = { param($rva) $s = $sections | Where-Object { $rva -ge $_.Va -and $rva -lt $_.Va + $_.Size } | Select-Object -First 1; $rva - $s.Va + $s.Raw }
    $directory = { param($n) & $u32 ($optional + 112 + 8 * $n); & $u32 ($optional + 116 + 8 * $n) }
    $characteristics = & $u16 ($optional + 70)
    $config = & $offset ((& $directory 10)[0])
    $guardFlags = & $u32 ($config + 0x90)
    $debugRva, $debugSize = & $directory 6
    $cet = $false; $repro = $false
    for ($d = 0; $d -lt $debugSize; $d += 28) {
        $entry = (& $offset $debugRva) + $d
        switch (& $u32 ($entry + 12)) {
            16 { $repro = $true }                                           # IMAGE_DEBUG_TYPE_REPRO
            20 { $cet = [bool]((& $u32 (& $u32 ($entry + 24))) -band 1) }   # EX_DLLCHARACTERISTICS: CET_COMPAT
        }
    }
    $imports = for ($at = & $offset ((& $directory 1)[0]); & $u32 ($at + 12); $at += 20) {
        $name = & $offset (& $u32 ($at + 12))
        [Text.Encoding]::ASCII.GetString($b, $name, [Array]::IndexOf($b, [byte]0, [int]$name) - $name)
    }
    [pscustomobject][ordered]@{
        machine = '0x{0:X4}' -f (& $u16 ($pe + 4))
        linker = '{0}.{1}' -f $b[$optional + 2], $b[$optional + 3]
        aslr = ($characteristics -band 0x60) -eq 0x60                       # DYNAMIC_BASE, HIGH_ENTROPY_VA
        dep = [bool]($characteristics -band 0x100)
        controlFlowGuard = ($characteristics -band 0x4000) -and ($guardFlags -band 0x500) -eq 0x500  # instrumented, with its table
        cet = $cet
        reproducible = $repro
        systemDllsOnly = (& $u16 ($config + 0x4E)) -eq 0x800                # /DEPENDENTLOADFLAG
        staticCrt = -not ($imports -match '^(vcruntime|msvcp|ucrtbase|api-ms-win-crt)')
        imports = @($imports | Sort-Object)
    }
}
# Text of this PC in the executable: each path in UTF-8 and UTF-16, with either slash, any case.
function Find-LocalPath([string]$path, [string[]]$folders) {
    $latin = [Text.Encoding]::Latin1
    $content = $latin.GetString([IO.File]::ReadAllBytes($path))
    foreach ($folder in $folders | Sort-Object -Unique) {
        foreach ($text in $folder, $folder.Replace('\', '/')) {
            foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
                if ($content.Contains($latin.GetString($encoding.GetBytes($text)), [StringComparison]::OrdinalIgnoreCase)) { $folder }
            }
        }
    }
}

# --- Build ----------------------------------------------------------------------------------------
# RUSTFLAGS and its relatives replace the flags of .cargo\config.toml (the hardening), and
# CARGO_PROFILE_* the profiles of Cargo.toml: neither counts here.
$saved = @{}
foreach ($v in Get-ChildItem env: | Where-Object { $_.Name -match '^(RUSTFLAGS|CARGO_(ENCODED|BUILD|TARGET_.+)_RUSTFLAGS|CARGO_PROFILE_.+)$' }) {
    $saved[$v.Name] = $v.Value
    Write-Host "Ignored: the environment variable $($v.Name)." -ForegroundColor Yellow
    Remove-Item -LiteralPath "env:$($v.Name)"
}
Push-Location $root  # cargo and rustup read .cargo\config.toml and rust-toolchain.toml from here
try {
    $profiles = @(if ($Clean) { 'release', 'debug' } elseif ($release) { 'release' } else { 'debug' })
    if ($Clean -or $Rebuild) {
        # Not "cargo clean --profile": it ignores --target and empties target\release instead.
        $profiles | ForEach-Object { Join-Path $targetDir "$target\$_" } | Where-Object { Test-Path -LiteralPath $_ } |
            ForEach-Object { Remove-Item -LiteralPath $_ -Recurse -Force }
    }
    if ($Clean) {
        Remove-Item -Path (Join-Path $bin 'WSA-Rust*'), (Join-Path $bin 'WSA_Rust.pdb'), (Join-Path $bin 'build-receipt*.json') -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath (Join-Path $bin 'language') -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "Cleaned $target and the build output in $([IO.Path]::GetRelativePath($root, $bin))\." -ForegroundColor Green
        return
    }

    $rustcVersion = @(Invoke-Native 'rustc' { & $rustc -vV })
    $cargoVersion = Invoke-Native 'cargo' { & $cargo -V }
    Write-Host "$($rustcVersion[0])  |  $Configuration $Platform ($target)" -ForegroundColor Cyan

    $arguments = @('build', '--locked', '-p', 'wsa-platform', '--target', $target, '--target-dir', $targetDir)
    if ($TestPublisher) { $arguments += '--features', 'test-publisher' }
    $remap = [ordered]@{}
    if ($release) {
        # rustc uses the last prefix that fits, so the folders inside others come later. cargo adds
        # target.<triple>.rustflags from --config to those of .cargo\config.toml; RUSTFLAGS would
        # replace them.
        $sysroot = Invoke-Native 'rustc' { & $rustc --print sysroot }
        $commit = @($rustcVersion -match '^commit-hash: ')[0] -replace '^commit-hash: '
        $remap[$root] = '.'
        $remap[$targetDir] = '.\target'
        $remap[$cargoHome] = '.cargo'
        $remap[$sysroot] = '.rust'
        $remap[(Join-Path $sysroot 'lib\rustlib\src\rust')] = "/rustc/$commit"
        if (($remap.Keys -join '').Contains("'")) { throw "A folder of the build has an apostrophe in its name: $($remap.Keys -join ', ')." }
        $flags = $remap.GetEnumerator() | ForEach-Object { "'--remap-path-prefix=$($_.Key)=$($_.Value)'" }
        $arguments += '--release', '--config', "target.$target.rustflags=[$($flags -join ',')]"
    }

    $folders = @(Get-InputFolders) + (Join-Path $root 'resources')
    $inputs = Get-Inputs $folders
    Invoke-Native 'cargo build' { & $cargo @arguments }
    if ((ConvertTo-Json $inputs -Compress) -ne (ConvertTo-Json (Get-Inputs $folders) -Compress)) {
        throw 'Sources changed while compiling - build again.'
    }

    # cargo's own list of the files it read: each one of this repository must be among the inputs.
    $built = Join-Path $targetDir "$target\$(if ($release) { 'release' } else { 'debug' })"
    $known = [Collections.Generic.HashSet[string]]::new([string[]]$inputs.path, [StringComparer]::OrdinalIgnoreCase)
    $depInfo = (Get-Content -LiteralPath (Join-Path $built 'WSA-Rust.d') -TotalCount 1) -replace '^.*?\.exe: ', '' -split '(?<!\\) ' -replace '\\ ', ' '
    $unknown = @($depInfo | Where-Object { $_ } | ForEach-Object { [IO.Path]::GetFullPath($_, $root) } |
        Where-Object { $_.StartsWith("$root\", 'OrdinalIgnoreCase') -and -not $_.StartsWith("$targetDir\", 'OrdinalIgnoreCase') } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        ForEach-Object { [IO.Path]::GetRelativePath($root, $_) } | Where-Object { -not $known.Contains($_) })
    if ($unknown) { throw "Files in the build that the receipt would miss: $($unknown -join ', ')." }
}
finally {
    Pop-Location
    foreach ($v in $saved.GetEnumerator()) { Set-Item -LiteralPath "env:$($v.Key)" -Value $v.Value }
}

# --- Checks ---------------------------------------------------------------------------------------
$exe = Join-Path $built 'WSA-Rust.exe'
$hardening = Get-Hardening $exe
$wanted = 'aslr', 'dep', 'controlFlowGuard', 'reproducible', 'systemDllsOnly', 'staticCrt'
if (-not $arm64) { $wanted += 'cet' }
$missing = @($wanted | Where-Object { -not $hardening.$_ })
if ($hardening.machine -ne $(if ($arm64) { '0xAA64' } else { '0x8664' })) { $missing += "machine $Platform" }
if ($missing) { throw "$exe lacks: $($missing -join ', ')." }
if ($release) {
    $leaks = @(Find-LocalPath $exe ($root, $targetDir, $cargoHome, $rustupHome, $HOME))
    if ($leaks) { throw "$exe contains paths of this PC: $($leaks -join ', ')." }
}

# --- Result ---------------------------------------------------------------------------------------
$name = if ($release) { 'WSA-Rust.exe' } else { 'WSA-Rust_debug.exe' }
$receipt = if ($release) { 'build-receipt.json' } else { 'build-receipt_debug.json' }
$languageDir = Join-Path $bin 'language'
New-Item -ItemType Directory -Path $languageDir -Force | Out-Null
Copy-Item -LiteralPath $exe -Destination (Join-Path $bin $name) -Force
if (-not $release) { Copy-Item -LiteralPath (Join-Path $built 'WSA_Rust.pdb') -Destination $bin -Force }
Remove-Item -Path (Join-Path $languageDir '*.lng') -Force
Copy-Item -Path (Join-Path $root 'resources\language\*.lng') -Destination $languageDir

$outputs = @(Get-Item -LiteralPath (Join-Path $bin $name)) + @(Get-ChildItem -LiteralPath $languageDir -Filter *.lng)
$outputs = @($outputs | ForEach-Object {
    [pscustomobject]@{ path = [IO.Path]::GetRelativePath($bin, $_.FullName); length = $_.Length; sha256 = (Get-FileHash -LiteralPath $_.FullName).Hash }
})
[pscustomobject][ordered]@{
    testPublisher = [bool]$TestPublisher; configuration = $Configuration; platform = $Platform; target = $target; rustc = $rustcVersion; cargo = $cargoVersion
    remapped = @($remap.Values); hardening = $hardening; inputs = $inputs; outputs = $outputs
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $bin $receipt) -Encoding utf8
$outputs | Format-Table -AutoSize
Write-Host "Build succeeded ($Platform, $($wanted -join ', ')$(if ($release) { ', no local paths' })). Receipt: $([IO.Path]::GetRelativePath($root, $bin))\$receipt" -ForegroundColor Green
if ($TestPublisher) { Write-Host "TEST BUILD: it trusts the test certificate. Sign it with .\scripts\sign-test.ps1 -File $([IO.Path]::GetRelativePath($root, (Join-Path $bin $name))); do not distribute it." -ForegroundColor Yellow }
