# Logs temperatures, power limits and throttling every few seconds while a
# benchmark runs, without administrator rights, and stops the benchmark if a
# hardware limit is reached (ADR-043). Nothing is changed: no clocks, voltages,
# fans or power limits.
#
# NVIDIA: nvidia-smi, whose "T.Limit" is the margin to the GPU's own limit.
# CPU: on ASUS PCs, its temperature (Get-CpuTemperature.ps1, ADR-049). The test
# CPU's maximum is 100 C and its laptop holds it at 95 C under full load, so the
# default limit is 97 C. Elsewhere the column stays empty; with -RequireCpu that
# stops the benchmark too.
# Windows: the thermal zone's passive limit and throttle reasons, and the
# processor's performance limit and package power (Energy Meter). The thermal
# zone temperature is logged but not trusted: on the test laptop it stayed at
# 27.9 C with the processor drawing 120 W. The processor's own protection stays
# as it is; this watch only ends the load.
param(
    [Parameter(Mandatory)][string]$Out,
    [ValidateRange(2, 60)][int]$Every = 5,
    # Process names to stop (with their children, by their job objects) on a limit.
    [string[]]$Stop = @('otomachi-bench'),
    [ValidateRange(0, 20)][int]$GpuMarginCelsius = 3,
    # For another CPU, a few degrees under its maximum.
    [ValidateRange(60, 100)][int]$CpuLimitCelsius = 97,
    # For long or unattended heavy loads: without a CPU temperature, stop.
    [switch]$RequireCpu,
    # A file whose creation ends the watch.
    [string]$Until
)
$ErrorActionPreference = 'Stop'
$smi = (Get-Command nvidia-smi -ErrorAction SilentlyContinue).Source
$counters = '\Thermal Zone Information(*)\Temperature', '\Thermal Zone Information(*)\% Passive Limit',
    '\Thermal Zone Information(*)\Throttle Reasons', '\Processor Information(_Total)\% Processor Performance',
    '\Processor Information(_Total)\% Performance Limit', '\Processor Information(_Total)\Performance Limit Flags',
    '\Energy Meter(rapl_package0_pkg)\Power'
'time,zone_c,passive_limit,zone_throttle,cpu_performance,cpu_limit,cpu_limit_flags,cpu_package_w,cpu_c,gpu_c,gpu_margin_c,gpu_w,gpu_mhz,gpu_event_reasons,alert' |
    Set-Content $Out
$breaches = 0
while (-not ($Until -and (Test-Path $Until))) {
    $samples = (Get-Counter $counters -ErrorAction SilentlyContinue).CounterSamples
    $value = {
        param($name)
        $s = $samples | Where-Object { $_.Path -like "*\$name" } | Select-Object -First 1
        if ($s) { [math]::Round($s.CookedValue, 1) } else { '' }
    }
    $gpu = @('', '', '', '', '')
    if ($smi) {
        $fields = 'temperature.gpu,temperature.gpu.tlimit,power.draw,clocks.gr,clocks_throttle_reasons.active'
        $line = & $smi "--query-gpu=$fields" --format=csv,noheader,nounits
        if ($LASTEXITCODE -eq 0) { $gpu = ($line | Select-Object -First 1) -split ',\s*' }
    }
    $zone = & $value 'temperature'
    if ($zone -ne '') { $zone = [math]::Round($zone - 273.15, 1) }
    $passive = & $value '% passive limit'
    # Milliwatts; empty where Windows has no energy meter.
    $package = & $value 'energy meter(rapl_package0_pkg)\power'
    if ($package -ne '') { $package = [math]::Round($package / 1000, 1) }
    # Empty when it cannot be read; the watch itself must go on.
    $cpu = try { & "$PSScriptRoot\Get-CpuTemperature.ps1" 3>$null } catch { $null }
    $alert = ''
    $margin = 0.0
    if ([double]::TryParse($gpu[1], [ref]$margin) -and $margin -le $GpuMarginCelsius) {
        $alert = "gpu within $margin C of its limit"
    }
    if ($passive -ne '' -and $passive -lt 100) { $alert = "thermal zone passive limit $passive %" }
    if ($null -ne $cpu -and $cpu -ge $CpuLimitCelsius) { $alert = "cpu at $cpu C (limit $CpuLimitCelsius C)" }
    if ($null -eq $cpu -and $RequireCpu) { $alert = 'cpu temperature cannot be read' }
    "$(Get-Date -Format o),$zone,$passive,$(& $value 'throttle reasons'),$(& $value '% processor performance'),$(& $value '% performance limit'),$(& $value 'performance limit flags'),$package,$cpu,$($gpu -join ','),$alert" |
        Add-Content $Out
    # Two readings in a row: one glitch must not end a long run.
    $breaches = if ($alert) { $breaches + 1 } else { 0 }
    if ($breaches -ge 2) {
        "$(Get-Date -Format o) stopping $($Stop -join ', '): $alert" | Add-Content "$Out.stopped"
        Get-Process -Name $Stop -ErrorAction SilentlyContinue | Stop-Process -Force
        exit 3
    }
    Start-Sleep -Seconds $Every
}
exit 0
