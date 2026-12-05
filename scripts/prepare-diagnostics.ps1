<#
.SYNOPSIS
    Inventaría herramientas de diagnóstico y, con -InstallSysinternals, prepara copias portátiles.
.DESCRIPTION
    Las copias se extraen de Sysinternals a target/tools/diagnostics. Se comprueba la firma
    Authenticode de Microsoft antes de conservar cada ejecutable x64. El inventario incluye
    versión y SHA-256. No ejecuta instaladores ni configura el sistema.
#>
[CmdletBinding()]
param([switch]$InstallSysinternals, [switch]$InstallDotNet)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$toolDir = Join-Path $root 'target/tools/diagnostics'
New-Item -ItemType Directory -Path $toolDir -Force | Out-Null

$sysinternals = @{
    'vmmap.exe' = @{ Archive = 'VMMap.zip'; Entry = 'vmmap64.exe' }
    'procexp.exe' = @{ Archive = 'ProcessExplorer.zip'; Entry = 'procexp64.exe' }
    'handle.exe' = @{ Archive = 'Handle.zip'; Entry = 'handle64.exe' }
}

function Install-PortableTool([string]$Name, [hashtable]$Download) {
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
        throw 'Las copias portátiles de este script son x64.'
    }
    $staging = Join-Path $toolDir ([guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $staging | Out-Null
    $archive = Join-Path $staging $Download.Archive
    Invoke-WebRequest -Uri "https://download.sysinternals.com/files/$($Download.Archive)" -OutFile $archive
    Add-Type -AssemblyName System.IO.Compression
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $entry = $zip.GetEntry($Download.Entry)
        if (!$entry) { throw "No se encontró $($Download.Entry) en $($Download.Archive)." }
        $executable = Join-Path $staging $Name
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $executable)
        $signature = Get-AuthenticodeSignature -LiteralPath $executable
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Microsoft Corporation') {
            throw "Firma de Microsoft inválida en $Name. Se conservó la descarga aislada en $staging."
        }
        $license = $zip.GetEntry('Eula.txt')
        if ($license) {
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($license, (Join-Path $toolDir "$Name-Eula.txt"), $true)
        }
        Move-Item -LiteralPath $executable -Destination (Join-Path $toolDir $Name) -Force
    } finally {
        $zip.Dispose()
    }
    Remove-Item -LiteralPath $archive
    Remove-Item -LiteralPath $staging
}

if ($InstallSysinternals) {
    foreach ($name in ($sysinternals.Keys | Sort-Object)) {
        Install-PortableTool $name $sysinternals[$name]
    }
}

if ($InstallDotNet) {
    $version = '10.0.750501'
    foreach ($package in 'dotnet-counters','dotnet-dump','dotnet-gcdump','dotnet-trace') {
        $exe = Join-Path $toolDir "$package.exe"
        if (Test-Path -LiteralPath $exe) {
            continue
        }
        dotnet tool install $package --tool-path $toolDir --version $version --source https://api.nuget.org/v3/index.json
        if ($LASTEXITCODE -ne 0) { throw "No se pudo instalar $package." }
    }
}

$presentMon = Get-ChildItem -LiteralPath (Split-Path $toolDir) -Filter 'PresentMon-*-x64.exe' -File |
    Select-Object -First 1
$commands = @(
    'wpr.exe', 'wpa.exe', 'windbg.exe', 'appverif.exe', 'ffmpeg.exe', 'ffprobe.exe',
    'dotnet-counters.exe', 'dotnet-dump.exe', 'dotnet-gcdump.exe', 'dotnet-trace.exe', 'PerfView.exe'
) + ($sysinternals.Keys | Sort-Object)
$inventory = foreach ($name in $commands + @('PresentMon')) {
    $portable = Join-Path $toolDir $name
    $path = if (Test-Path -LiteralPath $portable -PathType Leaf) { $portable }
        elseif ($name -eq 'PresentMon') { $presentMon.FullName }
        else { (Get-Command $name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Path }
    if (!$path -and $name -eq 'windbg.exe') {
        $sdk = Join-Path "${env:ProgramFiles(x86)}" 'Windows Kits/10/Debuggers/x64/windbg.exe'
        if (Test-Path -LiteralPath $sdk -PathType Leaf) { $path = $sdk }
    }
    [pscustomobject]@{
        Tool = $name
        Available = [bool]$path
        Version = if ($path) { (Get-Item -LiteralPath $path).VersionInfo.FileVersion }
        Sha256 = if ($path) { (Get-FileHash -LiteralPath $path).Hash }
    }
}
$inventory | Export-Csv -LiteralPath (Join-Path $toolDir 'inventory.csv') -NoTypeInformation
$inventory | Format-Table Tool, Available, Version -AutoSize
