<#
.SYNOPSIS
    Registers or unregisters the local external-location package identity for Pixel Isla.

.DESCRIPTION
    Creates a self-signed code-signing certificate for the current user, trusts it in
    Cert:\CurrentUser\TrustedPeople (no elevation required), builds and signs a sparse
    MSIX identity package from packaging/identity/AppxManifest.xml, and registers it
    with Add-AppxPackage -ExternalLocation pointing to the folder containing pixel-isla.exe.

.PARAMETER ExeFolder
    Path to the folder containing pixel-isla.exe. Required unless -Unregister is specified.

.PARAMETER Unregister
    Removes the PixelIsla.App package and deletes the local self-signed certificates
    from Cert:\CurrentUser\My and Cert:\CurrentUser\TrustedPeople.
#>
[CmdletBinding()]
param(
    [string]$ExeFolder,
    [switch]$Unregister
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$PackageName = 'PixelIsla.App'
$Subject = 'CN=Pixel Isla (local)'
$RepoRoot = Split-Path -Parent $PSScriptRoot
$ManifestPath = Join-Path $RepoRoot 'packaging\identity\AppxManifest.xml'
$LogoPath = Join-Path $RepoRoot 'assets\brand\pixel-isla-256.png'

function Find-SdkTool {
    param([Parameter(Mandatory)][string]$ToolName)

    $fromPath = Get-Command $ToolName -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($fromPath) {
        return $fromPath.Source
    }

    $kitsRoots = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'),
        (Join-Path $env:ProgramFiles 'Windows Kits\10\bin')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }

    foreach ($root in $kitsRoots) {
        $candidates = Get-ChildItem -Path $root -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending
        foreach ($dir in $candidates) {
            $candidate = Join-Path $dir.FullName "x64\$ToolName"
            if (Test-Path -LiteralPath $candidate) {
                return $candidate
            }
        }
    }

    return $null
}

$CertStores = @('Cert:\CurrentUser\My', 'Cert:\CurrentUser\TrustedPeople', 'Cert:\CurrentUser\CA')

function Remove-IslandCertificate {
    param([string]$Thumbprint)

    foreach ($store in $CertStores) {
        $certs = @(Get-ChildItem -Path $store -ErrorAction SilentlyContinue |
            Where-Object { $_.Subject -eq $Subject -and (-not $Thumbprint -or $_.Thumbprint -eq $Thumbprint) })
        foreach ($cert in $certs) {
            Write-Host "Eliminando certificado $($cert.Thumbprint) de $store..."
            if ($cert.HasPrivateKey) {
                Remove-Item -LiteralPath $cert.PSPath -Force -DeleteKey
            } else {
                Remove-Item -LiteralPath $cert.PSPath -Force
            }
        }
    }
}

function Assert-PixelIslaClosed {
    if (Get-Process -Name 'pixel-isla' -ErrorAction SilentlyContinue) {
        throw 'Cierra Pixel Isla antes de continuar (pixel-isla.exe --quit).'
    }
}

function Confirm-Action {
    param([Parameter(Mandatory)][string]$Prompt)

    $answer = Read-Host "$Prompt [s/N]"
    return $answer -match '^(s|si|sí|y|yes)$'
}

if ($Unregister) {
    Assert-PixelIslaClosed
    Write-Host 'Esta acción va a deshacer la identidad de paquete local de Pixel Isla:'
    Write-Host "  1. Desregistrar el paquete Appx '$PackageName' del usuario actual (si existe)."
    Write-Host "  2. Eliminar los certificados con sujeto '$Subject' y su clave privada del almacén del usuario actual."
    Write-Host ''

    if (-not (Confirm-Action '¿Continuar con la desinstalación?')) {
        Write-Host 'Operación cancelada. No se ha modificado nada.'
        exit 0
    }

    $packages = @(Get-AppxPackage -Name $PackageName -ErrorAction SilentlyContinue)
    foreach ($pkg in $packages) {
        Write-Host "Desregistrando $($pkg.PackageFullName)..."
        Remove-AppxPackage -Package $pkg.PackageFullName
    }
    if ($packages.Count -eq 0) {
        Write-Host "No se encontró el paquete '$PackageName' registrado."
    }

    Remove-IslandCertificate

    Write-Host 'Identidad de paquete eliminada.'
    exit 0
}

Assert-PixelIslaClosed

if ([string]::IsNullOrWhiteSpace($ExeFolder)) {
    Write-Error 'Debes indicar -ExeFolder <carpeta de pixel-isla.exe> o usar -Unregister.'
    exit 1
}

if (-not (Test-Path -LiteralPath $ExeFolder -PathType Container)) {
    Write-Error "La carpeta indicada no existe: $ExeFolder"
    exit 1
}

$resolvedExeFolder = (Resolve-Path -LiteralPath $ExeFolder).Path
$exePath = Join-Path $resolvedExeFolder 'pixel-isla.exe'
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    Write-Error "No se encontró pixel-isla.exe dentro de: $resolvedExeFolder"
    exit 1
}

if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
    Write-Error "No se encontró el manifiesto en: $ManifestPath"
    exit 1
}

