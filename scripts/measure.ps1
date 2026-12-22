<#
.SYNOPSIS
  Measures Pixel Isla resource usage.

.DESCRIPTION
  Measures an already-running Pixel Isla instance and its child processes
  (memory, CPU, threads, handles, GDI/USER objects). Does not open or close
  windows, move the mouse, or take focus.

.EXAMPLE
  ./scripts/measure.ps1
#>
param(
    [int]$IdleSeconds = 10
)
$ErrorActionPreference = 'Stop'

Add-Type @'
using System; using System.Runtime.InteropServices;
public static class PixelIslaMeasure {
  [DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr p, uint flags);
}
'@

$all = Get-CimInstance Win32_Process -Filter "Name='pixel-isla.exe'"
$main = $all | Where-Object { $_.CommandLine -notmatch '\s--(quit|usage-worker|accessories|bluetooth-accessories|usb-accessories)(\s|$)' } |
    Select-Object -First 1
if (-not $main) {
    'No hay ninguna instancia de Pixel Isla abierta. Ábrela antes: pixel-isla.exe'
    return
}

$procs = @($main) + @($all | Where-Object { $_.ParentProcessId -eq $main.ProcessId })
$cpuBefore = @{}
foreach ($p in $procs) {
    $proc = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue
    if ($proc) { $cpuBefore[$p.ProcessId] = $proc.TotalProcessorTime }
}
Start-Sleep -Seconds $IdleSeconds

$rows = foreach ($p in $procs) {
    $proc = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue
    if (-not $proc -or -not $cpuBefore.ContainsKey($p.ProcessId)) { continue }
    $pws = (Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.ProcessId)").WorkingSetPrivate
    [pscustomobject]@{
        Proceso               = if ($p.ProcessId -eq $main.ProcessId) { 'isla' } else { 'auxiliar' }
        'Privada (MB)'        = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
        'WS privado (MB)'     = [math]::Round($pws / 1MB, 1)
        'Working set (MB)'    = [math]::Round($proc.WorkingSet64 / 1MB, 1)
        'CPU en reposo (ms)'  = [math]::Round(($proc.TotalProcessorTime - $cpuBefore[$p.ProcessId]).TotalMilliseconds, 1)
        Hilos                 = $proc.Threads.Count
        Handles               = $proc.HandleCount
        GDI                   = [PixelIslaMeasure]::GetGuiResources($proc.Handle, 0)
        USER                  = [PixelIslaMeasure]::GetGuiResources($proc.Handle, 1)
    }
}
"Reposo medido: $IdleSeconds s"
$rows | Format-Table -AutoSize | Out-String -Width 200
"Privada = memoria comprometida solo por el proceso (la métrica real)."
"WS privado = lo que muestra el Administrador de tareas en 'Memoria'."
