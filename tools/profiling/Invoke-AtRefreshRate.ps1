# Runs a command with one display at another refresh rate and puts the original
# back (ADR-047). Only rates the display offers at its current resolution are
# accepted. The change is temporary: it is never saved to the registry, so
# Windows' own settings stay as they were. A second hidden process restores the
# display if this one is killed or runs past -MaxMinutes. The screen goes black
# for a moment on each change.
#
#   .\tools\profiling\Invoke-AtRefreshRate.ps1 -List
#   .\tools\profiling\Invoke-AtRefreshRate.ps1 -Hz 165 -Command { ... }
#
# To restore by hand: .\tools\profiling\Invoke-AtRefreshRate.ps1 -Restore
[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
    [Parameter(Mandatory, ParameterSetName = 'List')][switch]$List,
    [Parameter(Mandatory, ParameterSetName = 'Restore')][switch]$Restore,
    [Parameter(Mandatory, ParameterSetName = 'Run')][int]$Hz,
    [Parameter(Mandatory, ParameterSetName = 'Run')][scriptblock]$Command,
    [Parameter(ParameterSetName = 'Run')][ValidateRange(1, 240)][int]$MaxMinutes = 60,
    # A display name such as \\.\DISPLAY2; the primary one when empty.
    [string]$Display,
    # Internal: restore once that process ends.
    [Parameter(ParameterSetName = 'Restore')][int]$AfterProcess,
    [Parameter(ParameterSetName = 'Restore')][int]$WithinSeconds = 3600
)
$ErrorActionPreference = 'Stop'

if (-not ('Otomachi.Displays' -as [type])) {
    Add-Type -Namespace Otomachi -Name Displays -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct DevMode {
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string DeviceName;
    public ushort SpecVersion, DriverVersion, Size, DriverExtra;
    public uint Fields;
    public int PositionX, PositionY;
    public uint Orientation, FixedOutput;
    public short Color, Duplex, YResolution, TTOption, Collate;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string FormName;
    public ushort LogPixels;
    public uint BitsPerPel, PelsWidth, PelsHeight, DisplayFlags, DisplayFrequency;
    public uint IcmMethod, IcmIntent, MediaType, DitherType, Reserved1, Reserved2, PanningWidth, PanningHeight;
}
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct DisplayDevice {
    public uint Size;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string DeviceName;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceString;
    public uint StateFlags;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceId;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceKey;
}
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool EnumDisplayDevicesW(string device, uint index, ref DisplayDevice info, uint flags);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool EnumDisplaySettingsW(string device, int index, ref DevMode mode);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int ChangeDisplaySettingsExW(string device, ref DevMode mode, IntPtr window, uint flags, IntPtr param);
[DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "ChangeDisplaySettingsExW")] public static extern int ResetDisplaySettings(string device, IntPtr mode, IntPtr window, uint flags, IntPtr param);
'@
}

$attached = 0x1
$primary = 0x4
$currentSettings = -1
$testOnly = 0x2
# Temporary: Windows does not save it.
$temporary = 0x4
# DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY
$changedFields = 0x00040000 -bor 0x00080000 -bor 0x00100000 -bor 0x00400000

function New-Mode {
    $mode = New-Object Otomachi.Displays+DevMode
    $mode.Size = [System.Runtime.InteropServices.Marshal]::SizeOf($mode)
    $mode
}

