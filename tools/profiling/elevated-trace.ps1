# The only part of the benchmarks that runs elevated (ADR-036): PresentMon and,
# if asked, Windows Performance Recorder, for a fixed time. It takes no
# commands: a file named dump.request in the output folder only makes it save
# the WPR buffer collected so far. Start it with Start-Trace.ps1, which asks for
# the elevation through the usual Windows prompt.
#Requires -RunAsAdministrator
param(
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][ValidateRange(5, 3600)][int]$Seconds,
    [switch]$Wpr
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$results = Join-Path $root 'benchmarks\results'
$Out = [IO.Path]::GetFullPath($Out)
if (-not $Out.StartsWith($results + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw "the output folder must be inside $results"
}
New-Item -ItemType Directory -Force $Out | Out-Null
$log = Join-Path $Out 'elevated.log'
function Write-Step([string]$text) {
    "$(Get-Date -Format o) $text" | Add-Content $log
}

# PresentMon 2.6.0, console build, from github.com/GameTechDev/PresentMon.
$presentMon = Join-Path $root 'target\tools\PresentMon-2.6.0-x64.exe'
$expected = 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af'
if ((Get-FileHash $presentMon).Hash -ne $expected) { throw 'PresentMon hash differs' }
$signature = Get-AuthenticodeSignature $presentMon
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Intel Corporation') {
    throw "PresentMon signature is $($signature.Status)"
}

$session = 'OtomachiBench'
$wpr = Join-Path $env:SystemRoot 'System32\wpr.exe'
$recording = $false
$dumps = 0
function Start-Recorder {
    # Memory mode: a circular buffer, nothing grows on disk until it is saved.
    & $wpr -start GeneralProfile -start GPU
    if ($LASTEXITCODE -ne 0) { throw "wpr -start failed ($LASTEXITCODE)" }
    $script:recording = $true
}
function Save-Recorder([string]$name) {
    & $wpr -stop (Join-Path $Out "$name.etl")
    $script:recording = $false
    Write-Step "saved $name.etl (exit $LASTEXITCODE)"
}

$arguments = @(
    '--session_name', $session, '--stop_existing_session',
    '--process_name', 'gpu-workload.exe', '--process_name', 'otomachi-engine.exe',
    '--process_name', 'dwm.exe', '--qpc_time', '--track_gpu_video',
    '--output_file', "`"$(Join-Path $Out 'presentmon.csv')`"",
    '--no_console_stats', '--timed', "$Seconds", '--terminate_after_timed'
)
try {
    if ($Wpr) { Start-Recorder }
    $process = Start-Process $presentMon -ArgumentList $arguments -PassThru -NoNewWindow
    Write-Step "ready: PresentMon $($process.Id) for $Seconds s, WPR $Wpr"
    $deadline = (Get-Date).AddSeconds($Seconds + 30)
    while (-not $process.HasExited -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $request = Join-Path $Out 'dump.request'
        if ($recording -and $dumps -lt 3 -and (Test-Path $request)) {
            Remove-Item $request -Force
            $dumps++
            Save-Recorder "dump-$dumps"
            Start-Recorder
        }
        if (Test-Path (Join-Path $Out 'stop.request')) { break }
    }
    if (-not $process.HasExited) {
        & $presentMon --session_name $session --terminate_existing_session | Out-Null
        $process.WaitForExit(15000) | Out-Null
    }
    Write-Step "PresentMon ended (exit $($process.ExitCode))"
    if ($recording) { Save-Recorder 'final' }
} catch {
    Write-Step "error: $_"
    throw
} finally {
    if ($recording) { & $wpr -cancel | Out-Null }
    Write-Step 'done'
}
