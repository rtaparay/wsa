# WSA-Next © 2026 Marek Wesołowski - wesmar
#Requires -Version 7.0

<#
.SYNOPSIS
    Builds Android 16 system images for WSA from AOSP, inside WSL2. Experimental.

.DESCRIPTION
    Without -Step it only shows the plan: nothing is downloaded, built or changed.

    The steps, in order, each one started by hand:

      Check    Windows, the Linux distribution and its tools, disk and memory; then compares the
               project's patches with Android 16, from the few source files they change (some MB).
      Kernel   Builds WSA-Rust's kernel and its modules, the same as for Android 15 (about 15 GB).
      Sync     Downloads the source of Android 16 (about 150 GB).
      Build    Compiles the images (about 100 GB more, many hours) and copies them to -Out as VHDX.

    Run a step again after a failure: Sync and Build go on from where they were.

    The patches were written for Android 15. The ones that do not fit Android 16 have to be ported
    to android\patches-16\<project>\<same name>.patch, which is used in place of the one in
    android\patches; an empty file leaves a patch out. Build does not start while one does not fit.

    vendor\wsa, the integration layer of the original project, is not in this repository. It has the
    system services, the SystemUI and the SELinux rules WSA needs: without it the virtual machine
    turns itself off and no app gets a window. Build therefore asks for -VendorWsa, ported to
    Android 16 too, or for -WithoutVendorWsa, which only shows whether the rest compiles.

    It never touches the installed WSA, the images of Android 15 or the files of the repository.
    The variant with Google's apps is not covered: fetch_gms.sh is for Android 15.

.PARAMETER Step
    Plan (default), Check, Kernel, Sync or Build.
.PARAMETER Tag
    The release of Android 16 in AOSP.
.PARAMETER Distro
    The WSL2 distribution.
.PARAMETER WorkDir
    Folder in the distribution's own disk, not under /mnt. Default: ~/wsa-android16.
.PARAMETER VendorWsa
    Folder with the integration layer, copied to vendor/wsa in AOSP.
.PARAMETER WithoutVendorWsa
    Build without it: the images compile, but WSA cannot use them.
.PARAMETER RustDaemons
    WSA-Rust's programs inside Android in Rust instead of C++.
.PARAMETER Jobs
    Parallel downloads of Sync. Google's server refuses too many.
.PARAMETER Force
    Go on with less free disk than a step needs.

.EXAMPLE
    .\scripts\android16\build-android16.ps1
    .\scripts\android16\build-android16.ps1 -Step Check
.EXAMPLE
    .\scripts\android16\build-android16.ps1 -Step Build -VendorWsa D:\wsa\vendor-wsa-16 -RustDaemons
#>
[CmdletBinding()]
param(
    [ValidateSet('Plan', 'Check', 'Kernel', 'Sync', 'Build')] [string] $Step = 'Plan',
    [ValidatePattern('^android-16\.[0-9.]+_r[0-9]+$')] [string] $Tag = 'android-16.0.0_r4',
    [string] $Distro = 'Ubuntu',
    [ValidatePattern('^(/(?!mnt/)[\w./-]+)?$')] [string] $WorkDir = '',
    [string] $VendorWsa = '',
    [switch] $WithoutVendorWsa,
    [ValidateSet('userdebug', 'user')] [string] $Variant = 'userdebug',
    [switch] $RustDaemons,
    [string] $Out = '',
    [ValidateRange(1, 16)] [int] $Jobs = 4,
    [switch] $Force
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$env:WSL_UTF8 = '1'  # wsl.exe writes its own messages in UTF-16 otherwise

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Out) { $Out = Join-Path $repo 'bin\android16' }
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)

# Free space each step needs on the drive that holds the distribution, in GB.
$needs = @{ Check = 1; Kernel = 15; Sync = 160; Build = 110 }

function Show-Plan {
    $rust = if ($RustDaemons) { 'Rust' } else { 'C++' }
    $layer = if ($VendorWsa) { $VendorWsa } elseif ($WithoutVendorWsa) { 'none: the images will not work in WSA' } else { 'not given: Build needs it' }
    $folder = if ($WorkDir) { $WorkDir } else { '~/wsa-android16' }
    Write-Host "Android 16 images for WSA (experimental). This is the plan: nothing has been done." -ForegroundColor Cyan
    Write-Host @"

  Source         $Tag
  Linux          $Distro, $folder
  Images         $Out
  Programs       $rust
  vendor/wsa     $layer

  -Step Check    tools, disk and memory; which patches fit Android 16   some MB
  -Step Kernel   kernel and modules                                     $($needs.Kernel) GB
  -Step Sync     download AOSP                                          $($needs.Sync) GB
  -Step Build    compile and copy the images                            $($needs.Build) GB more, many hours

Start with:  .\scripts\android16\build-android16.ps1 -Step Check
More:        Get-Help .\scripts\android16\build-android16.ps1 -Full
"@
}

if ($Step -eq 'Plan') { Show-Plan; return }

# --- the distribution --------------------------------------------------------------------------