function Get-ActiveDisplay {
    for ($i = 0; $i -lt 16; $i++) {
        $device = New-Object Otomachi.Displays+DisplayDevice
        $device.Size = [System.Runtime.InteropServices.Marshal]::SizeOf($device)
        if (-not [Otomachi.Displays]::EnumDisplayDevicesW([NullString]::Value, $i, [ref]$device, 0)) { break }
        if (-not ($device.StateFlags -band $attached)) { continue }
        $now = New-Mode
        $null = [Otomachi.Displays]::EnumDisplaySettingsW($device.DeviceName, $currentSettings, [ref]$now)
        $offered = @{}
        for ($m = 0; ; $m++) {
            $mode = New-Mode
            if (-not [Otomachi.Displays]::EnumDisplaySettingsW($device.DeviceName, $m, [ref]$mode)) { break }
            if ($mode.PelsWidth -eq $now.PelsWidth -and $mode.PelsHeight -eq $now.PelsHeight -and $mode.BitsPerPel -eq $now.BitsPerPel) {
                $offered[[int]$mode.DisplayFrequency] = $mode
            }
        }
        [pscustomobject]@{
            Name = $device.DeviceName; Primary = [bool]($device.StateFlags -band $primary)
            Width = $now.PelsWidth; Height = $now.PelsHeight; Hz = [int]$now.DisplayFrequency; Offered = $offered
        }
    }
}

function Select-Display([string]$name) {
    $all = @(Get-ActiveDisplay)
    $chosen = if ($name) { $all | Where-Object Name -EQ $name } else { $all | Where-Object Primary }
    if (-not $chosen) { throw "no active display $name" }
    $chosen
}

# Back to what Windows has saved, which the temporary change never touched.
function Restore-Display([string]$name) {
    $result = [Otomachi.Displays]::ResetDisplaySettings($name, [IntPtr]::Zero, [IntPtr]::Zero, 0, [IntPtr]::Zero)
    if ($result -ne 0) { throw "could not restore $name (result $result)" }
}

if ($List) {
    Get-ActiveDisplay | ForEach-Object {
        '{0} primary={1} {2}x{3} at {4} Hz; offers {5}' -f $_.Name, $_.Primary, $_.Width, $_.Height, $_.Hz, (($_.Offered.Keys | Sort-Object) -join ', ')
    }
    return
}

if ($Restore) {
    $target = (Select-Display $Display).Name
    if ($AfterProcess) {
        Wait-Process -Id $AfterProcess -Timeout $WithinSeconds -ErrorAction SilentlyContinue
    }
    Restore-Display $target
    "$target restored to $((Select-Display $target).Hz) Hz"
    return
}

$before = Select-Display $Display
if (-not $before.Offered.ContainsKey($Hz)) {
    throw "$($before.Name) does not offer $Hz Hz at $($before.Width)x$($before.Height)"
}
$wanted = $before.Offered[$Hz]
$wanted.Fields = $changedFields
$check = [Otomachi.Displays]::ChangeDisplaySettingsExW($before.Name, [ref]$wanted, [IntPtr]::Zero, $testOnly, [IntPtr]::Zero)
if ($check -ne 0) { throw "Windows rejects $Hz Hz on $($before.Name) (result $check)" }

$shell = (Get-Process -Id $PID).Path
$guard = Start-Process $shell -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile', '-File', "`"$PSCommandPath`"", '-Restore', '-Display', $before.Name, '-AfterProcess', $PID, '-WithinSeconds', ($MaxMinutes * 60)
try {
    if ($Hz -ne $before.Hz) {
        $result = [Otomachi.Displays]::ChangeDisplaySettingsExW($before.Name, [ref]$wanted, [IntPtr]::Zero, $temporary, [IntPtr]::Zero)
        if ($result -ne 0) { throw "could not set $Hz Hz (result $result)" }
        Start-Sleep -Seconds 4
    }
    "$($before.Name) at $((Select-Display $before.Name).Hz) Hz (was $($before.Hz) Hz)"
    & $Command
}
finally {
    Restore-Display $before.Name
    Start-Sleep -Seconds 3
    $after = (Select-Display $before.Name).Hz
    "$($before.Name) restored to $after Hz"
    Stop-Process -Id $guard.Id -Force -ErrorAction SilentlyContinue
    if ($after -ne $before.Hz) {
        Write-Warning "it was $($before.Hz) Hz before: restore it in Windows' display settings"
    }
}
