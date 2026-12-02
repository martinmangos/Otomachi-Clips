# Records presents with PresentMon (ADR-043). Only the signed PresentMon program
# runs elevated, through the usual Windows prompt (it shows "Intel Corporation");
# no script does. It records for a fixed time and ends by itself: a program
# without elevation cannot stop it earlier. Run from a normal PowerShell; it
# returns once PresentMon is recording.
param(
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][ValidateRange(10, 7200)][int]$Seconds,
    # Other programs to record besides ours, such as the game being measured.
    [ValidatePattern('^[\w .()-]+\.exe$')][string[]]$AlsoProcess = @(),
    # Another name lets a second recording run beside one that is still going.
    [ValidatePattern('^[\w-]+$')][string]$SessionName = 'OtomachiBench'
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$results = Join-Path $root 'benchmarks\results'
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
if (-not $Out.StartsWith($results + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw "the output folder must be inside $results"
}
New-Item -ItemType Directory -Force $Out | Out-Null
$csv = Join-Path $Out 'presentmon.csv'
if (Test-Path $csv) { throw "$csv already exists" }

# PresentMon 2.6.0, console build, from github.com/GameTechDev/PresentMon.
$presentMon = Join-Path $root 'target\tools\PresentMon-2.6.0-x64.exe'
$expected = 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af'
if ((Get-FileHash $presentMon).Hash -ne $expected) { throw 'PresentMon hash differs' }
$signature = Get-AuthenticodeSignature $presentMon
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Intel Corporation') {
    throw "PresentMon signature is $($signature.Status)"
}

$arguments = @('--session_name', $SessionName, '--stop_existing_session')
$watched = @('gpu-workload.exe', 'otomachi-engine.exe', 'obs64.exe', 'dwm.exe') + $AlsoProcess
foreach ($name in $watched) {
    $arguments += '--process_name', "`"$name`""
}
$arguments += @(
    # CPU start times as raw performance-counter values: the clock the
    # workload's frame log and Windows Graphics Capture use.
    '--qpc_time', '--track_gpu_video',
    # Whether a present is copied between adapters, and which display showed it.
    '--track_hybrid_present', '--write_display_metadata',
    # Larger than the default so a saturated PC does not drop events.
    '--set_circular_buffer_size', '8192',
    '--output_file', "`"$csv`"", '--no_console_stats',
    '--timed', "$Seconds", '--terminate_after_timed'
)
try {
    $process = Start-Process $presentMon -ArgumentList $arguments -Verb RunAs -WindowStyle Minimized -PassThru
} catch {
    Write-Error "The elevation was not granted: $_" -ErrorAction Continue
    exit 2
}
# The CSV appears with the first present; the desktop presents within seconds.
$deadline = (Get-Date).AddSeconds(30)
while (-not (Test-Path $csv) -and (Get-Date) -lt $deadline -and -not $process.HasExited) {
    Start-Sleep -Milliseconds 500
}
if (-not (Test-Path $csv)) {
    $state = if ($process.HasExited) { "it exited" } else { "it is running but has written nothing" }
    Write-Error "PresentMon is not recording: $state" -ErrorAction Continue
    exit 1
}
"PresentMon is recording to $csv for $Seconds s"
exit 0
