<#
.SYNOPSIS
  Mide cuanto le cuesta OtomachiClips a un juego: FPS con PresentMon SIN el motor (fase A)
  y CON el motor grabando a -Fps (fase B), mas las estadisticas del motor.

.EXAMPLE
  # Como administrador, con el juego ya abierto:
  .\scripts\benchmark.ps1 -Process "FortniteClient-Win64-Shipping.exe" -Fps 120
.EXAMPLE
  # Sin -Process: usa el programa a pantalla completa que tengas en primer plano tras la cuenta atras
  .\scripts\benchmark.ps1
.EXAMPLE
  # Prueba del propio script con datos falsos (no necesita juego ni PresentMon):
  .\scripts\benchmark.ps1 -DryRun

  Motor de prueba: configuracion, pipe y carpeta de clips TEMPORALES dentro de la carpeta de
  resultados. No toca tu config.toml ni tu biblioteca. Si tienes el motor/app abiertos, se
  cierran durante la prueba (la fase A exige el motor parado) y la app se reabre al final.
  Resultados: %USERPROFILE%\Documents\OtomachiClips-bench\<fecha-hora>\
#>
param(
    [string]$Process = "",
    [int]$Seconds = 60,
    [int]$Fps = 120,
    [string]$PresentMonPath = "",
    [string]$Engine = "",
    [string]$Source = "monitor:0",
    [int]$Bitrate = 20000,
    # Cuenta atras para volver al juego (muchos juegos limitan los FPS sin foco).
    [int]$StartDelay = 10,
    [string]$OutDir = "$env:USERPROFILE\Documents\OtomachiClips-bench",
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
$cores = [Environment]::ProcessorCount
$repo = Split-Path $PSScriptRoot -Parent

if ($Seconds -lt 10) { throw "-Seconds debe ser >= 10." }
if ($Fps -lt 1 -or $Fps -gt 240) { throw "-Fps debe estar entre 1 y 240." }
# El motor escribe sus estadisticas cada 60 s: la fase B dura al menos 65 s.
$secondsB = [math]::Max($Seconds, 65)

# ---------- PresentMon ----------
function Find-PresentMon {
    if ($PresentMonPath) {
        if (Test-Path $PresentMonPath) { return (Resolve-Path $PresentMonPath).Path }
        throw "No existe -PresentMonPath: $PresentMonPath"
    }
    $cmd = Get-Command 'PresentMon*.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    foreach ($dir in @($PSScriptRoot, (Join-Path $repo 'target\tools'), "$env:USERPROFILE\Downloads")) {
        $f = Get-ChildItem $dir -Filter 'PresentMon*.exe' -ErrorAction SilentlyContinue | Sort-Object Name -Descending | Select-Object -First 1
        if ($f) { return $f.FullName }
    }
    return $null
}
$pm = Find-PresentMon
if (-not $pm) {
    $msg = @"
No encuentro PresentMon.exe. Pasos:
  1. Abre https://github.com/GameTechDev/PresentMon/releases
  2. Descarga el .exe de consola de la ultima version (PresentMon-x.y.z-x64.exe).
  3. Guardalo en la carpeta scripts del proyecto, o en Descargas, o indica la ruta:
     .\scripts\benchmark.ps1 -PresentMonPath "C:\ruta\PresentMon-x.y.z-x64.exe"
"@
    if ($DryRun) { Write-Warning $msg } else { Write-Host $msg -ForegroundColor Yellow; exit 1 }
} else { Write-Host "PresentMon: $pm" }

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin -and -not $DryRun) {
    Write-Host "PresentMon necesita permisos de administrador (ETW). Cierra esto, abre PowerShell con clic derecho -> 'Ejecutar como administrador' y repite el comando." -ForegroundColor Yellow
    exit 1
}

