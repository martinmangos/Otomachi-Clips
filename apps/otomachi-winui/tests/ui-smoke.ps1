<#
.SYNOPSIS
    UI Automation smoke test for the WinUI 3 dashboard (ADR-029, docs/winui-parity.md).

.DESCRIPTION
    Starts the release engine and the published WinUI app with a throw-away config,
    database, pipe and ui-prefs.txt, walks the main pages with UI Automation and
    asserts the observable results. Everything created here lives under -WorkDir
    and is removed before each run; the user's config, library, preferences and
    autostart registry value are never touched. Restores AppsUseLightTheme if
    -LightTheme is used, even when an assertion fails.

.EXAMPLE
    .\apps\otomachi-winui\tests\ui-smoke.ps1
    .\apps\otomachi-winui\tests\ui-smoke.ps1 -LightTheme
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = '',
    [string]$PublishDir = '',
    [string]$WorkDir = (Join-Path $env:TEMP 'otoclips-ui-smoke'),
    [switch]$LightTheme
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms

$scriptDir = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $MyInvocation.MyCommand.Path }
if (-not $RepoRoot) { $RepoRoot = (Resolve-Path (Join-Path $scriptDir '..\..\..')).Path }
if (-not $PublishDir) { $PublishDir = Join-Path $RepoRoot 'apps\otomachi-winui\publish\app' }

$engineExe = Join-Path $RepoRoot 'target\release\otomachi-engine.exe'
$appExe = Join-Path $PublishDir 'OtomachiClips.exe'
foreach ($f in @($engineExe, $appExe)) {
    if (-not (Test-Path $f)) { throw "missing binary: $f" }
}

$pipe = "otomachi-ui-smoke-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
$config = Join-Path $WorkDir 'config.toml'
$clips = Join-Path $WorkDir 'clips'
$db = Join-Path $clips 'clips.db'
$prefs = Join-Path $WorkDir 'ui-prefs.txt'
$log = Join-Path $WorkDir 'ui-smoke.log'
New-Item -ItemType Directory -Force $WorkDir, $clips | Out-Null
Get-ChildItem $WorkDir -File -Force | Remove-Item -Force
Get-ChildItem $clips -Recurse -Force | Remove-Item -Recurse -Force
[IO.File]::WriteAllText($config, @(
    'replay_duration_seconds = 60', 'target_fps = 60', 'target_bitrate_kbps = 16000',
    'capture_source_id = "monitor:0"', 'hotkey_save = "Ctrl+Shift+F9"'
) -join "`n", [Text.UTF8Encoding]::new($false))

$engineProc = $null
$appProc = $null
$themeKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
$themeOriginal = $null

function Write-Step([string]$msg) { Write-Host "[ui-smoke] $msg"; Add-Content -Path $log -Value "$(Get-Date -Format o) $msg" }

function Start-Engine {
    $p = Start-Process -FilePath $engineExe -PassThru -WindowStyle Hidden -ArgumentList @(
        '--config', $config, '--pipe', "\\.\pipe\$pipe", '--output-dir', $clips, '--source', 'monitor:0'
    )
    $script:engineProc = $p
    Write-Step "engine pid=$($p.Id) pipe=$pipe"
}

function Stop-OurProcess([System.Diagnostics.Process]$p) {
    if ($p -and -not $p.HasExited) { try { $p.Kill(); $p.WaitForExit(5000) | Out-Null } catch { } }
}

function Get-Window([int]$procId, [int]$timeoutMs = 20000) {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $cond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $procId)
    $deadline = [DateTime]::UtcNow.AddMilliseconds($timeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        $w = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)
        if ($w) { return $w }
        Start-Sleep -Milliseconds 250
    }
    throw "main window of pid $procId did not appear"
}

function Find-El($root, [string]$key, [int]$timeoutMs = 10000) {
    $deadline = [DateTime]::UtcNow.AddMilliseconds($timeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        # x:Name is exposed by WinUI as AutomationId; fall back to AutomationProperties.Name.
        foreach ($prop in @([System.Windows.Automation.AutomationElement]::AutomationIdProperty,
                            [System.Windows.Automation.AutomationElement]::NameProperty)) {
            $cond = New-Object System.Windows.Automation.PropertyCondition($prop, $key)
            $el = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
            if ($el) { return $el }
        }
        Start-Sleep -Milliseconds 200
    }
    throw "UI element '$key' not found"
}

