# Starts elevated-trace.ps1 through the Windows elevation prompt and waits until
# it is recording. Run it from a normal (not elevated) PowerShell.
param(
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][ValidateRange(5, 3600)][int]$Seconds,
    [switch]$Wpr
)
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'elevated-trace.ps1'
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
New-Item -ItemType Directory -Force $Out | Out-Null
Remove-Item (Join-Path $Out 'stop.request'), (Join-Path $Out 'dump.request') -ErrorAction SilentlyContinue
$arguments = @('-NoProfile', '-File', "`"$script`"", '-Out', "`"$Out`"", '-Seconds', "$Seconds")
if ($Wpr) { $arguments += '-Wpr' }
try {
    Start-Process (Get-Process -Id $PID).Path -Verb RunAs -ArgumentList $arguments -WindowStyle Minimized
} catch {
    Write-Error "The elevation was not granted: $_" -ErrorAction Continue
    exit 2
}
$log = Join-Path $Out 'elevated.log'
$deadline = (Get-Date).AddSeconds(60)
while ((Get-Date) -lt $deadline) {
    if ((Test-Path $log) -and (Select-String -Path $log -Pattern ' ready: | error: ' -Quiet)) { break }
    Start-Sleep -Milliseconds 500
}
if (-not (Test-Path $log)) { Write-Error 'the elevated recorder never started' -ErrorAction Continue; exit 2 }
Get-Content $log
if (Select-String -Path $log -Pattern ' error: ' -Quiet) { exit 1 }
