<#
.SYNOPSIS
    Synthetic heavy-game A/B benchmark for OtomachiClips (read-only: no product code changes).

.DESCRIPTION
    Builds the engine and the game_load example, calibrates the shader load once,
    then runs each scenario with a throw-away config, library, pipe and clip folder
    (OTOMACHI_CONFIG / OTOMACHI_DB / OTOMACHI_PIPE). The user's config.toml,
    Pictures/Videos folder and APPDATA are never used. Writes resumen.md, results.csv,
    engine logs and clip stats under %TEMP%\otoclips-bench\<timestamp>.

.EXAMPLE
    .\scripts\bench-game-load.ps1
    .\scripts\bench-game-load.ps1 -Scenarios prio-on,prio-off
    .\scripts\bench-game-load.ps1 -List
#>
[CmdletBinding()]
param(
    [string[]]$Scenarios = @(),
    [string]$OutRoot = (Join-Path $env:TEMP 'otoclips-bench'),
    [switch]$List
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
$repo = Split-Path -Parent $PSScriptRoot
$engine = Join-Path $repo 'target\release\otomachi-engine.exe'
$example = Join-Path $repo 'target\release\examples\game_load.exe'
$ffprobe = $null
$ffmpeg = $null

$all = @(
    @{ Name = 'prio-on';       Fps = 120; Priority = '1'; Cap = 0; Env = @{} },
    @{ Name = 'prio-off';      Fps = 120; Priority = '0'; Cap = 0; Env = @{} },
    @{ Name = 'prio-on-60fps'; Fps = 60;  Priority = '1'; Cap = 0; Env = @{} },
    @{ Name = 'depth1-120';    Fps = 120; Priority = '1'; Cap = 0; Env = @{ OTOMACHI_NVENC_DEPTH = '1' } },
    @{ Name = 'depth3-120';    Fps = 120; Priority = '1'; Cap = 0; Env = @{} }
)

if ($List) { $all | ForEach-Object { $_.Name }; return }
$Scenarios = @($Scenarios | ForEach-Object { $_ -split ',' })
if (-not $Scenarios) { $Scenarios = $all.Name }
$selected = $all | Where-Object { $Scenarios -contains $_.Name }
if (-not $selected) { throw "no known scenario in: $($Scenarios -join ', ')" }

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$run = Join-Path $OutRoot $stamp
New-Item -ItemType Directory -Force -Path $run | Out-Null

# -- cleanup registry ---------------------------------------------------------
$script:launched = @()
$script:envSaved = @{}
foreach ($key in @('OTOMACHI_CONFIG', 'OTOMACHI_DB', 'OTOMACHI_PIPE', 'OTOMACHI_GPU_PRIORITY', 'OTOMACHI_NVENC_DEPTH')) {
    $script:envSaved[$key] = [Environment]::GetEnvironmentVariable($key)
}

function Stop-Tracked {
    foreach ($proc in $script:launched) {
        if ($proc -and -not $proc.HasExited) {
            try { $proc.Kill() } catch { }
        }
    }
    foreach ($proc in $script:launched) {
        if ($proc) { try { $proc.Dispose() } catch { } }
    }
    $script:launched = @()
}

function Restore-Env {
    foreach ($key in $script:envSaved.Keys) {
        if ($null -eq $script:envSaved[$key]) {
            Remove-Item "env:$key" -ErrorAction SilentlyContinue
        } else {
            Set-Item "env:$key" -Value $script:envSaved[$key]
        }
    }
}

# -- IPC: [u32 BE length][JSON], see crates/otomachi-ipc ----------------------
function Invoke-EngineIpc {
    param([string]$PipeName, [string]$MessageJson, [int]$TimeoutMs = 5000)
    $pipe = [System.IO.Pipes.NamedPipeClientStream]::new('.', $PipeName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $pipe.Connect($TimeoutMs)
        $bytes = [Text.Encoding]::UTF8.GetBytes($MessageJson)
        $header = [BitConverter]::GetBytes([uint32]$bytes.Length)
        [Array]::Reverse($header)
        $pipe.Write($header, 0, 4)
        $pipe.Write($bytes, 0, $bytes.Length)
        $pipe.Flush()
        $len = [byte[]]::new(4)
        $read = 0
        while ($read -lt 4) {
            $n = $pipe.Read($len, $read, 4 - $read)
            if ($n -le 0) { throw 'pipe closed' }
            $read += $n
        }
        [Array]::Reverse($len)
        $size = [BitConverter]::ToUInt32($len, 0)
        $body = [byte[]]::new($size)
        $read = 0
        while ($read -lt $size) {
            $n = $pipe.Read($body, $read, $size - $read)
            if ($n -le 0) { throw 'pipe closed' }
            $read += $n
        }
        return ([Text.Encoding]::UTF8.GetString($body) | ConvertFrom-Json)
    } finally { $pipe.Dispose() }
}

function Save-ReplayClip([string]$PipeName, [int]$Seconds, [string]$Name) {
    $msg = '{"sequence_id":2,"message_type":{"SaveReplay":{"name":"' + $Name + '","duration_seconds":' + $Seconds + ',"source":"ui"}}}'
    try {
        return (Invoke-EngineIpc -PipeName $PipeName -MessageJson $msg -TimeoutMs 60000).message_type.ReplaySaved
    } catch {
        Write-Warning "SaveReplay($Name) failed: $_"
        return $null
    }
}

function Stop-EngineGracefully([string]$PipeName, $Proc) {
    try { [void](Invoke-EngineIpc -PipeName $PipeName -MessageJson '{"sequence_id":3,"message_type":"ShutdownEngine"}' -TimeoutMs 3000) } catch { }
    if ($Proc -and -not $Proc.HasExited -and -not $Proc.WaitForExit(5000)) { try { $Proc.Kill() } catch { } }
}

# -- measurement helpers ------------------------------------------------------
function Get-Gpu3D([int]$ProcId) {
    try {
        $sample = Get-Counter -Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop
        $values = @($sample.CounterSamples | Where-Object { $_.InstanceName -like "*pid_${ProcId}_*engtype_3d*" } | ForEach-Object { [double]$_.CookedValue })
        if ($values.Count) { return [math]::Round(($values | Measure-Object -Maximum).Maximum, 1) }
    } catch { }
    return $null
}

function Get-GpuGlobal {
    $cmd = Get-Command nvidia-smi -ErrorAction SilentlyContinue
    if (-not $cmd) { return $null }
    try {
        $v = (& nvidia-smi --query-gpu=utilization.gpu --format=csv,noheader,nounits 2>$null | Select-Object -First 1).Trim()
        if ($v -match '^\d+$') { return [int]$v }
    } catch { }
    return $null
}

function Get-GeneratorFps([string]$Stdout, [int]$FromByte = 0) {
    if (-not (Test-Path $Stdout)) { return $null }
    # The generator may still hold the file open for writing.
    $stream = [IO.File]::Open($Stdout, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
    try {
        $reader = New-Object IO.StreamReader($stream)
        try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
    if ($FromByte -gt 0 -and $FromByte -lt $text.Length) { $text = $text.Substring($FromByte) }
    $values = @([regex]::Matches($text, 'presents/s: ([0-9.]+)') | ForEach-Object { [double]::Parse($_.Groups[1].Value, $inv) })
    if (-not $values.Count) { return $null }
    return [math]::Round(($values | Measure-Object -Average).Average, 1)
}

function Get-EngineStats([string]$LogPath) {
    if (-not (Test-Path $LogPath)) { return $null }
    $lines = @(Get-Content $LogPath | Where-Object { $_ -match 'pipeline stats' } | ForEach-Object { $_ -replace '\x1b\[[0-9;]*m', '' })
    if (-not $lines.Count) { return $null }
    $o = @{ Lines = $lines.Count }
    foreach ($key in @('captured_fps', 'encoded_fps', 'repeated_fps', 'dropped_fps', 'slow_encodes_per_s', 'skipped_slots_per_s', 'kbps', 'wait_p50_ms', 'wait_p99_ms', 'copy_p50_ms', 'copy_p99_ms', 'encode_p50_ms', 'encode_p99_ms')) {
        $values = @($lines | ForEach-Object { if ($_ -match "$key=`"?([0-9.]+)") { [double]::Parse($Matches[1], $inv) } })
        $o[$key] = if ($values.Count) { [math]::Round(($values | Measure-Object -Average).Average, 2) } else { $null }
    }
    return [pscustomobject]$o
}

function Analyze-Clip([string]$Path, [int]$TargetFps) {
    $result = [ordered]@{ frames = $null; fps = $null; gaps = $null; max_gap_ms = $null; duplicates = $null }
    if (-not $ffprobe -or -not (Test-Path $Path)) { return [pscustomobject]$result }
    $raw = & $ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 $Path 2>$null
    $pts = @($raw | ForEach-Object { $v = 0.0; if ([double]::TryParse(($_ -split ',')[0].Trim(), [Globalization.NumberStyles]::Float, $inv, [ref]$v)) { $v } } | Sort-Object)
    if ($pts.Count -ge 2) {
        $span = $pts[-1] - $pts[0]
        $avg = $span / ($pts.Count - 1)
        $result.frames = $pts.Count
        $result.fps = if ($avg -gt 0) { [math]::Round(1 / $avg, 2) } else { $null }
        $gaps = 0
        $max = 0.0
        for ($i = 1; $i -lt $pts.Count; $i++) {
            $delta = $pts[$i] - $pts[$i - 1]
            if ($delta -gt 1.5 * $avg) { $gaps++; if ($delta -gt $max) { $max = $delta } }
        }
        $result.gaps = $gaps
        $result.max_gap_ms = [math]::Round($max * 1000, 1)
    }
    if ($ffmpeg) {
        $oldPref = $ErrorActionPreference
        $ErrorActionPreference = 'Continue' # ffmpeg writes stats to stderr
        $out = & $ffmpeg -hide_banner -i $Path -vf mpdecimate -an -f null - 2>&1 | Out-String
        $ErrorActionPreference = $oldPref
        $frameMatches = @([regex]::Matches($out, 'frame=\s*(\d+)'))
        if ($frameMatches.Count) {
            $after = [int]$frameMatches[-1].Groups[1].Value
            if ($result.frames) { $result.duplicates = [math]::Max(0, $result.frames - $after) }
        }
    }
    return [pscustomobject]$result
}

function Start-Tracked([string]$File, [string[]]$Argv, [string]$Stdout = '', [string]$Stderr = '', [bool]$Hidden = $false) {
    $procArgs = @{}
    if ($Stdout) { $procArgs.RedirectStandardOutput = $Stdout }
    if ($Stderr) { $procArgs.RedirectStandardError = $Stderr }
    if ($Hidden) { $procArgs.WindowStyle = 'Hidden' }
    $proc = Start-Process -FilePath $File -ArgumentList $Argv -PassThru @procArgs
    $script:launched += $proc
    return $proc
}

function Wait-WithGpuSamples($Proc, [int]$Seconds) {
    $samples = @()
    for ($i = 0; $i -lt $Seconds; $i++) {
        if ($Proc.HasExited) { break }
        Start-Sleep -Seconds 1
        $v = Get-Gpu3D $Proc.Id
        if ($null -ne $v) { $samples += $v }
    }
    return $samples
}

function Fmt($v) { if ($null -eq $v) { '-' } else { "$v" } }

# -- build --------------------------------------------------------------------
try {
    Write-Host 'Building engine and game_load (release)...'
    Push-Location $repo
    $oldPref = $ErrorActionPreference
    try {
        # cargo writes progress to stderr; PowerShell 5.1 turns that into an error under 'Stop'.
        $ErrorActionPreference = 'Continue'
        & cargo build --release -p otomachi-engine 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "cargo build engine failed ($LASTEXITCODE)" }
        & cargo build --release -p otomachi-capture-win --example game_load 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "cargo build game_load failed ($LASTEXITCODE)" }
    } finally { $ErrorActionPreference = $oldPref; Pop-Location }
    if (-not (Test-Path $engine) -or -not (Test-Path $example)) { throw 'build outputs missing' }

    $pm = Get-Command ffprobe -ErrorAction SilentlyContinue
    if ($pm) { $ffprobe = $pm.Source } else { Write-Warning 'ffprobe not in PATH; skipping packet analysis' }
    $fm = Get-Command ffmpeg -ErrorAction SilentlyContinue
    if ($fm) { $ffmpeg = $fm.Source }

    # A running desktop/engine would compete for the GPU: close it for the test.
    $desktop = @(Get-Process -Name 'OtomachiClips', 'otomachi-engine' -ErrorAction SilentlyContinue)
    if ($desktop.Count) {
        Write-Host "Closing $($desktop.Count) running OtomachiClips process(es) for the benchmark."
        $desktop | Stop-Process -Force
        Start-Sleep -Seconds 2
    }

    # -- calibrate once -----------------------------------------------------
    $calDir = Join-Path $run 'calibrate'
    New-Item -ItemType Directory -Force -Path $calDir | Out-Null
    $calOut = Join-Path $calDir 'stdout.log'
    $calErr = Join-Path $calDir 'stderr.log'
    $calProc = Start-Tracked $example @('--calibrate', '--seconds', '1') $calOut $calErr
    if (-not $calProc.WaitForExit(90000)) { throw 'calibration timed out' }
    $calText = [IO.File]::ReadAllText($calOut)
    $match = [regex]::Match($calText, 'CALIBRATED_LOAD=(\d+)')
    if (-not $match.Success) { throw "calibration did not print CALIBRATED_LOAD: $calText" }
    $load = [int]$match.Groups[1].Value
    Write-Host "Calibrated load=$load"

    # -- reference: generator alone, 30 s ----------------------------------
    $refDir = Join-Path $run 'reference'
    New-Item -ItemType Directory -Force -Path $refDir | Out-Null
    $refOut = Join-Path $refDir 'stdout.log'
    $refProc = Start-Tracked $example @('--load', "$load", '--seconds', '30') $refOut (Join-Path $refDir 'stderr.log')
    Start-Sleep -Seconds 2
    $refGpu = @(Wait-WithGpuSamples $refProc 25) + @(Get-GpuGlobal)
    $refFps = Get-GeneratorFps $refOut
    if (-not $refProc.HasExited -and -not $refProc.WaitForExit(15000)) { $refProc.Kill() }
    Write-Host ("Reference (no engine): generator {0} presents/s, GPU 3D max {1} %" -f (Fmt $refFps), (($refGpu | Measure-Object -Maximum).Maximum))

    # -- scenarios ----------------------------------------------------------
    $results = @()
    foreach ($scenario in $selected) {
        $name = $scenario.Name
        $dir = Join-Path $run $name
        New-Item -ItemType Directory -Force -Path $dir, (Join-Path $dir 'clips') | Out-Null
        $cfg = Join-Path $dir 'config.toml'
        $clips = Join-Path $dir 'clips'
        $pipeName = "otomachi-gameload-$name-$stamp"
        $pipeFull = "\\.\pipe\$pipeName"
        $logPath = Join-Path $dir 'logs\engine.log'

        $lines = @(
            'replay_duration_seconds = 15',
            "target_fps = $($scenario.Fps)",
            'target_bitrate_kbps = 60000',
            'quality_preset = "personalizado"',
            'capture_source_id = "monitor:0"',
            'encoding_resolution = "1920x1080"',
            'output_resolution = "native"',
            'video_codec = "h264"',
            'system_audio_enabled = true',
            'mic_enabled = false',
            'replay_enabled = true'
        )
        # UTF-8 without BOM (a BOM makes TOML ignore the first key).
        [IO.File]::WriteAllText($cfg, (($lines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))

        $env:OTOMACHI_CONFIG = $cfg
        $env:OTOMACHI_DB = Join-Path $clips 'clips.db'
        $env:OTOMACHI_PIPE = $pipeName
        $env:OTOMACHI_GPU_PRIORITY = $scenario.Priority
        Remove-Item 'env:OTOMACHI_NVENC_DEPTH' -ErrorAction SilentlyContinue
        foreach ($key in $scenario.Env.Keys) { Set-Item "env:$key" -Value $scenario.Env[$key] }

        $genArgs = @('--load', "$load", '--seconds', '100')
        if ($scenario.Cap -gt 0) { $genArgs += @('--fps-cap', "$($scenario.Cap)") }
        $genOut = Join-Path $dir 'generator.out'
        $gen = Start-Tracked $example $genArgs $genOut (Join-Path $dir 'generator.err')
        Start-Sleep -Seconds 5
        $mark = 0
        if (Test-Path $genOut) { $mark = (Get-Item $genOut).Length }

        $engArgs = @('--config', $cfg, '--pipe', $pipeFull, '--output-dir', $clips, '--source', 'monitor:0', '--no-hotkey')
        $eng = Start-Tracked $engine $engArgs (Join-Path $dir 'engine.out') (Join-Path $dir 'engine.err') $true
        Start-Sleep -Seconds 4
        if ($eng.HasExited) { Write-Warning "${name}: engine exited at startup; check $dir\engine.err" }
        Write-Host "[$name] generator + engine recording for 75 s..."
        $gpuSamples = @(Wait-WithGpuSamples $gen 75) + @(Get-GpuGlobal)

        $clipPaths = @()
        $reply1 = Save-ReplayClip $pipeName 15 'clip1'
        $reply2 = Save-ReplayClip $pipeName 15 'clip2'
        $clipPaths = @()
        foreach ($reply in @($reply1, $reply2)) {
            if ($reply -and $reply.path) {
                # IPC returns the .clip sidecar; the video is its .mp4 sibling.
                $clipPaths += [string]($reply.path -replace '\.clip$', '.mp4')
            }
        }
        $stats = Get-EngineStats $logPath
        $genFps = Get-GeneratorFps $genOut $mark
        Stop-EngineGracefully $pipeName $eng
        if (-not $gen.HasExited -and -not $gen.WaitForExit(8000)) { try { $gen.Kill() } catch { } }

        $clipsInfo = @()
        $i = 0
        foreach ($clip in $clipPaths) {
            $i++
            $info = Analyze-Clip -Path "$clip" -TargetFps $scenario.Fps
            if ($clip -and (Test-Path -LiteralPath $clip)) {
                $file = Get-Item -LiteralPath $clip
                $mb = [math]::Round([double]$file.Length / 1048576.0, 1)
                $info | Add-Member -NotePropertyName name -NotePropertyValue "clip$i"
                $info | Add-Member -NotePropertyName mb -NotePropertyValue $mb
            }
            $clipsInfo += $info
        }

        $row = [ordered]@{
            scenario = $name
            fps_setting = $scenario.Fps
            gpu_priority = $scenario.Priority
            game_fps_cap = $scenario.Cap
            load = $load
            captured_fps = if ($stats) { $stats.captured_fps } else { $null }
            encoded_fps = if ($stats) { $stats.encoded_fps } else { $null }
            skipped_per_s = if ($stats) { $stats.skipped_slots_per_s } else { $null }
            slow_per_s = if ($stats) { $stats.slow_encodes_per_s } else { $null }
            repeated_fps = if ($stats) { $stats.repeated_fps } else { $null }
            dropped_fps = if ($stats) { $stats.dropped_fps } else { $null }
            wait_p50_ms = if ($stats) { $stats.wait_p50_ms } else { $null }
            encode_p50_ms = if ($stats) { $stats.encode_p50_ms } else { $null }
            wait_p99_ms = if ($stats) { $stats.wait_p99_ms } else { $null }
            copy_p99_ms = if ($stats) { $stats.copy_p99_ms } else { $null }
            encode_p99_ms = if ($stats) { $stats.encode_p99_ms } else { $null }
            kbps = if ($stats) { $stats.kbps } else { $null }
            stats_lines = if ($stats) { $stats.Lines } else { 0 }
            generator_fps = $genFps
            gpu3d_max = if ($gpuSamples.Count) { ($gpuSamples | Where-Object { $_ -is [double] } | Measure-Object -Maximum).Maximum } else { $null }
            clip1_frames = $clipsInfo[0].frames
            clip1_fps = $clipsInfo[0].fps
            clip1_gaps = $clipsInfo[0].gaps
            clip1_max_gap_ms = $clipsInfo[0].max_gap_ms
            clip1_duplicates = $clipsInfo[0].duplicates
            clip2_frames = $clipsInfo[1].frames
            clip2_fps = $clipsInfo[1].fps
            clip2_gaps = $clipsInfo[1].gaps
            clip2_max_gap_ms = $clipsInfo[1].max_gap_ms
            clip2_duplicates = $clipsInfo[1].duplicates
            log = $logPath
        }
        $results += [pscustomobject]$row
        Write-Host ("[{0}] captured {1} encoded {2} skipped {3} generator {4}" -f $name, (Fmt $row.captured_fps), (Fmt $row.encoded_fps), (Fmt $row.skipped_per_s), (Fmt $row.generator_fps))
    }

    $results | Export-Csv -Path (Join-Path $run 'results.csv') -NoTypeInformation

    $header = '| Scenario | captured | encoded | repeated | dropped | skipped/s | slow/s | wait p50 | wait p99 | copy p99 | encode p50 | encode p99 | kbps | game fps | GPU3D % | clip frames | clip fps | gaps | max gap ms | dup |'
    $sep = '|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|'
    $rows = @($results | ForEach-Object {
        "| $($_.scenario) | $(Fmt $_.captured_fps) | $(Fmt $_.encoded_fps) | $(Fmt $_.repeated_fps) | $(Fmt $_.dropped_fps) | $(Fmt $_.skipped_per_s) | $(Fmt $_.slow_per_s) | $(Fmt $_.wait_p50_ms) | $(Fmt $_.wait_p99_ms) | $(Fmt $_.copy_p99_ms) | $(Fmt $_.encode_p50_ms) | $(Fmt $_.encode_p99_ms) | $(Fmt $_.kbps) | $(Fmt $_.generator_fps) | $(Fmt $_.gpu3d_max) | $(Fmt $_.clip1_frames) | $(Fmt $_.clip1_fps) | $(Fmt $_.clip1_gaps) | $(Fmt $_.clip1_max_gap_ms) | $(Fmt $_.clip1_duplicates) |"
    })
    $gpuName = (Get-CimInstance Win32_VideoController | Select-Object -First 1).Name
    $refMax = if ($refGpu.Count) { ($refGpu | Where-Object { $_ -is [double] } | Measure-Object -Maximum).Maximum } else { $null }
    $report = @"
# Synthetic heavy-game benchmark - $stamp

Config: 1920x1080 monitor:0, H.264, 60000 kbps configured, replay 15 s, system audio on.
Shader load calibrated once: $load (target >= 155 presents/s; generator $refFps presents/s alone, GPU 3D max $(Fmt $refMax) %).
GPU: $gpuName. ffprobe: $(if ($ffprobe) { 'yes' } else { 'no' }); ffmpeg: $(if ($ffmpeg) { 'yes' } else { 'no' }).

$header
$sep
$($rows -join "`n")

Each scenario ran 5 s of generator warm-up, 75 s of engine capture and two 15 s SaveReplay clips.
Log lines are averaged per scenario; clip metrics are for clip1 (see results.csv for clip2).
"@
    [IO.File]::WriteAllText((Join-Path $run 'resumen.md'), $report, [Text.UTF8Encoding]::new($false))
    Write-Host ''
    Write-Host $report
    Write-Host "Folder: $run"
} catch {
    Write-Host "FAILED at line $($_.InvocationInfo.ScriptLineNumber): $_"
    Write-Host $_.ScriptStackTrace
    throw
} finally {
    Stop-Tracked
    Restore-Env
}