# ---------- Motor ----------
if (-not $Engine) { $Engine = Join-Path $repo 'target\release\otomachi-engine.exe' }
if (-not $DryRun) {
    if (-not (Test-Path $Engine)) {
        $alt = Get-ChildItem $PSScriptRoot, "$env:LOCALAPPDATA\Programs\OtomachiClips", "$env:ProgramFiles\OtomachiClips" -Filter 'otomachi-engine.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($alt) { $Engine = $alt.FullName } else { throw "No encuentro otomachi-engine.exe. Indica -Engine <ruta> (o compila: cargo build --release -p otomachi-engine)." }
    }
    $Engine = (Resolve-Path $Engine).Path
}

# ---------- Proceso del juego ----------
function Get-ForegroundGame {
    Add-Type -AssemblyName System.Windows.Forms
    if (-not ('FgWin' -as [type])) {
        Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public class FgWin {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
}
"@
    }
    $h = [FgWin]::GetForegroundWindow()
    [uint32]$procId = 0; [void][FgWin]::GetWindowThreadProcessId($h, [ref]$procId)
    $r = New-Object FgWin+RECT; [void][FgWin]::GetWindowRect($h, [ref]$r)
    $b = [Windows.Forms.Screen]::FromHandle($h).Bounds
    $full = ($r.R - $r.L) -ge $b.Width -and ($r.B - $r.T) -ge $b.Height
    $p = Get-Process -Id $procId -ErrorAction SilentlyContinue
    if (-not $p) { return $null }
    $shell = @('explorer', 'powershell', 'pwsh', 'WindowsTerminal', 'conhost', 'cmd', 'ApplicationFrameHost', 'SearchHost', 'ShellExperienceHost')
    if ($shell -contains $p.ProcessName) { return $null }
    [pscustomobject]@{ Name = "$($p.ProcessName).exe"; Fullscreen = $full }
}

if ($DryRun) {
    if (-not $Process) { $Process = 'dryrun-game.exe' }
} else {
    if ($StartDelay -gt 0) { Write-Host "Empieza en $StartDelay s: pon el juego en primer plano."; Start-Sleep -Seconds $StartDelay }
    if (-not $Process) {
        $g = Get-ForegroundGame
        if (-not $g) { throw "No detecto ningun juego en primer plano. Indica el exe con -Process ""juego.exe""." }
        if (-not $g.Fullscreen) { Write-Warning "$($g.Name) no esta a pantalla completa; lo uso igualmente." }
        $Process = $g.Name
    }
    if ($Process -notmatch '\.exe$') { $Process += '.exe' }
    if (-not (Get-Process -Name ($Process -replace '\.exe$', '') -ErrorAction SilentlyContinue)) {
        throw "El proceso $Process no esta en ejecucion. Abre el juego primero."
    }
}
Write-Host "Juego: $Process | fase A: $Seconds s | fase B: $secondsB s | motor a $Fps fps"

# ---------- Carpeta de resultados ----------
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$run = Join-Path $OutDir $stamp
New-Item -ItemType Directory -Force $run | Out-Null

# ---------- Estadisticas de frametime ----------
function Get-FrameStats([string]$csv) {
    if (-not (Test-Path $csv)) { Write-Warning "PresentMon no genero $csv"; return $null }
    $rows = @(Import-Csv $csv)
    if ($rows.Count -eq 0) { return $null }
    # PresentMon 1.x: MsBetweenPresents. 2.x: FrameTime (o msBetweenPresents segun version).
    $names = @($rows[0].PSObject.Properties.Name)
    $col = $null
    foreach ($c in @('MsBetweenPresents', 'msBetweenPresents', 'FrameTime')) {
        $hit = $names | Where-Object { $_ -ieq $c } | Select-Object -First 1
        if ($hit) { $col = $hit; break }
    }
    if (-not $col) { Write-Warning "CSV sin columna de frametime: $csv"; return $null }
    $ft = @($rows | ForEach-Object { [double]::Parse($_.$col, $inv) } | Where-Object { $_ -gt 0 } | Sort-Object)
    if ($ft.Count -lt 10) { Write-Warning "Muy pocos frames en $csv (el juego estaba en primer plano y presentando?)"; return $null }
    $pct = { param($p) $ft[[math]::Min($ft.Count - 1, [int][math]::Floor($p * $ft.Count))] }
    $p99 = & $pct 0.99
    [pscustomobject]@{
        Avg = [math]::Round(1000 / ($ft | Measure-Object -Average).Average, 1)
        P95 = [math]::Round((& $pct 0.95), 2)
        P99 = [math]::Round($p99, 2)
        Low1 = [math]::Round(1000 / $p99, 1)   # "1% low" = FPS equivalente al P99 del frametime
        Frames = $ft.Count
    }
}

