# Builds the installer: target/release/bundle/nsis/Pixel Isla_<version>_x64-setup.exe
# Usage: scripts/build-installer.ps1   (from any folder)
# Adapted from Muelle's build script (MIT).

# Not 'Stop': Windows PowerShell turns cargo's progress on stderr into errors;
# each native step checks $LASTEXITCODE instead.
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$previousFlags = $env:RUSTFLAGS
Push-Location $root
try {
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    $triple = 'x86_64-pc-windows-msvc'

    # Static C runtime: the app must start on PCs without the Visual C++ runtime.
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    cargo build --release --locked -p pixel-isla
    if ($LASTEXITCODE) { throw 'cargo build pixel-isla failed' }
    $env:RUSTFLAGS = $previousFlags

    # Tauri bundles sidecars from src-tauri/binaries/<name>-<target triple>.exe.
    $binaries = Join-Path $root 'apps/settings/src-tauri/binaries'
    New-Item -ItemType Directory -Force $binaries -ErrorAction Stop | Out-Null
    Copy-Item (Join-Path $target 'release/pixel-isla.exe') (Join-Path $binaries "pixel-isla-$triple.exe") -Force -ErrorAction Stop

    Push-Location (Join-Path $root 'apps/settings')
    try {
        pnpm tauri build --config src-tauri/tauri.bundle.conf.json
        if ($LASTEXITCODE) { throw 'tauri build failed' }
    } finally { Pop-Location }

    Get-ChildItem (Join-Path $target 'release/bundle/nsis/*-setup.exe') |
        Select-Object FullName, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 2) } }
} finally {
    $env:RUSTFLAGS = $previousFlags
    Pop-Location
}
