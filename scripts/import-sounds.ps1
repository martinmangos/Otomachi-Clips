# Copia las voces de "Sonido al guardar" a apps\otomachi-winui\sounds con nombres ASCII.
# Los 8 WAV ya van en git (ver CREDITS.md); esto los regenera. Sin ellos no suena nada.
param([string]$Source = (Join-Path $env:USERPROFILE 'Music\oto'))
$ErrorActionPreference = 'Stop'
$dest = Join-Path $PSScriptRoot '..\apps\otomachi-winui\sounds'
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
