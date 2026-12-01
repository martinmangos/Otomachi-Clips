<#
.SYNOPSIS
    Measures the memory of otomachi-engine in several scenarios (read-only: no product code changes).

.DESCRIPTION
    For each scenario the engine is started with a throw-away config, library folder and pipe
    (OTOMACHI_CONFIG / OTOMACHI_DB / OTOMACHI_PIPE plus --config / --output-dir / --pipe), so the
    user's config.toml and clip library are never touched. The script samples working set, private
    working set, private bytes, commit, threads and handles at startup, at 30 s and once the replay
    buffer is full (replay + 15 s), reads the buffer state over IPC (GetEngineStatus) and writes one
    CSV per scenario plus a summary table.

.EXAMPLE
    .\scripts\measure-engine-memory.ps1                 # all scenarios, ~16 min
    .\scripts\measure-engine-memory.ps1 -Scenarios real,no-audio
    .\scripts\measure-engine-memory.ps1 -List           # show the scenario names
#>
[CmdletBinding()]
param(
    [string]$Engine = "",
    [string[]]$Scenarios = @(),
    [string]$OutRoot = (Join-Path $env:TEMP "otoclips-mem"),
    [switch]$List
)

$ErrorActionPreference = "Stop"
$script:runId = Get-Date -Format "HHmmss"

$repo = Split-Path -Parent $PSScriptRoot
if (-not $Engine) { $Engine = Join-Path $repo "target\release\otomachi-engine.exe" }
if (-not (Test-Path $Engine)) { throw "engine not found: $Engine (run: cargo build --release -p otomachi-engine)" }

$all = @(    @{ Name = "1-simulated";  Args = @("--simulated");                    Env = @{};                          Replay = 60;  Fill = 60 },
    @{ Name = "2-real";       Args = @();                                 Env = @{};                          Replay = 60;  Fill = 75 },
    @{ Name = "3-no-audio";   Args = @("--no-audio");                     Env = @{};                          Replay = 60;  Fill = 75 },
    @{ Name = "4-mft";        Args = @();                                 Env = @{ OTOMACHI_NVENC_SDK = "0" }; Replay = 60; Fill = 75 },
    @{ Name = "5-cpu-path";   Args = @();                                 Env = @{ OTOMACHI_GPU_PATH = "0" };  Replay = 60; Fill = 75 },
    # The product clamps replay to 60 s both when loading config and via IPC; this
    # scenario asks for 300 s on purpose to expose that limit (the engine logs 60).
    @{ Name = "6-replay-300"; Args = @();                                 Env = @{};                          Replay = 300; Fill = 315 },
    @{ Name = "7-software";   Args = @("--allow-software-encoder");       Env = @{};                          Replay = 60;  Fill = 75; Encoder = "software:h264" }
)

if ($List) { $all | ForEach-Object { $_.Name }; return }

# `powershell.exe -File ... -Scenarios 2-real,4-mft` binds one string; split it.
$Scenarios = @($Scenarios | ForEach-Object { $_ -split ',' })
if (-not $Scenarios) { $Scenarios = $all.Name }
$selected = $all | Where-Object { $Scenarios -contains $_.Name }
if (-not $selected) { throw "no known scenario in: $($Scenarios -join ', ')" }

# ─── IPC (framing: [u32 BE length][JSON], see crates/otomachi-ipc) ───────────

function Invoke-EngineIpc {
    param([string]$PipeName, [string]$MessageJson, [int]$TimeoutMs = 5000)
    $pipe = [System.IO.Pipes.NamedPipeClientStream]::new(".", $PipeName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $pipe.Connect($TimeoutMs)
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($MessageJson)
        $header = [BitConverter]::GetBytes([uint32]$bytes.Length)
        [Array]::Reverse($header)
        $pipe.Write($header, 0, 4)
        $pipe.Write($bytes, 0, $bytes.Length)
        $pipe.Flush()

        $len = [byte[]]::new(4)
        $read = 0
        while ($read -lt 4) { $n = $pipe.Read($len, $read, 4 - $read); if ($n -le 0) { throw "pipe closed" }; $read += $n }
        [Array]::Reverse($len)
        $size = [BitConverter]::ToUInt32($len, 0)
        $body = [byte[]]::new($size)
        $read = 0
        while ($read -lt $size) { $n = $pipe.Read($body, $read, $size - $read); if ($n -le 0) { throw "pipe closed" }; $read += $n }
        return ([System.Text.Encoding]::UTF8.GetString($body) | ConvertFrom-Json)
    }
    finally { $pipe.Dispose() }
}

