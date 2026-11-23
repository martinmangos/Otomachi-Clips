Add-Type -AssemblyName System.Drawing

$size = 256
$bmp = New-Object System.Drawing.Bitmap $size, $size
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias

# Background
$bg = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 13, 17, 28))
$g.FillRectangle($bg, 0, 0, $size, $size)

# Rounded gradient ring
$rect = New-Object System.Drawing.Rectangle 28, 28, 200, 200
$grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, ([System.Drawing.Color]::FromArgb(255, 255, 92, 56)), ([System.Drawing.Color]::FromArgb(255, 255, 180, 60)), 45.0
$pen = New-Object System.Drawing.Pen $grad, 16
$g.DrawEllipse($pen, $rect)

# Play triangle
$points = @(
    (New-Object System.Drawing.PointF 108, 88),
    (New-Object System.Drawing.PointF 108, 168),
    (New-Object System.Drawing.PointF 178, 128)
)
$white = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 245, 247, 250))
$g.FillPolygon($white, $points)

# Save PNG
$pngPath = Join-Path $PSScriptRoot "icon.png"
$bmp.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)

# Build a PNG-compressed ICO (valid on Windows Vista+)
$pngBytes = [System.IO.File]::ReadAllBytes($pngPath)
$icoPath = Join-Path $PSScriptRoot "icon.ico"
$fs = [System.IO.File]::Create($icoPath)
$bw = New-Object System.IO.BinaryWriter $fs

$bw.Write([UInt16]0)          # reserved
$bw.Write([UInt16]1)          # type: icon
$bw.Write([UInt16]1)          # image count
$bw.Write([Byte]0)            # width 256
$bw.Write([Byte]0)            # height 256
$bw.Write([Byte]0)            # palette
$bw.Write([Byte]0)            # reserved
$bw.Write([UInt16]1)          # color planes
$bw.Write([UInt16]32)         # bits per pixel
$bw.Write([UInt32]$pngBytes.Length)
$bw.Write([UInt32]22)         # offset
$bw.Write($pngBytes)
$bw.Flush()
$bw.Close()

$g.Dispose()
$bmp.Dispose()
Write-Output "Wrote $pngPath and $icoPath"
