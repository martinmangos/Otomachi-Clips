<#
.SYNOPSIS
  Benchmark inicial de OtomachiClips (spec §14). Mide el coste del motor por fases:
    A  sin OtomachiClips
    B  motor arrancado, replay parado (Ready, captura en pausa)
    C  replay activo (Capturing)
    D  replay activo + SaveReplay cada 10 s
  Por fase: CPU del motor (% de una máquina completa), memoria (working set),
  utilización del motor Video Encode de la GPU y, si se indica -GameProcess y
  -PresentMon, FPS y frametimes del juego.

.EXAMPLE
  .\scripts\benchmark.ps1 -Seconds 60
.EXAMPLE
  .\scripts\benchmark.ps1 -Seconds 120 -GameProcess "game.exe" -PresentMon "C:\tools\PresentMon.exe"

  El motor usa una configuración, carpeta de clips y pipe temporales: no toca
  la configuración ni la biblioteca del usuario. Ejecuta con el juego ya abierto
  si quieres medir su impacto en FPS.
#>
param(
    [int]$Seconds = 60,
    [string]$Engine = "$PSScriptRoot\..\target\release\otomachi-engine.exe",
    [string]$Source = "monitor:0",
    [string]$GameProcess = "",
    [string]$PresentMon = "",
    [string]$OutDir = "$PSScriptRoot\..\target\benchmark",
    # Tiempo para volver al juego: muchos juegos limitan los FPS sin foco.
    [int]$StartDelay = 0
)
$ErrorActionPreference = 'Stop'
if ($StartDelay -gt 0) { Write-Host "Empieza en $StartDelay s: pon el juego en primer plano."; Start-Sleep -Seconds $StartDelay }

$Engine = (Resolve-Path $Engine).Path
if ($PresentMon) {
    if (-not (Test-Path $PresentMon)) { throw "PresentMon no encontrado: $PresentMon" }
    $PresentMon = (Resolve-Path $PresentMon).Path
}
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$run = Join-Path $OutDir $stamp
New-Item -ItemType Directory -Force $run | Out-Null
$pipe = "\\.\pipe\otomachi-bench-$PID"
$cores = [Environment]::ProcessorCount

function Send-Ipc([string]$type, $body = $null) {
    # Framing: u32 big-endian length + JSON (crates/otomachi-ipc).
    $msgType = if ($null -eq $body) { $type } else { @{ $type = $body } }
    $json = @{ sequence_id = 1; message_type = $msgType } | ConvertTo-Json -Compress -Depth 5
    $bytes = [Text.Encoding]::UTF8.GetBytes($json)
    $len = [BitConverter]::GetBytes([uint32]$bytes.Length); [Array]::Reverse($len)
    $c = New-Object IO.Pipes.NamedPipeClientStream('.', $pipe.Substring(9), [IO.Pipes.PipeDirection]::InOut)
    try {
        $c.Connect(5000)
        $c.Write($len, 0, 4); $c.Write($bytes, 0, $bytes.Length); $c.Flush()
        $hdr = New-Object byte[] 4; $null = $c.Read($hdr, 0, 4); [Array]::Reverse($hdr)
        $n = [BitConverter]::ToUInt32($hdr, 0); $buf = New-Object byte[] $n; $got = 0
        while ($got -lt $n) { $got += $c.Read($buf, $got, $n - $got) }
        return ([Text.Encoding]::UTF8.GetString($buf) | ConvertFrom-Json)
    } finally { $c.Dispose() }
}

function Get-EncodeUtil {
    try {
        $s = (Get-Counter '\GPU Engine(*engtype_VideoEncode)\Utilization Percentage' -ErrorAction Stop).CounterSamples
        return [math]::Round(($s | Measure-Object CookedValue -Sum).Sum, 1)
    } catch { return $null }
}

function Measure-Phase([string]$name, $proc, [scriptblock]$tick = $null) {
    Write-Host "Fase $name ($Seconds s)..."
    $pm = $null
    if ($GameProcess -and $PresentMon) {
        $csv = Join-Path $run "presentmon-$name.csv"
        $pm = Start-Process $PresentMon -ArgumentList "--process_name `"$GameProcess`" --output_file `"$csv`" --timed $Seconds --terminate_after_timed --stop_existing_session --no_console_stats" -PassThru -WindowStyle Hidden
    }
    $cpu0 = if ($proc) { $proc.Refresh(); $proc.TotalProcessorTime.TotalSeconds } else { 0 }
    $t0 = Get-Date; $ws = @(); $enc = @()
    for ($i = 1; $i -le $Seconds; $i++) {
        Start-Sleep -Seconds 1
        if ($proc) { $proc.Refresh(); $ws += $proc.WorkingSet64 / 1MB }
        $e = Get-EncodeUtil; if ($null -ne $e) { $enc += $e }
        if ($tick) { & $tick $i }
    }
    $wall = ((Get-Date) - $t0).TotalSeconds
    $cpu = if ($proc) { $proc.Refresh(); ($proc.TotalProcessorTime.TotalSeconds - $cpu0) / $wall / $cores * 100 } else { $null }
    if ($pm) { $pm.WaitForExit(30000) | Out-Null }
    $fps = if ($pm) { Get-FrameStats $csv } else { $null }
    [pscustomobject]@{
        Fase          = $name
        CpuMotorPct   = if ($null -ne $cpu) { [math]::Round($cpu, 2) } else { '-' }
        RamMotorMB    = if ($ws) { [math]::Round(($ws | Measure-Object -Average).Average, 0) } else { '-' }
        RamMaxMB      = if ($ws) { [math]::Round(($ws | Measure-Object -Maximum).Maximum, 0) } else { '-' }
        VideoEncodePct = if ($enc) { [math]::Round(($enc | Measure-Object -Average).Average, 1) } else { '-' }
        FpsMedio      = if ($fps) { $fps.Avg } else { '-' }
        FrameP50ms    = if ($fps) { $fps.P50 } else { '-' }
        FrameP95ms    = if ($fps) { $fps.P95 } else { '-' }
        FrameP99ms    = if ($fps) { $fps.P99 } else { '-' }
        Low1PctFps    = if ($fps) { $fps.Low1 } else { '-' }
    }
}