function Write-FakeCsv([string]$csv, [string]$col, [double]$base) {
    $rnd = New-Object Random 42
    $lines = @($col) + (1..2000 | ForEach-Object { ([math]::Round($base + $rnd.NextDouble() * 1.5 + $(if ($_ % 100 -eq 0) { 12 } else { 0 }), 3)).ToString($inv) })
    $lines | Set-Content -Encoding ascii $csv
}

# ---------- Captura de PresentMon ----------
function Invoke-PresentMon([string]$csv, [int]$secs, [scriptblock]$during = $null) {
    $t0 = Get-Date
    $p = $null
    if ($DryRun) {
        Write-FakeCsv $csv $(if ($csv -match 'A\.csv$') { 'MsBetweenPresents' } else { 'FrameTime' }) $(if ($csv -match 'A\.csv$') { 4.2 } else { 4.3 })
    } else {
        $major = (Get-Item $pm).VersionInfo.FileMajorVersion
        $pmArgs = if ($major -ge 2) {
            "--process_name `"$Process`" --output_file `"$csv`" --timed $secs --terminate_after_timed --stop_existing_session --no_console_stats"
        } else {
            "-process_name `"$Process`" -output_file `"$csv`" -timed $secs -terminate_after_timed -stop_existing_session -no_top"
        }
        $errFile = "$csv.err"
        $p = Start-Process $pm -ArgumentList $pmArgs -PassThru -WindowStyle Hidden -RedirectStandardError $errFile
    }
    for ($i = 1; $i -le $secs; $i++) {
        if ($DryRun) { Start-Sleep -Milliseconds 20 } else { Start-Sleep -Seconds 1 }
        if ($during) { & $during $i }
    }
    if ($p) {
        if (-not $p.WaitForExit(30000)) { Stop-Process -Id $p.Id -Force }
        if ((-not (Test-Path $csv)) -and (Test-Path "$csv.err")) { Write-Warning ("PresentMon fallo: " + ((Get-Content "$csv.err") -join ' ')) }
    }
    return ((Get-Date) - $t0).TotalSeconds
}

# ---------- Fase A: sin motor ----------
$wasEngine = @(Get-Process -Name 'otomachi-engine', 'OtomachiClips' -ErrorAction SilentlyContinue)
$desktopExe = ($wasEngine | Where-Object { $_.ProcessName -eq 'OtomachiClips' } | Select-Object -First 1).Path
if (-not $DryRun -and $wasEngine) {
    Write-Host "Cierro OtomachiClips durante la prueba (se reabre al final)."
    $wasEngine | Stop-Process -Force
    Start-Sleep -Seconds 2
}

