<#
.SYNOPSIS
    Genera el instalador de OtomachiClips (dashboard WinUI 3 + motor) con Velopack.

.DESCRIPTION
    1. Compila otomachi-engine en release.
    2. Publica el dashboard con Native AOT (incluye el motor y las voces a su lado).
    3. Empaqueta con vpk (herramienta local de .NET, ver apps/otomachi-winui/.config).

    Salida: apps/otomachi-winui/releases/ (Setup.exe, zip portable y paquete de actualización),
    o la carpeta de -OutputDir. No instala ni publica nada.

    Velopack instala por usuario en %LOCALAPPDATA%\OtomachiClips.Desktop (el id del paquete).

.PARAMETER SignParams
    Argumentos de signtool para firmar los ejecutables (vpk --signParams), por ejemplo
    '/n "Mi certificado" /fd sha256 /tr http://timestamp.digicert.com /td sha256'.
    Sin él no se firma nada.

.EXAMPLE
    pwsh -File scripts\build-installer.ps1
.EXAMPLE
    pwsh -File scripts\build-installer.ps1 -Version 0.3.0
#>
[CmdletBinding()]
param(
    [string]$Version = '0.2.0',
    [string]$OutputDir = '',
    [string]$SignParams = ''
)

$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$WinUi = Join-Path $Root 'apps\otomachi-winui'
$Publish = Join-Path $WinUi 'publish\app'
$Releases = if ($OutputDir) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir) } else { Join-Path $WinUi 'releases' }
$PackId = 'OtomachiClips.Desktop'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
# Native AOT localiza el enlazador con vswhere.
$env:Path += ";${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer"
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'

function Assert-Exit([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "Paso fallido: $Step (exit code $LASTEXITCODE)" }
}

Push-Location $Root
try {
    Write-Host '==> [1/3] Compilando otomachi-engine (release)'
    cargo build --release -p otomachi-engine
    Assert-Exit 'cargo build --release -p otomachi-engine'

    Set-Location $WinUi
    Write-Host '==> [2/3] Publicando el dashboard (Native AOT)'
    if (Test-Path $Publish) { Remove-Item -Recurse -Force $Publish }
    dotnet publish src/OtomachiClips.App -c Release -o $Publish -p:Version=$Version
    Assert-Exit 'dotnet publish'
    foreach ($required in 'OtomachiClips.exe', 'OtomachiClips.pri', 'otomachi-engine.exe', 'otomachi-engine-gpu.exe', 'sounds') {
        if (-not (Test-Path (Join-Path $Publish $required))) { throw "Falta $required en la publicación" }
    }

    Write-Host '==> [3/3] Empaquetando con Velopack'
    dotnet tool restore
    Assert-Exit 'dotnet tool restore'
    $sign = if ($SignParams) { @('--signParams', $SignParams) } else { @() }
    dotnet vpk pack @sign `
        --packId $PackId `
        --packVersion $Version `
        --packTitle 'OtomachiClips' `
        --packAuthors 'OtomachiClips' `
        --packDir $Publish `
        --mainExe 'OtomachiClips.exe' `
        --icon (Join-Path $WinUi 'src\OtomachiClips.App\Assets\AppIcon.ico') `
        --framework vcredist143-x64 `
        --exclude '.*\.pdb' `
        --outputDir $Releases
    Assert-Exit 'vpk pack'

    Get-ChildItem $Releases -File | Where-Object Name -match 'Setup\.exe$|Portable\.zip$' |
        ForEach-Object { '{0}  ({1:N1} MB)' -f $_.FullName, ($_.Length / 1MB) }
}
finally {
    Pop-Location
}
