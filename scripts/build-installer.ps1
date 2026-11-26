<#
.SYNOPSIS
    Genera el instalador NSIS de OtomachiClips (dashboard + motor como sidecar).

.DESCRIPTION
    1. Compila otomachi-engine en release.
    2. Copia el binario a apps/otomachi-desktop/binaries/otomachi-engine-x86_64-pc-windows-msvc.exe
       (nombre exigido por Tauri para `externalBin`).
    3. Comprueba `cargo tauri`; si no existe, lo instala con `cargo install tauri-cli --version "^2" --locked`.
    4. Ejecuta `cargo tauri build --bundles nsis` con el overlay tauri.installer.conf.json.
       Tauri descarga NSIS automáticamente la primera vez (%LOCALAPPDATA%\tauri\NSIS).
    5. Copia el instalador resultante a dist/ y muestra ruta y tamaño.

    No instala nada en el sistema.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$Root        = Split-Path -Parent $PSScriptRoot
$Triple      = 'x86_64-pc-windows-msvc'
$DesktopDir  = Join-Path $Root 'apps\otomachi-desktop'
$BinariesDir = Join-Path $DesktopDir 'binaries'
$Overlay     = Join-Path $DesktopDir 'tauri.installer.conf.json'
$NsisDir     = Join-Path $Root 'target\release\bundle\nsis'
$DistDir     = Join-Path $Root 'dist'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}

# Los comandos nativos no lanzan excepción con ErrorActionPreference=Stop: se comprueba $LASTEXITCODE.
function Assert-Exit([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "Paso fallido: $Step (exit code $LASTEXITCODE)" }
}

Push-Location $Root
try {
    Write-Host '==> [1/5] Compilando otomachi-engine (release)'
    cargo build --release -p otomachi-engine
    Assert-Exit 'cargo build --release -p otomachi-engine'

    Write-Host '==> [2/5] Copiando sidecar a apps\otomachi-desktop\binaries'
    $EngineExe = Join-Path $Root 'target\release\otomachi-engine.exe'
    if (-not (Test-Path $EngineExe)) { throw "No existe $EngineExe tras la compilación" }
    New-Item -ItemType Directory -Force -Path $BinariesDir | Out-Null
    $Sidecar = Join-Path $BinariesDir "otomachi-engine-$Triple.exe"
    Copy-Item -Force -Path $EngineExe -Destination $Sidecar
    Write-Host "    $Sidecar ($([math]::Round((Get-Item $Sidecar).Length / 1MB, 2)) MB)"

    Write-Host '==> [3/5] Comprobando tauri-cli'
    cmd /c "cargo tauri --version >nul 2>&1"
    if ($LASTEXITCODE -ne 0) {
        Write-Host '    cargo tauri no encontrado; instalando tauri-cli ^2 (tarda varios minutos)'
        cargo install tauri-cli --version "^2" --locked
        Assert-Exit 'cargo install tauri-cli'
    }
    cargo tauri --version
    Assert-Exit 'cargo tauri --version'

    Write-Host '==> [4/5] Generando instalador NSIS'
    Push-Location $DesktopDir
    try {
        cargo tauri build --bundles nsis --config $Overlay
        Assert-Exit 'cargo tauri build --bundles nsis'
    }
    finally {
        Pop-Location
    }

    Write-Host '==> [5/5] Copiando instalador a dist\'
    $Setup = Get-ChildItem -Path $NsisDir -Filter '*-setup.exe' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $Setup) { throw "No se encontró ningún *-setup.exe en $NsisDir" }

    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $Installer = Join-Path $DistDir $Setup.Name
    Copy-Item -Force -Path $Setup.FullName -Destination $Installer

    $SizeMb = [math]::Round((Get-Item $Installer).Length / 1MB, 2)
    Write-Host ''
    Write-Host "Instalador: $Installer"
    Write-Host "Tamaño:     $SizeMb MB"
}
finally {
    Pop-Location
}