$csvA = Join-Path $run 'presentmon-A.csv'; $csvB = Join-Path $run 'presentmon-B.csv'
$statsA = $null; $statsB = $null; $cpuPct = $null; $ramAvg = $null; $ramMax = $null
$proc = $null
try {
    Write-Host "Fase A ($Seconds s): juego SIN OtomachiClips. No cambies de ventana."
    [void](Invoke-PresentMon $csvA $Seconds)
    $statsA = Get-FrameStats $csvA

    # ---------- Fase B: con motor ----------
    $cfg = Join-Path $run 'config.toml'; $clips = Join-Path $run 'clips'
    $engineLog = Join-Path $run 'logs\engine.log'   # el motor escribe los logs junto a su config
    # Config temporal: calidad "personalizado" para que fps/bitrate manden.
    "target_fps = $Fps`ntarget_bitrate_kbps = $Bitrate`nquality_preset = `"personalizado`"`ncapture_source_id = `"$Source`"`n" | Set-Content -Encoding ascii $cfg
    if (-not $DryRun) {
        $pipe = "otomachi-bench-$PID"
        $engineArgs = "--pipe $pipe --config `"$cfg`" --output-dir `"$clips`" --source $Source --no-hotkey"
        $proc = Start-Process $Engine -ArgumentList $engineArgs -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $run 'engine.out') -RedirectStandardError (Join-Path $run 'engine.err')
        Start-Sleep -Seconds 4
        if ($proc.HasExited) { throw "El motor se cerro al arrancar. Mira $run\engine.err y $run\engine.out" }
    }
    Write-Host "Fase B ($secondsB s): juego CON OtomachiClips a $Fps fps."
    $cpu0 = 0; $ws = @()
    if ($proc) { $proc.Refresh(); $cpu0 = $proc.TotalProcessorTime.TotalSeconds }
    $wall = Invoke-PresentMon $csvB $secondsB { if ($proc) { $proc.Refresh(); $ws += $proc.WorkingSet64 / 1MB } }
    if ($proc) {
        $proc.Refresh()
        $cpuPct = [math]::Round(($proc.TotalProcessorTime.TotalSeconds - $cpu0) / $wall / $cores * 100, 2)
        $ramAvg = [math]::Round(($ws | Measure-Object -Average).Average, 0)
        $ramMax = [math]::Round(($ws | Measure-Object -Maximum).Maximum, 0)
    } else { $cpuPct = 3.1; $ramAvg = 150; $ramMax = 200 }
    $statsB = Get-FrameStats $csvB
    if ($DryRun) {
        New-Item -ItemType Directory -Force (Split-Path $engineLog) | Out-Null
        'INFO otomachi_engine::pipeline: pipeline stats captured_fps="118.9" encoded_fps="120.0" repeated_fps="1.1" dropped_fps="0.0" slow_encodes_per_s="0.00" skipped_slots_per_s="0.00" kbps="14500" wait_p50_ms="0.50" wait_p99_ms="2.00" copy_p50_ms="1.00" copy_p99_ms="4.00" encode_p50_ms="7.50" encode_p99_ms="12.00"' | Set-Content $engineLog
    }
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force }
    if ($desktopExe -and -not $DryRun) { Start-Process $desktopExe }
}