function Get-Distribution {
    if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) { throw 'WSL is not installed: wsl --install -d Ubuntu' }
    $found = Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss' -ErrorAction SilentlyContinue |
        Get-ItemProperty | Where-Object { $_.PSObject.Properties['DistributionName'] -and $_.DistributionName -eq $Distro }
    if (-not $found) { throw "WSL has no distribution named $Distro (wsl --list shows them): use -Distro, or wsl --install -d Ubuntu" }
    if ($found.Version -ne 2) { throw "$Distro runs in WSL 1; it needs WSL 2: wsl --set-version $Distro 2" }
    $found
}

# A command inside the distribution; its output, or an error.
function Read-Linux([string[]] $Command) {
    $text = & wsl.exe -d $Distro --exec @Command
    if ($LASTEXITCODE -ne 0) { throw "$Distro could not run: $($Command -join ' ')" }
    ($text -join "`n").Trim()
}

function ConvertTo-LinuxPath([string] $Path) { Read-Linux 'wslpath', '-a', ($Path -replace '\\', '/') }

# The Linux side, its output on the console; whether it went well.
function Invoke-Linux([string] $Name, [string[]] $Options = @()) {
    & wsl.exe -d $Distro --exec bash $script:helper $Name $script:linuxRepo $script:linuxWork $Tag @Options | Out-Host
    $LASTEXITCODE -eq 0
}

$distribution = Get-Distribution
$drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot(($distribution.BasePath -replace '^\\\\\?\\', '')))
$free = [math]::Floor($drive.AvailableFreeSpace / 1GB)
$linuxRepo = ConvertTo-LinuxPath $repo
$helper = "$linuxRepo/scripts/android16/android16.sh"
$linuxWork = if ($WorkDir) { $WorkDir.TrimEnd('/') } else { "$(Read-Linux 'printenv', 'HOME')/wsa-android16" }

Write-Host "$Step · $Tag · $Distro, $linuxWork · $free GB free on $($drive.Name)" -ForegroundColor Cyan

# --- steps -------------------------------------------------------------------------------------

if ($Step -eq 'Check') {
    $problems = @()
    $total = $needs.Kernel + $needs.Sync + $needs.Build
    if ($free -lt $total) { $problems += "disk: all the steps need about $total GB and $($drive.Name) has $free" }
    if (-not (Invoke-Linux 'tools')) { $problems += 'Linux: tools or memory are missing (above)' }
    if (-not (Invoke-Linux 'patches')) { $problems += 'patches: some do not fit Android 16 (above); port them to android\patches-16' }
    if ($VendorWsa) {
        if (-not (Test-Path -LiteralPath (Join-Path $VendorWsa 'wsa-vendor.mk'))) { $problems += "vendor/wsa: $VendorWsa has no wsa-vendor.mk" }
    }
    else { $problems += 'vendor/wsa: not given (-VendorWsa); without it the images do not work in WSA' }
    if (-not $problems) { Write-Host 'Ready: Kernel, Sync and Build can run.' -ForegroundColor Green; return }
    Write-Host "`nBefore building:" -ForegroundColor Yellow
    $problems | ForEach-Object { Write-Host "  - $_" -ForegroundColor Yellow }
    exit 1
}

if ($free -lt $needs[$Step] -and -not $Force) {
    throw "$Step needs about $($needs[$Step]) GB and $($drive.Name) has $free. Free some space, move the distribution to another drive (wsl --manage $Distro --move <folder>) or use -Force."
}

$options = switch ($Step) {
    'Kernel' { @() }
    'Sync' { , "$Jobs" }
    'Build' {
        if ($VendorWsa -and $WithoutVendorWsa) { throw 'Use -VendorWsa or -WithoutVendorWsa, not both.' }
        $layer = @()
        if ($VendorWsa) {
            if (-not (Test-Path -LiteralPath (Join-Path $VendorWsa 'wsa-vendor.mk'))) { throw "$VendorWsa is not the integration layer: it has no wsa-vendor.mk." }
            $layer = , (ConvertTo-LinuxPath (Resolve-Path -LiteralPath $VendorWsa).Path)
        }
        elseif (-not $WithoutVendorWsa) {
            throw 'Build needs the integration layer (-VendorWsa <folder>). With -WithoutVendorWsa it builds images that compile but do not work in WSA.'
        }
        New-Item -ItemType Directory -Force $Out | Out-Null
        @($Variant, $RustDaemons.ToString().ToLowerInvariant(), (ConvertTo-LinuxPath $Out)) + $layer
    }
}

$started = Get-Date
if (-not (Invoke-Linux $Step.ToLowerInvariant() @($options))) { throw "$Step did not finish (the reason is above)." }
Write-Host ('{0} finished in {1:hh\:mm\:ss}.' -f $Step, ((Get-Date) - $started)) -ForegroundColor Green
if ($Step -eq 'Build') {
    if ($WithoutVendorWsa) { Write-Host 'Built without vendor/wsa: do not install these images.' -ForegroundColor Yellow }
    else { Write-Host "Images in $Out. Never tried: test them on another PC or after a backup of Android's data." -ForegroundColor Yellow }
}