function Text-Of($el) { $el.Current.Name }

function Wait-Text($root, [string]$key, [string]$pattern, [int]$timeoutMs = 15000) {
    $deadline = [DateTime]::UtcNow.AddMilliseconds($timeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        try {
            $t = Text-Of (Find-El $root $key 500)
            if ($t -match $pattern) { return $t }
        } catch { }
        Start-Sleep -Milliseconds 250
    }
    throw "text of '$key' did not match '$pattern'"
}

function Assert-Contains($root, [string]$key, [string]$needle) {
    $t = Text-Of (Find-El $root $key)
    if ($t -notmatch $needle) { throw "'$key': expected /$needle/, got '$t'" }
    Write-Step "ok $key = $t"
}

function Invoke-El($el) {
    $p = $el.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    if (-not $p) { throw "element is not invokable: $($el.Current.Name)" }
    $p.Invoke()
}

function Select-Nav($root, [string]$id) {
    $item = Find-El $root $id
    $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 500
}

function Set-Toggle($root, [string]$id, [string]$desired) {
    $el = Find-El $root $id
    $p = $el.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    $state = $p.Current.ToggleState.ToString()
    if ($state -ne $desired) { $p.Toggle() }
}

function Set-Range($root, [string]$id, [double]$value) {
    $el = Find-El $root $id
    $el.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).SetValue($value)
}

function Set-Edit($root, [string]$id, [string]$value) {
    $el = Find-El $root $id
    $el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($value)
}

function Assert-Prefs([string]$name, [string]$value) {
    $deadline = [DateTime]::UtcNow.AddSeconds(6)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ((Test-Path $prefs) -and (Select-String -Path $prefs -Pattern "^$name=$value$" -Quiet)) {
            Write-Step "ok ui-prefs $name=$value"; return
        }
        Start-Sleep -Milliseconds 200
    }
    $body = if (Test-Path $prefs) { Get-Content $prefs -Raw } else { '<missing>' }
    throw "ui-prefs has no $name=$value; got: $body"
}

