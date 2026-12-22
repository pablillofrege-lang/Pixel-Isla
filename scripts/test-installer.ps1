# Installs, opens, closes and uninstalls Pixel Isla, checking each step.
# It replaces any installed copy, so it only runs on a disposable CI machine.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Solo se ejecuta en GitHub Actions: instala y desinstala de verdad.' }

$dir = Join-Path $env:LOCALAPPDATA 'Pixel Isla'
$exe = Join-Path $dir 'pixel-isla.exe'
$log = Join-Path $env:APPDATA 'PixelIsla\pixel-isla.log'
function Wait-Until([scriptblock]$Test, [int]$Seconds, [string]$Message) {
    $end = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Test)) {
        if ((Get-Date) -gt $end) {
            if (Test-Path $log) { Get-Content $log -Tail 40 | Out-Host }
            throw $Message
        }
        Start-Sleep -Milliseconds 250
    }
}

'--- instalar'
$p = Start-Process $Setup -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode) { throw "el instalador terminó con $($p.ExitCode)" }
foreach ($f in 'pixel-isla.exe', 'pixel-isla-ajustes.exe', 'uninstall.exe', 'LICENSE', 'NOTICE.md', 'OFL.txt') {
    if (-not (Test-Path (Join-Path $dir $f))) { throw "falta $f en la instalación" }
}
if (-not (Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs" -Recurse -Filter 'Pixel Isla*.lnk')) {
    throw 'falta el acceso directo del menú Inicio'
}

'--- abrir'
Start-Process $exe
Wait-Until { (Test-Path $log) -and (Get-Content $log -Raw) -match 'Pixel Isla iniciado' } 20 'el programa no llegó a arrancar'
Start-Sleep 8
if (-not (Get-Process pixel-isla -ErrorAction SilentlyContinue)) {
    Get-Content $log -Tail 40 | Out-Host
    throw 'el programa se cerró solo'
}

'--- desinstalar con el programa abierto'
Start-Process (Join-Path $dir 'uninstall.exe') -ArgumentList '/S' -Wait
Wait-Until { -not (Test-Path $exe) } 40 'la desinstalación no quitó el programa'
Wait-Until { -not (Get-Process pixel-isla -ErrorAction SilentlyContinue) } 10 'quedó un proceso abierto'
'Instalación, apertura y desinstalación correctas'
