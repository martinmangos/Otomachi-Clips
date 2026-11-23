# Portable build: dist\ClipCore-portable\ (+ .zip) with the dashboard, the engine
# and ClipCore.bat. No installer; needs the WebView2 Runtime (included in Windows 11).
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
Set-Location $root

cargo build --release -p clipcore-engine -p clipcore-desktop
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$out = Join-Path $root 'dist\ClipCore-portable'
New-Item -ItemType Directory -Force $out | Out-Null
# The dashboard starts clipcore-engine.exe from its own folder (engine_launcher.rs).
Copy-Item target\release\clipcore-desktop.exe, target\release\clipcore-engine.exe $out -Force

@'
@echo off
rem ClipCore portable: opens the dashboard; it starts the engine if it is not running.
start "" "%~dp0clipcore-desktop.exe"
'@ | Set-Content -Encoding ascii (Join-Path $out 'ClipCore.bat')

$zip = Join-Path $root 'dist\ClipCore-portable.zip'
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip -Force
Write-Host "Portable: $out"
Write-Host "Zip:      $zip"