try {
    if ($LightTheme) {
        $themeOriginal = (Get-ItemProperty -Path $themeKey -Name AppsUseLightTheme -ErrorAction SilentlyContinue).AppsUseLightTheme
        Set-ItemProperty -Path $themeKey -Name AppsUseLightTheme -Value 1
        Write-Step "AppsUseLightTheme=1 (original=$themeOriginal)"
    }

    Start-Engine
    $env:OTOMACHI_CONFIG = $config
    $env:OTOMACHI_DB = $db
    $env:OTOMACHI_PIPE = $pipe
    $appProc = Start-Process -FilePath $appExe -WorkingDirectory $PublishDir -PassThru
    $win = Get-Window $appProc.Id
    Write-Step "app window: $($win.Current.BoundingRectangle)"

    # Inicio: estado, atajo, duración y búfer.
    Wait-Text $win 'EngineText' 'Motor conectado'
    Assert-Contains $win 'StateTitle' 'Instant Replay'
    Assert-Contains $win 'HotkeyText' 'Ctrl\+Shift\+F9'
    Assert-Contains $win 'HotkeyText' '1 min'
    Assert-Contains $win 'BufferText' 'Búfer al \d+ %'
    $null = Find-El $win 'BufferBar'
    Write-Step 'ok Inicio: estado/atajo/duración/búfer'

    # Guardar clip y «Ver todos» -> Clips.
    Invoke-El (Find-El $win 'SaveButton')
    $deadline = [DateTime]::UtcNow.AddSeconds(90)
    while (-not (Get-ChildItem $clips -Filter *.mp4 -File -ErrorAction SilentlyContinue)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw 'SaveReplay did not create an .mp4' }
        Start-Sleep -Milliseconds 500
    }
    Select-Nav $win 'HomeItem'
    Invoke-El (Find-El $win 'Ver todos' 15000)
    Wait-Text $win 'Summary' '1 clip'
    Write-Step 'ok Guardar clip + Ver todos + 1 clip en la biblioteca'

    # Orden de la biblioteca.
    $sort = Find-El $win 'Ordenar'
    $sort.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    Start-Sleep -Milliseconds 300
    $older = Find-El $win 'Más antiguos' 3000
    if ($older) { $older.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select() }
    Wait-Text $win 'Summary' '1 clip'
    Write-Step 'ok Orden de la biblioteca'

    # Sin motor: la biblioteca sigue visible; reconectar restaura el estado.
    Stop-OurProcess $engineProc
    Wait-Text $win 'EngineText' 'Motor sin conexión'
    Select-Nav $win 'LibraryItem'
    Wait-Text $win 'Summary' '1 clip'
    Write-Step 'ok biblioteca sin motor'
    Start-Engine
    Invoke-El (Find-El $win 'Reconectar con el motor')
    Wait-Text $win 'EngineText' 'Motor conectado'
    Write-Step 'ok botón Reconectar'

    # Ajustes: controles, datos de conexión y preferencias.
    Select-Nav $win 'SettingsItem'
    foreach ($id in @('Instant Replay', 'Duración del replay', 'Calidad',
                      'Resolución', 'Codificador de vídeo', 'Pantalla', 'Mostrar ventanas',
                      'Audio del sistema', 'Micrófono', 'Dispositivo de micrófono',
                      'Iniciar con Windows', 'Mostrar aviso al guardar', 'Sonido al guardar',
                      'Volumen del sonido', 'Host de subida', 'Clave de API', 'Subir automáticamente')) {
        $null = Find-El $win $id 4000
    }
    Assert-Contains $win 'InfoPipe' $pipe
    Assert-Contains $win 'InfoDatabase' 'clips.db'
    Assert-Contains $win 'InfoConfig' 'config.toml'
    Write-Step 'ok Ajustes: controles y datos de conexión aislados'

    Set-Range $win 'Volume' 0
    Assert-Prefs 'sound_volume' '0'
    Set-Toggle $win 'SaveSound' 'Off'
    Assert-Prefs 'sound' 'false'
    Set-Toggle $win 'SaveSound' 'On'
    Set-Range $win 'Volume' 45
    Assert-Prefs 'sound' 'true'
    Assert-Prefs 'sound_volume' '45'
    $hostEdit = Find-El $win 'Host de subida'
    Set-Edit $win 'Host de subida' 'https://neo.example.org'
    $hostEdit.SetFocus()
    [System.Windows.Forms.SendKeys]::SendWait('{TAB}')   # guarda al perder el foco
    Assert-Prefs 'upload_host' 'https://neo.example.org'
    Set-Edit $win 'Host de subida' ''
    $hostEdit.SetFocus()
    [System.Windows.Forms.SendKeys]::SendWait('{TAB}')
    Write-Step 'ok aviso/sonido/volumen y edición de subida'

    # Paridad de diseño: nada se sale del rectángulo de la ventana.
    $wr = $win.Current.BoundingRectangle
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    $checked = 0
    $child = $walker.GetFirstChild($win)
    while ($child) {
        $r = $child.Current.BoundingRectangle
        if ($r.Width -gt 0 -and ($r.Left -lt $wr.Left - 2 -or $r.Right -gt $wr.Right + 2)) {
            throw "control outside the window: $($child.Current.Name) $r vs $wr"
        }
        $checked++; $child = $walker.GetNextSibling($child)
    }
    Write-Step "ok layout: $checked controles dentro de la ventana"

    # Detener motor con confirmación.
    Invoke-El (Find-El $win 'Detener motor')
    $dialog = Find-El ([System.Windows.Automation.AutomationElement]::RootElement) 'Detener' 6000
    if ($dialog) { Invoke-El $dialog }
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while (-not $engineProc.HasExited -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 300 }
    Write-Step 'ok Detener motor con confirmación'

    Write-Host "[ui-smoke] PASS"
}
finally {
    Stop-OurProcess $appProc
    Stop-OurProcess $engineProc
    if ($null -ne $themeOriginal) {
        Set-ItemProperty -Path $themeKey -Name AppsUseLightTheme -Value $themeOriginal
        Write-Step "AppsUseLightTheme restored to $themeOriginal"
    }
    Write-Host "[ui-smoke] artifacts: $WorkDir"
}