function Get-FrameStats([string]$csv) {
    if (-not (Test-Path $csv)) { Write-Warning "PresentMon no genero $csv"; return $null }
    $rows = Import-Csv $csv
    $col = @('MsBetweenPresents', 'FrameTime') | Where-Object { $rows -and $rows[0].PSObject.Properties.Name -contains $_ } | Select-Object -First 1
    if (-not $col) { Write-Warning "CSV sin columna de frametime: $csv"; return $null }
    $ft = @($rows | ForEach-Object { [double]::Parse($_.$col, [Globalization.CultureInfo]::InvariantCulture) } | Where-Object { $_ -gt 0 } | Sort-Object)
    if ($ft.Count -lt 10) { return $null }
    $pct = { param($p) $ft[[math]::Min($ft.Count - 1, [int][math]::Floor($p * $ft.Count))] }
    # 1% low = FPS medio del 1% de frames mas lentos.
    $slow = $ft[[int][math]::Floor(0.99 * $ft.Count)..($ft.Count - 1)]
    [pscustomobject]@{
        Avg  = [math]::Round(1000 / ($ft | Measure-Object -Average).Average, 1)
        P50  = [math]::Round((& $pct 0.50), 2)
        P95  = [math]::Round((& $pct 0.95), 2)
        P99  = [math]::Round((& $pct 0.99), 2)
        Low1 = [math]::Round(1000 / ($slow | Measure-Object -Average).Average, 1)
    }
}

$results = @()
$results += Measure-Phase 'A' $null

$cfg = Join-Path $run 'config.toml'; $clips = Join-Path $run 'clips'
$engineArgs = @('--pipe', $pipe, '--config', $cfg, '--output-dir', $clips, '--source', $Source, '--no-autostart', '--no-hotkey')
$proc = Start-Process $Engine -ArgumentList $engineArgs -PassThru -WindowStyle Hidden `
    -RedirectStandardError (Join-Path $run 'engine.log') -RedirectStandardOutput (Join-Path $run 'engine.out')
try {
    Start-Sleep -Seconds 3
    $status = Send-Ipc 'GetEngineStatus'
    Write-Host "Motor: $($status.message_type.EngineStatusResponse | ConvertTo-Json -Compress)"
    $results += Measure-Phase 'B' $proc

    $null = Send-Ipc 'StartReplay'
    Start-Sleep -Seconds 3
    $results += Measure-Phase 'C' $proc

    $saves = [System.Collections.Generic.List[double]]::new()
    $results += Measure-Phase 'D' $proc {
        param($i)
        if ($i % 10 -eq 0) {
            $sw = [Diagnostics.Stopwatch]::StartNew()
            $r = Send-Ipc 'SaveReplay' @{ name = "bench-$i"; duration_seconds = 10 }
            $sw.Stop(); $saves.Add($sw.Elapsed.TotalMilliseconds)
            if ($r.message_type.ErrorResponse) { Write-Warning "SaveReplay: $($r.message_type.ErrorResponse.message)" }
        }
    }
    $final = Send-Ipc 'GetEngineStatus'
} finally {
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force }
}

$gpu = (Get-CimInstance Win32_VideoController | ForEach-Object { "$($_.Name) ($($_.DriverVersion))" }) -join '; '
$report = @"
# Benchmark OtomachiClips $stamp

- CPU: $((Get-CimInstance Win32_Processor).Name) ($cores hilos logicos)
- GPU: $gpu
- RAM: $([math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB,1)) GB
- Windows build: $((Get-CimInstance Win32_OperatingSystem).BuildNumber)
- Fuente: $Source; duracion por fase: $Seconds s; juego: $(if ($GameProcess) { $GameProcess } else { 'ninguno' })
- Estado final del motor: $($final.message_type.EngineStatusResponse | ConvertTo-Json -Compress)
- SaveReplay (ms, ida y vuelta IPC): $(if ($saves.Count) { ($saves | ForEach-Object { [math]::Round($_) }) -join ', ' } else { '-' })
- Clips: $(@(Get-ChildItem $clips -Filter *.mp4 -ErrorAction SilentlyContinue).Count) .mp4 en $clips

$($results | ConvertTo-Csv -NoTypeInformation | Out-String)
"@
# Pipeline counters logged every 60 s while capturing (captured_fps = real frames from WGC).
$stats = Get-Content (Join-Path $run 'engine.out') -ErrorAction SilentlyContinue |
    Select-String 'pipeline stats' | ForEach-Object { ($_.Line -replace '\x1b\[[0-9;]*m', '') }
$report += "`nPipeline stats:`n" + (($stats | ForEach-Object { "- $_" }) -join "`n") + "`n"
$report | Set-Content -Encoding utf8 (Join-Path $run 'report.md')
$results | Format-Table -AutoSize
Write-Host "Informe: $(Join-Path $run 'report.md')"
