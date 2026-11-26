# Copia las voces de "Sonido al guardar" a apps\otomachi-desktop\sounds con nombres ASCII.
# Los WAV no van en git (licencia). Sin ellas la app usa el sonido del sistema.
param([string]$Source = (Join-Path $env:USERPROFILE 'Music\oto'))
$ErrorActionPreference = 'Stop'
$dest = Join-Path $PSScriptRoot '..\apps\otomachi-desktop\sounds'
New-Item -ItemType Directory -Force $dest | Out-Null
$map = [ordered]@{
    'いぇーす' = 'ok_1'; 'おっけえ' = 'ok_2'; 'よぉし' = 'ok_3'
    'わあい' = 'ok_4'; 'やったあ' = 'ok_5'; 'サンキュー' = 'ok_6'
    'だめっ' = 'error'; 'しょっくう' = 'no_space'
}
foreach ($name in $map.Keys) {
    Copy-Item -LiteralPath (Join-Path $Source "$name.wav") (Join-Path $dest "$($map[$name]).wav") -Force
}
Write-Host "Copiadas $($map.Count) voces a $dest"
