<#
.SYNOPSIS
    Mide arranque, captura activa y pausa en una biblioteca aislada.
.DESCRIPTION
    La prueba real mantiene video en memoria durante la captura y no guarda clips ni
    captura audio. La opción -Simulated prueba el guardado con paquetes inventados.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Engine,
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateRange(5,60)][int]$ReplaySeconds = 5,
    [ValidateRange(1,8)][int]$Cycles = 3,
    [ValidateRange(0,600)][int]$ContinuousSeconds = 0,
    [ValidateSet('default','power-saving','high-performance')][string]$Adapter = 'default',
    [string]$Source = 'primary',
    [switch]$Simulated
)

$ErrorActionPreference = 'Stop'
$executable = (Resolve-Path -LiteralPath $Engine).Path
$output = New-Item -ItemType Directory -Path $OutDir
$pipe = "otoclips-states-$([guid]::NewGuid().ToString('N'))"
$config = Join-Path $output.FullName 'config.toml'
$csv = Join-Path $output.FullName 'states.csv'
"replay_duration_seconds = $ReplaySeconds" | Set-Content -LiteralPath $config

function Send-Request($Message) {
    $connection = [IO.Pipes.NamedPipeClientStream]::new('.', $pipe, [IO.Pipes.PipeDirection]::InOut)
    try {
        $connection.Connect(15000)
        $json = @{sequence_id = 1; message_type = $Message} | ConvertTo-Json -Compress -Depth 5
        $body = [Text.Encoding]::UTF8.GetBytes($json)
        $header = [BitConverter]::GetBytes([Net.IPAddress]::HostToNetworkOrder([int]$body.Length))
        $connection.Write($header)
        $connection.Write($body)
        $connection.ReadExactly($header)
        $length = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($header, 0))
        if ($length -lt 1 -or $length -gt 16MB) { throw "Respuesta IPC de longitud $length." }
        $response = [byte[]]::new($length)
        $connection.ReadExactly($response)
        $value = ([Text.Encoding]::UTF8.GetString($response) | ConvertFrom-Json).message_type
        if ($value.ErrorResponse) { throw $value.ErrorResponse.message }
        return $value
    } finally {
        $connection.Dispose()
    }
}

function Save-Sample([string]$Phase, $Status) {
    $process.Refresh()
    [pscustomobject]@{
        phase = $Phase
        state = $Status.state
        fill_pct = $Status.buffer_usage_percent
        private_mib = [math]::Round($process.PrivateMemorySize64 / 1MB, 2)
        working_set_mib = [math]::Round($process.WorkingSet64 / 1MB, 2)
        peak_working_set_mib = [math]::Round($process.PeakWorkingSet64 / 1MB, 2)
        handles = $process.HandleCount
        threads = $process.Threads.Count
    } | Export-Csv -LiteralPath $csv -NoTypeInformation -Append
}

$options = @(
    '--pipe', "\\.\pipe\$pipe", '--no-hotkey', '--no-gpu-switching', '--no-autostart', '--no-audio',
    '--config', ('"' + $config + '"'), '--output-dir', ('"' + $output.FullName + '"')
)
if ($Simulated) { $options += '--simulated' }
else { $options += @('--capture-adapter', $Adapter, '--source', ('"' + $Source + '"')) }
$process = Start-Process $executable $options -WindowStyle Hidden -PassThru
try {
    Save-Sample 'startup_paused' (Send-Request 'GetEngineStatus').EngineStatusResponse
    if ($ContinuousSeconds) {
        $null = Send-Request 'StartReplay'
        for ($elapsed = 15; $elapsed -le $ContinuousSeconds; $elapsed += 15) {
            Start-Sleep -Seconds 15
            $status = (Send-Request 'GetEngineStatus').EngineStatusResponse
            if ($status.buffer_usage_percent -le 0) { throw 'La captura no produjo paquetes.' }
            Save-Sample "capture_${elapsed}s" $status
        }
    } else {
        foreach ($cycle in 1..$Cycles) {
            $null = Send-Request 'StartReplay'
            Start-Sleep -Seconds ($ReplaySeconds + 2)
            $status = (Send-Request 'GetEngineStatus').EngineStatusResponse
            if ($status.buffer_usage_percent -le 0) { throw 'La captura no produjo paquetes.' }
            Save-Sample "capture_$cycle" $status
            if ($Simulated) {
                $null = Send-Request @{SaveReplay = @{name = "fixture_$cycle"; duration_seconds = $ReplaySeconds}}
            }
            $null = Send-Request 'StopCapture'
            Start-Sleep -Seconds ($ReplaySeconds + 2)
            Save-Sample "paused_$cycle" (Send-Request 'GetEngineStatus').EngineStatusResponse
        }
    }
    $null = Send-Request 'ShutdownEngine'
    if (!$process.WaitForExit(20000) -or $process.ExitCode -ne 0) { throw 'El motor no cerró correctamente.' }
    [pscustomobject]@{
        Sha256 = (Get-FileHash -LiteralPath $executable).Hash
        Source = $Source
        Adapter = $Adapter
        ReplaySeconds = $ReplaySeconds
        Simulated = [bool]$Simulated
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $output.FullName 'build.json')
    Import-Csv -LiteralPath $csv | Format-Table -AutoSize
} finally {
    if (!$process.HasExited) { Stop-Process -Id $process.Id }
    $process.Dispose()
}