if (-not (Test-Path -LiteralPath $LogoPath -PathType Leaf)) {
    Write-Error "No se encontró el logotipo en: $LogoPath"
    exit 1
}

$makeAppx = Find-SdkTool -ToolName 'MakeAppx.exe'
$signTool = Find-SdkTool -ToolName 'SignTool.exe'
if (-not $makeAppx -or -not $signTool) {
    $missing = @()
    if (-not $makeAppx) { $missing += 'MakeAppx.exe' }
    if (-not $signTool) { $missing += 'SignTool.exe' }
    Write-Error "Faltan herramientas del Windows SDK ($($missing -join ', ')). Instala el Windows 10/11 SDK y vuelve a intentarlo."
    exit 1
}

Write-Host 'Esta acción va a registrar la identidad de paquete local para Pixel Isla (solo para el usuario actual, sin elevación):'
Write-Host "  1. Crear un certificado autofirmado de firma de código '$Subject' en Cert:\CurrentUser\My."
Write-Host '  2. Importar su clave pública en Cert:\CurrentUser\TrustedPeople.'
Write-Host "  3. Empaquetar y firmar '$PackageName' con MakeAppx y SignTool en una carpeta temporal."
Write-Host "  4. Registrar el paquete apuntando a la ubicación externa: $resolvedExeFolder"
Write-Host ''
Write-Host 'Consulta docs/isla-identidad.md antes de continuar.'
Write-Host ''

if (-not (Confirm-Action '¿Continuar con el registro?')) {
    Write-Host 'Operación cancelada. No se ha modificado nada.'
    exit 0
}

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pixel-isla-identity-" + [System.Guid]::NewGuid().ToString('N'))
$layoutDir = Join-Path $tempDir 'layout'
$assetsDir = Join-Path $layoutDir 'Assets'
$msixPath = Join-Path $tempDir 'PixelIsla.App.msix'
$cerPath = Join-Path $tempDir 'PixelIsla.App.cer'
$createdThumbprint = $null
$removedPrevious = $false

try {
    New-Item -ItemType Directory -Path $assetsDir -Force | Out-Null
    Copy-Item -LiteralPath $ManifestPath -Destination (Join-Path $layoutDir 'AppxManifest.xml') -Force
    Copy-Item -LiteralPath $LogoPath -Destination (Join-Path $assetsDir 'pixel-isla.png') -Force

    Write-Host 'Empaquetando MSIX...'
    & $makeAppx pack /v /h SHA256 /d $layoutDir /nv /p $msixPath
    if ($LASTEXITCODE -ne 0) {
        throw "MakeAppx falló con código de salida $LASTEXITCODE."
    }

    $cert = Get-ChildItem -Path 'Cert:\CurrentUser\My' -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -eq $Subject -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1

    if (-not $cert) {
        Write-Host "Creando certificado autofirmado '$Subject' en Cert:\CurrentUser\My..."
        $cert = New-SelfSignedCertificate `
            -Type Custom `
            -Subject $Subject `
            -KeyUsage DigitalSignature `
            -KeyExportPolicy NonExportable `
            -FriendlyName 'Pixel Isla (local)' `
            -CertStoreLocation 'Cert:\CurrentUser\My' `
            -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
        $createdThumbprint = $cert.Thumbprint
    } else {
        Write-Host "Reutilizando certificado existente ($($cert.Thumbprint)) en Cert:\CurrentUser\My."
    }

    Write-Host 'Importando certificado público en Cert:\CurrentUser\TrustedPeople...'
    Export-Certificate -Cert $cert -FilePath $cerPath -Force | Out-Null
    Import-Certificate -FilePath $cerPath -CertStoreLocation 'Cert:\CurrentUser\TrustedPeople' | Out-Null

    Write-Host 'Firmando paquete MSIX...'
    & $signTool sign /fd SHA256 /sha1 $cert.Thumbprint /s My $msixPath
    if ($LASTEXITCODE -ne 0) {
        throw "SignTool falló con código de salida $LASTEXITCODE."
    }

    $existing = @(Get-AppxPackage -Name $PackageName -ErrorAction SilentlyContinue)
    foreach ($pkg in $existing) {
        Write-Host "Eliminando registro previo $($pkg.PackageFullName)..."
        Remove-AppxPackage -Package $pkg.PackageFullName
        $removedPrevious = $true
    }

    Write-Host "Registrando paquete '$PackageName' con ubicación externa '$resolvedExeFolder'..."
    Add-AppxPackage -Path $msixPath -ExternalLocation $resolvedExeFolder

    Write-Host 'Registro completado. Reinicia pixel-isla.exe para que Windows le asigne la identidad de paquete.'
} catch {
    Write-Host 'El registro ha fallado.'
    if ($createdThumbprint) {
        Write-Host 'Se elimina el certificado creado en este intento.'
        Remove-IslandCertificate -Thumbprint $createdThumbprint
    }
    if ($removedPrevious) {
        Write-Host 'El registro anterior ya se había eliminado: Pixel Isla se queda sin identidad de paquete hasta que se repita.'
    }
    throw
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
