# Runs the repeatable benchmark (ADR-035, benchmarks/README.md). A borderless
# window covers part of the primary screen and loads the GPU while it runs.
# Real games are measured with scripts\benchmark.ps1 instead.
param(
    [Parameter(Mandatory)]
    [ValidateSet('Smoke', 'Quick')]
    [string]$Profile,
    # Engine of the version to compare against (condition C).
    [string]$PreviousEngine,
    [int]$Repetitions,
    [string]$Out
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$cargoBin;$env:Path"
}
if (-not $env:OTOMACHI_FFMPEG_DIR -and -not (Get-Command ffprobe -ErrorAction SilentlyContinue)) {
    $winget = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages'
    $found = Get-ChildItem "$winget\Gyan.FFmpeg*\ffmpeg-*\bin\ffprobe.exe" -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $found) {
        Write-Error 'FFmpeg not found: install it (winget install Gyan.FFmpeg) or set OTOMACHI_FFMPEG_DIR.' -ErrorAction Continue
        exit 2
    }
    $env:OTOMACHI_FFMPEG_DIR = $found.DirectoryName
}

cargo build --release -p otomachi-bench -p otomachi-engine -p otomachi-gpu-workload
if ($LASTEXITCODE -ne 0) { exit 2 }

if (-not $Out) {
    $Out = Join-Path $root ('target\bench\{0:yyyyMMdd-HHmmss}-{1}' -f (Get-Date), $Profile.ToLowerInvariant())
}
$arguments = @('run', "benchmarks\scenarios\$($Profile.ToLowerInvariant()).toml", '--out', $Out)
if ($PreviousEngine) { $arguments += @('--previous-engine', (Resolve-Path $PreviousEngine).Path) }
if ($Repetitions -gt 0) { $arguments += @('--repetitions', "$Repetitions") }

& (Join-Path $root 'target\release\otomachi-bench.exe') @arguments
exit $LASTEXITCODE
