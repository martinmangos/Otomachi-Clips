# Portable build: dist\OtomachiClips-portable\ (+ .zip) with the dashboard, the engine
# and OtomachiClips.bat. No installer; needs the WebView2 Runtime (included in Windows 11).
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
Set-Location $root

# cargo writes progress to stderr; only the exit code decides (function-local setting).
$oldPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
cargo build --release -p otomachi-engine -p otomachi-desktop
$ErrorActionPreference = $oldPref
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$out = Join-Path $root 'dist\OtomachiClips-portable'
New-Item -ItemType Directory -Force $out | Out-Null
# The dashboard starts otomachi-engine.exe from its own folder (engine_launcher.rs).
Copy-Item target\release\otomachi-desktop.exe, target\release\otomachi-engine.exe $out -Force

# Voces opcionales (scripts\import-sounds.ps1); sin ellas la app usa el sonido del sistema.
$sounds = Join-Path $root 'apps\otomachi-desktop\sounds'
if (Get-ChildItem $sounds -Filter *.wav -ErrorAction SilentlyContinue) {
    New-Item -ItemType Directory -Force (Join-Path $out 'sounds') | Out-Null
    Copy-Item (Join-Path $sounds '*.wav') (Join-Path $out 'sounds') -Force
}

@'
@echo off
rem OtomachiClips portable: opens the dashboard; it starts the engine if it is not running.
start "" "%~dp0otomachi-desktop.exe"
'@ | Set-Content -Encoding ascii (Join-Path $out 'OtomachiClips.bat')

$zip = Join-Path $root 'dist\OtomachiClips-portable.zip'
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip -Force
Write-Host "Portable: $out"
Write-Host "Zip:      $zip"