# ---------- Stats del motor (promedio de las lineas "pipeline stats" de la fase B) ----------
function Get-EngineStats {
    $lines = @()
    if (Test-Path $engineLog) { $lines = @(Get-Content $engineLog | Where-Object { $_ -match 'pipeline stats' } | ForEach-Object { $_ -replace '\x1b\[[0-9;]*m', '' }) }
    if ($lines.Count -eq 0) { return $null }
    $o = @{ Lines = $lines.Count }
    foreach ($k in 'captured_fps', 'encoded_fps', 'repeated_fps', 'dropped_fps', 'slow_encodes_per_s', 'skipped_slots_per_s', 'kbps', 'wait_p50_ms', 'wait_p99_ms', 'copy_p50_ms', 'copy_p99_ms', 'encode_p50_ms', 'encode_p99_ms') {
        $v = @($lines | ForEach-Object { if ($_ -match "$k=`"?([0-9.]+)") { [double]::Parse($Matches[1], $inv) } })
        $o[$k] = if ($v.Count) { [math]::Round(($v | Measure-Object -Average).Average, 2) } else { $null }
    }
    return [pscustomobject]$o
}
$eng = Get-EngineStats
Copy-Item $engineLog (Join-Path $run 'engine-faseB.log') -ErrorAction SilentlyContinue

# ---------- Informe ----------
function Fmt($v) { if ($null -eq $v) { '-' } else { "$v" } }
function Delta($a, $b, [bool]$higherBetter) {
    if ($null -eq $a -or $null -eq $b -or $a -eq 0) { return '-' }
    $d = [math]::Round(($b - $a) / $a * 100, 1)
    $sign = if ($d -gt 0) { '+' } else { '' }
    return "$sign$d %"
}
$aa = $statsA; $bb = $statsB
$rows = @(
    @('FPS medio', (Fmt $aa.Avg), (Fmt $bb.Avg), (Delta $aa.Avg $bb.Avg $true)),
    @('1% low (FPS)', (Fmt $aa.Low1), (Fmt $bb.Low1), (Delta $aa.Low1 $bb.Low1 $true)),
    @('Frametime P95 (ms)', (Fmt $aa.P95), (Fmt $bb.P95), (Delta $aa.P95 $bb.P95 $false)),
    @('Frametime P99 (ms)', (Fmt $aa.P99), (Fmt $bb.P99), (Delta $aa.P99 $bb.P99 $false))
)
$table = "| Metrica | A sin motor | B con motor | Cambio |`n|---|---|---|---|`n" + (($rows | ForEach-Object { "| $($_[0]) | $($_[1]) | $($_[2]) | $($_[3]) |" }) -join "`n")

$verdict = @()
if ($aa -and $bb) {
    $loss = - ($bb.Avg - $aa.Avg) / $aa.Avg * 100
    $verdict += $(if ($loss -le 5) { "OK    Perdida de FPS del juego: $([math]::Round([math]::Max($loss,0),1)) % (limite 5 %)" } else { "MAL   Perdida de FPS del juego: $([math]::Round($loss,1)) % (limite 5 %)" })
} else { $verdict += "?     No hay datos de PresentMon en A o B (mira los avisos de arriba)." }
if ($eng) {
    $verdict += $(if ([math]::Abs($eng.encoded_fps - $Fps) -le [math]::Max(1, $Fps * 0.01)) { "OK    Codificados $($eng.encoded_fps) fps (objetivo $Fps)" } else { "MAL   Codificados $($eng.encoded_fps) fps (objetivo $Fps)" })
    $verdict += $(if ($eng.slow_encodes_per_s -eq 0) { "OK    Encodes lentos: 0" } else { "MAL   Encodes lentos: $($eng.slow_encodes_per_s) por segundo (deberia ser 0)" })
} else { $verdict += "?     Sin lineas 'pipeline stats' del motor (la fase B debe durar >= 65 s)." }

$engTxt = if ($eng) {
    "- Capturados: $($eng.captured_fps) fps | codificados: $($eng.encoded_fps) fps | repetidos: $($eng.repeated_fps) fps | descartados: $($eng.dropped_fps) fps`n" +
    "- Encodes lentos/s: $($eng.slow_encodes_per_s) | skipped_slots/s: $($eng.skipped_slots_per_s) | bitrate: $($eng.kbps) kbps (promedio de $($eng.Lines) lineas de stats)`n" +
    "- P99 por etapa (ms): wait $($eng.wait_p99_ms) | copy $($eng.copy_p99_ms) | encode $($eng.encode_p99_ms)"
} else { "- Sin estadisticas del motor." }

$gpu = (Get-CimInstance Win32_VideoController | ForEach-Object { "$($_.Name) ($($_.DriverVersion))" }) -join '; '
$report = @"
# Benchmark OtomachiClips $stamp$(if ($DryRun) { ' (DRY RUN: datos falsos)' })

Juego: $Process | motor a $Fps fps | fuente $Source | fase A $Seconds s, fase B $secondsB s

$table

Motor (fase B)
- CPU del motor: $(Fmt $cpuPct) % de la maquina | RAM: $(Fmt $ramAvg) MB (max $(Fmt $ramMax))
$engTxt

Veredicto
$($verdict | ForEach-Object { "- $_" } | Out-String)
Equipo: $((Get-CimInstance Win32_Processor).Name); $gpu; Windows build $((Get-CimInstance Win32_OperatingSystem).BuildNumber)
Archivos: presentmon-A.csv, presentmon-B.csv, engine-faseB.log
"@
$report | Set-Content -Encoding utf8 (Join-Path $run 'resumen.md')
Write-Host ""
Write-Host $report
Write-Host "Carpeta: $run"
