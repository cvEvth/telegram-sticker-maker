# Usage: powershell -ExecutionPolicy Bypass -File scripts\package.ps1 [-SkipBuild] [-SkipInstaller]
# Builds the release exe, assembles <target>\package\TelegramStickerMaker-<version>-win64\ (exe, FFmpeg, VC++
# runtime DLLs, licenses), zips it into dist\, and builds the Inno Setup installer when ISCC is found.
# The unpacked copy in dist\ is only updated in place: when run from there, the app keeps its data in it.
# NOTE: keep this file ASCII-only; Windows PowerShell 5.1 reads BOM-less files with the ANSI code page.
param(
    [switch]$SkipBuild,
    [switch]$SkipInstaller
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# ---- version: TSM_VERSION (set by the release workflow from the tag), else the one in Cargo.toml
if ($env:TSM_VERSION) {
    $version = $env:TSM_VERSION
} else {
    if ((Get-Content (Join-Path $root 'Cargo.toml') -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Cannot find the version in Cargo.toml' }
    $version = $Matches[1]
}
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid version '$version' (expected x.y.z)" }
$name = "TelegramStickerMaker-$version-win64"
Write-Host "[package] version $version"

# ---- FFmpeg: the small build made by scripts\build-ffmpeg.sh; the exe must be linked against the same one
if (-not $env:FFMPEG_ROOT) { $env:FFMPEG_ROOT = 'D:\deps\ffmpeg-slim' }
$ffmpegRoot = $env:FFMPEG_ROOT
$ffmpegLicenses = Join-Path $ffmpegRoot 'licenses'
if (-not (Test-Path $ffmpegLicenses)) { throw "$ffmpegRoot was not built by scripts\build-ffmpeg.sh" }

# ---- release build
if (-not $SkipBuild) {
    & cargo build --release --locked -p tsm-app
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
}
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$exe = Join-Path $targetDir 'release\TelegramStickerMaker.exe'
if (-not (Test-Path $exe)) { throw "Release build not found: $exe" }

# ---- stage files
$dist = Join-Path $root 'dist'
$stage = Join-Path (Join-Path $targetDir 'package') $name
New-Item -ItemType Directory -Force $dist | Out-Null
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe -Destination $stage

$ffmpegBin = Join-Path $ffmpegRoot 'bin'
Copy-Item (Join-Path $ffmpegBin 'ffmpeg.exe') -Destination $stage
$dlls = Get-ChildItem $ffmpegBin -Filter '*.dll'
if (-not $dlls) { throw "No FFmpeg DLLs in $ffmpegBin (a shared build is required)" }
$dlls | Copy-Item -Destination $stage

# ---- Visual C++ runtime (app-local, so no separate redistributable install is needed)
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC') -Directory |
    Sort-Object Name -Descending |
    ForEach-Object { Get-ChildItem (Join-Path $_.FullName 'x64') -Directory -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue } |
    Select-Object -First 1
if (-not $crt) { throw 'Microsoft.VC*.CRT not found under the Visual Studio redist folder' }
foreach ($dll in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') {
    Copy-Item (Join-Path $crt.FullName $dll) -Destination $stage
}

# ---- licenses
$licenses = Join-Path $stage 'licenses'
Copy-Item (Join-Path $root 'packaging\licenses') -Destination $licenses -Recurse
Copy-Item (Join-Path $ffmpegRoot 'LICENSE.txt') (Join-Path $licenses 'LGPL-2.1.txt')
Copy-Item (Join-Path $ffmpegLicenses '*.txt') -Destination $licenses
& python (Join-Path $PSScriptRoot 'collect-licenses.py') x86_64-pc-windows-msvc (Join-Path $licenses 'rust-crates.txt')
if ($LASTEXITCODE -ne 0) { throw 'Collecting crate licenses failed' }
Copy-Item (Join-Path $root 'packaging\THIRD_PARTY_NOTICES.txt') -Destination $stage
# this program's own license (GPL-3.0)
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage 'LICENSE.txt')

# ---- portable zip
$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
# Compress-Archive in PowerShell 5.1 writes non-ASCII names in the ANSI code page; use UTF-8 explicitly
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $true, [System.Text.Encoding]::UTF8)
$stageMb = [math]::Round(((Get-ChildItem $stage -Recurse -File | Measure-Object Length -Sum).Sum / 1MB), 1)
$zipMb = [math]::Round(((Get-Item $zip).Length / 1MB), 1)
Write-Host "[package] folder: $stage ($stageMb MB)"
Write-Host "[package] zip:    $zip ($zipMb MB)"

# ---- unpacked copy: overwrite program files and drop DLLs / licenses no longer shipped; nothing else is
# ---- deleted (data\ and output\ belong to the user)
$local = Join-Path $dist $name
try {
    New-Item -ItemType Directory -Force $local | Out-Null
    Copy-Item (Join-Path $stage '*') -Destination $local -Recurse -Force
    foreach ($pattern in '*.dll', 'licenses\*.txt') {
        $dir = Split-Path $pattern
        Get-ChildItem (Join-Path $local $pattern) -File |
            Where-Object { -not (Test-Path (Join-Path (Join-Path $stage $dir) $_.Name)) } | Remove-Item
    }
    Write-Host "[package] local:  $local"
} catch {
    Write-Host "[package] local copy NOT updated (is the app running from it?): $($_.Exception.Message)"
}

# ---- installer (Inno Setup)
if ($SkipInstaller) { return }
$iscc = @(
    $env:ISCC,
    'D:\apps\InnoSetup6\ISCC.exe',
    (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
    (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) {
    Write-Host '[package] Inno Setup (ISCC.exe) not found; skipping the installer. Set ISCC to its path to enable it.'
    return
}
& $iscc /Qp "/DAppVersion=$version" "/DSourceDir=$stage" "/DOutputDir=$dist" (Join-Path $root 'packaging\installer.iss')
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed' }
$setup = Join-Path $dist "$name-setup.exe"
Write-Host "[package] setup:  $setup ($([math]::Round(((Get-Item $setup).Length / 1MB), 1)) MB)"