function Get-MemoryBreakdown([int]$ProcId) {
    # VMMap is not installed here, so the committed pages are grouped with
    # VirtualQueryEx (MEM_PRIVATE / MEM_MAPPED / MEM_IMAGE).
    if (-not ("MemWalk" -as [type])) {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class MemWalk {
    [StructLayout(LayoutKind.Sequential)]
    public struct MBI {
        public IntPtr BaseAddress;
        public IntPtr AllocationBase;
        public uint AllocationProtect;
        public IntPtr RegionSize;
        public uint State;
        public uint Protect;
        public uint Type;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern UIntPtr VirtualQueryEx(IntPtr handle, IntPtr address, out MBI info, UIntPtr length);
    [DllImport("kernel32.dll")]
    public static extern bool CloseHandle(IntPtr handle);
}
"@
    }
    $handle = [MemWalk]::OpenProcess(0x0410, $false, $ProcId)   # QUERY_INFORMATION | VM_READ
    if ($handle -eq [IntPtr]::Zero) { return $null }
    $private = [int64]0; $mapped = [int64]0; $image = [int64]0; $reserved = [int64]0; $regions = 0
    try {
        $size = [UIntPtr]::new([System.Runtime.InteropServices.Marshal]::SizeOf([type][MemWalk+MBI]))
        $addr = [IntPtr]::Zero
        while ($true) {
            $mbi = New-Object MemWalk+MBI
            $got = [MemWalk]::VirtualQueryEx($handle, $addr, [ref]$mbi, $size)
            if ($got.ToUInt64() -eq 0) { break }
            $regions++
            $region = $mbi.RegionSize.ToInt64()
            if ($mbi.State -eq 0x1000) {           # MEM_COMMIT
                switch ($mbi.Type) {
                    0x20000 { $private += $region }
                    0x40000 { $mapped += $region }
                    0x1000000 { $image += $region }
                }
            } elseif ($mbi.State -eq 0x2000) { $reserved += $region }
            $next = $mbi.BaseAddress.ToInt64() + $region
            if ($next -le $addr.ToInt64()) { break }
            $addr = [IntPtr]::new($next)
        }
    }
    finally { [void][MemWalk]::CloseHandle($handle) }
    [pscustomobject]@{
        private_commit = $private
        mapped_commit  = $mapped
        image_commit   = $image
        reserved       = $reserved
        regions        = $regions
    }
}

function Get-EngineStatus([string]$PipeName) {
    try {
        $reply = Invoke-EngineIpc -PipeName $PipeName -MessageJson '{"sequence_id":1,"message_type":"GetEngineStatus"}'
        return $reply.message_type.EngineStatusResponse
    }
    catch { return $null }
}

function Save-FullReplay([string]$PipeName, [int]$Seconds, [string]$Name) {
    $msg = '{"sequence_id":2,"message_type":{"SaveReplay":{"name":"' + $Name + '","duration_seconds":' + $Seconds + ',"source":"ui"}}}'
    try { return (Invoke-EngineIpc -PipeName $PipeName -MessageJson $msg -TimeoutMs 60000).message_type.ReplaySaved }
    catch { return $null }
}

function Stop-EngineGracefully([string]$PipeName, [System.Diagnostics.Process]$Proc) {
    try { [void](Invoke-EngineIpc -PipeName $PipeName -MessageJson '{"sequence_id":3,"message_type":"ShutdownEngine"}' -TimeoutMs 3000) } catch { }
    if (-not $Proc.WaitForExit(5000)) { try { $Proc.Kill() } catch { } }
}

# ─── Sampling ───────────────────────────────────────────────────────────────

function Get-MemorySample([int]$ProcId) {
    $p = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
    if (-not $p) { return $null }
    $cim = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcId"
    $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$ProcId"
    [pscustomobject]@{
        # Get-Process reports the .NET counters directly: WorkingSet64, PrivateMemorySize64.
        WorkingSet        = [int64]$p.WorkingSet64
        WorkingSetPrivate = if ($perf) { [int64]$perf.WorkingSetPrivate } else { $null }
        PrivateBytes      = [int64]$p.PrivateMemorySize64
        Commit            = if ($cim) { [int64]$cim.PageFileUsage * 1024 } else { $null } # KB -> bytes
        VirtualBytes      = [int64]$p.VirtualMemorySize64
        Threads           = [int]$p.Threads.Count
        Handles           = [int]$p.HandleCount
        PeakWorkingSet    = [int64]$p.PeakWorkingSet64
    }
}

# VMMap is not installed on this machine: use the Process performance counters instead.
# The counter set is localized ("Proceso" on Spanish Windows), so try both names.
function Get-ProcessCounters([int]$ProcId) {
    $pairs = @(
        @{ Key = "Working_Set_Private"; En = "Working Set - Private"; Es = "Espacio de trabajo - Privado" },
        @{ Key = "Private_Bytes";       En = "Private Bytes";         Es = "Bytes privados" },
        @{ Key = "Pool_Nonpaged_Bytes"; En = "Pool Nonpaged Bytes";   Es = "Bytes de bloque no paginado" },
        @{ Key = "Pool_Paged_Bytes";    En = "Pool Paged Bytes";      Es = "Bytes de bloque paginado" },
        @{ Key = "Commit_Bytes";        En = "Bytes Committed";       Es = "Bytes del archivo de paginación" }
    )
    $obj = [ordered]@{}
    foreach ($p in $pairs) {
        $obj[$p.Key] = $null
        foreach ($counter in @("\Process(otomachi-engine*)\$($p.En)", "\Proceso(otomachi-engine*)\$($p.Es)")) {
            try {
                $sample = Get-Counter -Counter $counter -ErrorAction Stop
                $obj[$p.Key] = [int64](($sample.CounterSamples | Measure-Object -Property CookedValue -Maximum).Maximum)
                break
            }
            catch { }
        }
    }
    return [pscustomobject]$obj
}

function Invoke-Scenario($scenario) {
    $name = $scenario.Name
    $dir = Join-Path $OutRoot $name
    New-Item -ItemType Directory -Force -Path $dir, (Join-Path $dir "clips") | Out-Null
    $configPath = Join-Path $dir "config.toml"
    $pipeName = "otomachi-mem-$name-$script:runId"
    $pipeFull = "\\.\pipe\$pipeName"

    $lines = @("replay_duration_seconds = $($scenario.Replay)")
    if ($scenario.Encoder) { $lines += "video_encoder = `"$($scenario.Encoder)`"" }
    # No BOM: a BOM makes Serde/TOML ignore the first key, silently keeping replay=60.
    [IO.File]::WriteAllText($configPath, (($lines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))

    $saved = @{}
    foreach ($k in @("OTOMACHI_CONFIG", "OTOMACHI_DB", "OTOMACHI_PIPE", "OTOMACHI_NVENC_SDK", "OTOMACHI_GPU_PATH")) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k)
    }
    $env:OTOMACHI_CONFIG = $configPath
    $env:OTOMACHI_DB = Join-Path $dir "clips\clips.db"
    $env:OTOMACHI_PIPE = $pipeName
    foreach ($k in $scenario.Env.Keys) { Set-Item -Path "env:$k" -Value $scenario.Env[$k] }

    $argv = @("--config", $configPath, "--pipe", $pipeFull, "--output-dir", (Join-Path $dir "clips"), "--source", "monitor:0") + $scenario.Args
    $logOut = Join-Path $dir "stdout.log"
    $proc = Start-Process -FilePath $Engine -ArgumentList $argv -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $logOut -RedirectStandardError (Join-Path $dir "stderr.log")

    $rows = @()
    $start = Get-Date
    $status30 = $null
    $statusFull = $null
    $fullSeen = $false
    try {
        while ($true) {
            $elapsed = ((Get-Date) - $start).TotalSeconds
            if ($proc.HasExited) { Write-Warning "${name}: engine exited at t=$([math]::Round($elapsed,1)) s"; break }
            # Cheap per-sample read (Get-Process); the CIM/WMI counters are only
            # queried at the checkpoints: they enumerate every process and take seconds.
            $p = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
            if (-not $p) { break }
            $row = [pscustomobject]@{
                t_s           = [math]::Round($elapsed, 1)
                working_set   = [int64]$p.WorkingSet64
                ws_private    = $null
                private_bytes = [int64]$p.PrivateMemorySize64
                commit        = $null
                virtual_bytes = [int64]$p.VirtualMemorySize64
                threads       = [int]$p.Threads.Count
                handles       = [int]$p.HandleCount
                buffer_pct    = $null
                engine_state  = $null
            }
            $checkpoint = ($rows.Count -eq 0) -or ($elapsed -ge 25 -and -not $status30) -or ($elapsed -ge $scenario.Fill -and -not $fullSeen)
            if ($checkpoint) {
                $mem = Get-MemorySample $proc.Id
                if ($mem) {
                    $row.ws_private = $mem.WorkingSetPrivate
                    $row.commit = $mem.Commit
                }
            }
            $rows += $row
            if ($elapsed -ge 25 -and -not $status30) {
                $s = Get-EngineStatus $pipeName
                if ($s) {
                    $status30 = $s
                    $row.buffer_pct = $s.buffer_usage_percent
                    $row.engine_state = $s.state
                }
            }
            if ($elapsed -ge $scenario.Fill -and -not $fullSeen) {
                $s = Get-EngineStatus $pipeName
                if ($s) {
                    $statusFull = $s
                    $row.buffer_pct = $s.buffer_usage_percent
                    $row.engine_state = $s.state
                    if ($scenario.Name -like "1-*" -or $s.buffer_usage_percent -ge 99.0) { $fullSeen = $true }
                }
            }
            if ($elapsed -ge ($scenario.Fill + 20)) { break }
            Start-Sleep -Seconds 2
        }

        # Exact payload of the buffer: save the whole window and read the MP4 size.
        $clipInfo = $null
        $breakdown = $null
        if ($proc.HasExited -eq $false) {
            $breakdown = Get-MemoryBreakdown $proc.Id
            $counters = Get-ProcessCounters $proc.Id
            $before = Get-MemorySample $proc.Id
            $clipInfo = Save-FullReplay -PipeName $pipeName -Seconds $scenario.Replay -Name "memprobe"
            Start-Sleep -Seconds 2
            $after = Get-MemorySample $proc.Id
            if ($clipInfo -and (Test-Path $clipInfo.path)) {
                $clipInfo | Add-Member -NotePropertyName bytes -NotePropertyValue (Get-Item $clipInfo.path).Length
            }
            if ($before -and $after) {
                $rows += [pscustomobject]@{
                    t_s = [math]::Round((((Get-Date) - $start).TotalSeconds), 1)
                    working_set = $after.WorkingSet; ws_private = $after.WorkingSetPrivate
                    private_bytes = $after.PrivateBytes; commit = $after.Commit
                    virtual_bytes = $after.VirtualBytes; threads = $after.Threads
                    handles = $after.Handles; buffer_pct = $null; engine_state = "after-save"
                }
            }
        }
    }
    finally {
        Stop-EngineGracefully -PipeName $pipeName -Proc $proc
        foreach ($k in $saved.Keys) {
            if ($null -eq $saved[$k]) { Remove-Item -Path "env:$k" -ErrorAction SilentlyContinue }
            else { Set-Item -Path "env:$k" -Value $saved[$k] }
        }
    }

    $csv = Join-Path $dir "samples.csv"
    $rows | Export-Csv -Path $csv -NoTypeInformation

    $logPath = Join-Path $dir "logs\engine.log"
    $stats = @()
    if (Test-Path $logPath) {
        $stats = @(Select-String -Path $logPath -Pattern "pipeline stats" | ForEach-Object { $_.Line })
    }
    $kbps = $null
    if ($stats.Count -gt 0) {
        $m = [regex]::Match($stats[-1], 'kbps="?([0-9.]+)"?')
        if ($m.Success) { $kbps = [double]$m.Groups[1].Value }
    }
    $backend = $null
    if (Test-Path $logPath) {
        $b = Select-String -Path $logPath -Pattern 'backend="?[a-z0-9-]+' | Select-Object -Last 1
        if ($b) { $backend = [regex]::Match($b.Line, 'backend="?([a-z0-9-]+)"?').Groups[1].Value }
    }

    $startup = $rows | Where-Object { $_.t_s -le 4 } | Select-Object -First 1
    $t30 = $rows | Sort-Object { [math]::Abs($_.t_s - 30) } | Select-Object -First 1
    $full = $rows | Where-Object { $_.t_s -ge $scenario.Fill -and $_.t_s -lt ($scenario.Fill + 6) } | Select-Object -First 1
    if (-not $full) { $full = $rows | Where-Object { $_.engine_state -ne "after-save" } | Select-Object -Last 1 }
    if (-not $startup) { $startup = $rows[0] }
    if (-not $t30) { $t30 = $rows[0] }
    $steady = $rows | Where-Object { $_.t_s -ge $scenario.Fill -and $_.engine_state -ne "after-save" }
    $peak = $rows | Where-Object { $_.engine_state -ne "after-save" } | Measure-Object -Property private_bytes -Maximum

    $summary = [pscustomobject]@{
        scenario         = $name
        args             = ($scenario.Args -join " ")
        env              = (($scenario.Env.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join " ")
        replay_s         = $scenario.Replay
        encoder_reported = if ($statusFull) { $statusFull.encoder } else { $null }
        backend_log      = $backend
        state_full       = if ($statusFull) { $statusFull.state } else { $null }
        buffer_pct_full  = if ($statusFull) { $statusFull.buffer_usage_percent } else { $null }
        kbps_log         = $kbps
        startup_ws       = $startup.working_set
        startup_wsp      = $startup.ws_private
        startup_private  = $startup.private_bytes
        startup_commit   = $startup.commit
        startup_threads  = $startup.threads
        startup_handles  = $startup.handles
        t30_ws           = $t30.working_set
        t30_wsp          = $t30.ws_private
        t30_private      = $t30.private_bytes
        t30_commit       = $t30.commit
        t30_threads      = $t30.threads
        t30_handles      = $t30.handles
        full_ws          = $full.working_set
        full_wsp         = $full.ws_private
        full_private     = $full.private_bytes
        full_commit      = $full.commit
        full_threads     = $full.threads
        full_handles     = $full.handles
        steady_private_mean = if ($steady) { [int]($steady | Measure-Object -Property private_bytes -Average).Average } else { $null }
        steady_ws_mean   = if ($steady) { [int]($steady | Measure-Object -Property working_set -Average).Average } else { $null }
        peak_private     = if ($peak) { $peak.Maximum } else { $null }
        buffer_est_bytes = if ($kbps) { [int64]($kbps * 1000 / 8 * $scenario.Replay) } else { $null }
        clip_mp4_bytes   = if ($clipInfo -and $clipInfo.PSObject.Properties["bytes"]) { $clipInfo.bytes } else { $null }
        bd_private       = if ($breakdown) { $breakdown.private_commit } else { $null }
        bd_image         = if ($breakdown) { $breakdown.image_commit } else { $null }
        bd_mapped        = if ($breakdown) { $breakdown.mapped_commit } else { $null }
        bd_reserved      = if ($breakdown) { $breakdown.reserved } else { $null }
        bd_regions       = if ($breakdown) { $breakdown.regions } else { $null }
        ctr_ws_private   = if ($counters) { $counters.Working_Set_Private } else { $null }
        ctr_private      = if ($counters) { $counters.Private_Bytes } else { $null }
        ctr_pool_np      = if ($counters) { $counters.Pool_Nonpaged_Bytes } else { $null }
        ctr_pool_paged   = if ($counters) { $counters.Pool_Paged_Bytes } else { $null }
        log              = $logPath
    }
    $summary | Export-Csv -Path (Join-Path $dir "summary.csv") -NoTypeInformation
    Write-Host ("[{0}] private full={1:N1} MB peak={2:N1} MB ws={3:N1} MB kbps={4} backend={5}" -f `
        $name, ($summary.full_private / 1MB), ($summary.peak_private / 1MB), ($summary.full_ws / 1MB), $kbps, $backend)
    return $summary
}

New-Item -ItemType Directory -Force -Path $OutRoot | Out-Null
$results = @()
foreach ($s in $selected) { $results += Invoke-Scenario $s }

$summaryPath = Join-Path $OutRoot "summary.csv"
$results | Export-Csv -Path $summaryPath -NoTypeInformation

$results | ForEach-Object {
    [pscustomobject]@{
        Scenario        = $_.scenario
        "Priv start MB" = [math]::Round($_.startup_private / 1MB, 1)
        "Priv 30s MB"   = [math]::Round($_.t30_private / 1MB, 1)
        "Priv full MB"  = [math]::Round($_.full_private / 1MB, 1)
        "Peak priv MB"  = [math]::Round($_.peak_private / 1MB, 1)
        "WS full MB"    = [math]::Round($_.full_ws / 1MB, 1)
        "WSP full MB"   = [math]::Round($_.full_wsp / 1MB, 1)
        Threads         = $_.full_threads
        Handles         = $_.full_handles
        Encoder         = $_.encoder_reported
        "kbps"          = $_.kbps_log
        "Clip MB"       = if ($_.clip_mp4_bytes) { [math]::Round($_.clip_mp4_bytes / 1MB, 1) } else { $null }
    }
} | Format-Table -AutoSize

Write-Host "CSVs and logs: $OutRoot"
