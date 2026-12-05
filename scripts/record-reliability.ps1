<#
.SYNOPSIS
    Registra recursos por proceso durante una sesión de juego, con salida local acotada.
.DESCRIPTION
    No inicia ni detiene la captura. Detecta los reemplazos del engine por PID y hora
    de arranque. Puede incluir el proceso de un juego o una carga de laboratorio por PID.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateRange(1,4320)][int]$Minutes = 60,
    [ValidateRange(1,120)][int]$IntervalSeconds = 15,
    [int]$ProcessId,
    [string]$Phase = 'gameplay'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$folder = New-Item -ItemType Directory -Path $OutDir
$running = [Diagnostics.Stopwatch]::StartNew()
$utcStart = [DateTimeOffset]::UtcNow
$commit = git -C $root rev-parse HEAD
$worktreeChanged = [bool](git -C $root status --porcelain)
$scope = @{ 'otomachi-engine' = 'engine'; 'otomachi-engine-gpu' = 'engine'; 'OtomachiClips' = 'dashboard' }
$bios = $null
$graphics = @()
try {
    $bios = (Get-CimInstance Win32_Processor -Property Name).Name
    $graphics = @(Get-CimInstance Win32_VideoController -Property Name,DriverVersion,CurrentHorizontalResolution,CurrentVerticalResolution |
        Select-Object Name,DriverVersion,CurrentHorizontalResolution,CurrentVerticalResolution)
} catch {
    Write-Verbose "Información de hardware no disponible: $($_.Exception.Message)"
}
[ordered]@{
    session = [guid]::NewGuid().ToString('N')
    utc_start = $utcStart.ToString('o')
    commit = $commit
    worktree_changed = $worktreeChanged
    os = [Environment]::OSVersion.Version.ToString()
    processor = $bios
    graphics = $graphics
    power_scheme = (powercfg /getactivescheme | Out-String).Trim()
    requested_minutes = $Minutes
    interval_s = $IntervalSeconds
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $folder.FullName 'session.json')

$file = Join-Path $folder.FullName 'resources.csv'
$previous = @{}
$maxSamples = [math]::Ceiling(($Minutes * 60) / $IntervalSeconds)
for ($i = 0; $i -le $maxSamples; $i++) {
    $elapsed = $running.Elapsed.TotalSeconds
    $next = @{}
    $processes = @(Get-Process -Name ($scope.Keys | ForEach-Object { $_ }) -ErrorAction SilentlyContinue)
    if ($ProcessId) {
        $processes += @(Get-Process -Id $ProcessId -ErrorAction SilentlyContinue |
            Where-Object { !$scope.ContainsKey($_.ProcessName) })
    }
    foreach ($process in $processes) {
        try {
            $process.Refresh()
            $role = if ($scope.ContainsKey($process.ProcessName)) { $scope[$process.ProcessName] } else { 'workload' }
            $started = $process.StartTime.ToUniversalTime().ToString('o')
            $identity = "$($process.Id)/$started"
            $cpu = $process.TotalProcessorTime.TotalSeconds
            $last = $previous[$identity]
            $next[$identity] = @{ Cpu = $cpu; Elapsed = $elapsed }
            [pscustomobject]@{
                utc = [DateTimeOffset]::UtcNow.ToString('o')
                elapsed_s = [math]::Round($elapsed, 3)
                phase = $Phase
                role = $role
                pid = $process.Id
                process_start = $started
                interval_s = $IntervalSeconds
                private_mib = [math]::Round($process.PrivateMemorySize64 / 1MB, 3)
                working_set_mib = [math]::Round($process.WorkingSet64 / 1MB, 3)
                handles = $process.HandleCount
                threads = $process.Threads.Count
                cpu_core_pct = if ($last -and $elapsed -gt $last.Elapsed) {
                    [math]::Round(($cpu - $last.Cpu) / ($elapsed - $last.Elapsed) * 100, 3)
                }
            } | Export-Csv -LiteralPath $file -NoTypeInformation -Append
        } catch {
            Write-Verbose "Proceso inaccesible o finalizado durante la muestra: $($_.Exception.Message)"
        } finally {
            $process.Dispose()
        }
    }
    $previous = $next
    if ($running.Elapsed.TotalMinutes -ge $Minutes) { break }
    $delay = [math]::Max(0, ($i + 1) * $IntervalSeconds - $running.Elapsed.TotalSeconds)
    if ($i -lt $maxSamples) { Start-Sleep -Seconds $delay }
}
Write-Host "Resultados locales en $($folder.FullName)"
