# Draws the two images of the MSI installer from icon/gramvault-master.png:
#   banner.bmp  493x58   top of the inner pages (WiX draws the text on the left)
#   dialog.bmp  493x312  welcome and finish pages (WiX draws the text right of x=164)
# Only the name "GramVault" is drawn, so the images need no translation.
# Usage: powershell -File scripts/Make-InstallerArt.ps1 [-Out apps/desktop/installer]
param([string]$Out)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) { $Out = Join-Path $root 'apps\desktop\installer' }
New-Item -ItemType Directory -Force $Out | Out-Null
$src = [System.Drawing.Bitmap]::FromFile((Join-Path $root 'icon\gramvault-master.png'))
# Background of the icon's rounded square.
$navy = $src.GetPixel(620, 140)

function New-Logo([int]$size) {
  # The rounded square of the icon, without the light margin around it.
  $crop = New-Object System.Drawing.Rectangle 52, 52, 1150, 1150
  $logo = New-Object System.Drawing.Bitmap $size, $size
  $g = [System.Drawing.Graphics]::FromImage($logo)
  $g.SmoothingMode = 'AntiAlias'; $g.InterpolationMode = 'HighQualityBicubic'; $g.PixelOffsetMode = 'HighQuality'
  $r = [int]($size * 0.19)
  $path = New-Object System.Drawing.Drawing2D.GraphicsPath
  $path.AddArc(0, 0, 2 * $r, 2 * $r, 180, 90); $path.AddArc($size - 2 * $r, 0, 2 * $r, 2 * $r, 270, 90)
  $path.AddArc($size - 2 * $r, $size - 2 * $r, 2 * $r, 2 * $r, 0, 90); $path.AddArc(0, $size - 2 * $r, 2 * $r, 2 * $r, 90, 90)
  $path.CloseFigure()
  $g.SetClip($path)
  $g.DrawImage($src, (New-Object System.Drawing.Rectangle 0, 0, $size, $size), $crop, 'Pixel')
  $g.Dispose()
  return $logo
}

$dialog = New-Object System.Drawing.Bitmap 493, 312, ([System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$g = [System.Drawing.Graphics]::FromImage($dialog)
$g.TextRenderingHint = 'AntiAliasGridFit'
$g.Clear([System.Drawing.Color]::White)
# Without antialiasing: with it the band's edges blend into the white and draw
# a light grey frame on the first row and column and at x = 164 (#100).
$g.SmoothingMode = 'None'; $g.PixelOffsetMode = 'Half'
$g.FillRectangle((New-Object System.Drawing.SolidBrush $navy), 0, 0, 164, 312)
$g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'Default'
$g.DrawImage((New-Logo 104), 30, 90, 104, 104)
$format = New-Object System.Drawing.StringFormat; $format.Alignment = 'Center'
$g.DrawString('GramVault', (New-Object System.Drawing.Font 'Segoe UI Semibold', 13), [System.Drawing.Brushes]::White, (New-Object System.Drawing.RectangleF 0, 208, 164, 30), $format)
$g.Dispose()
$dialog.Save((Join-Path $Out 'dialog.bmp'), [System.Drawing.Imaging.ImageFormat]::Bmp)

$banner = New-Object System.Drawing.Bitmap 493, 58, ([System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$g = [System.Drawing.Graphics]::FromImage($banner)
$g.SmoothingMode = 'AntiAlias'
$g.Clear([System.Drawing.Color]::White)
$g.DrawImage((New-Logo 42), 437, 8, 42, 42)
$g.Dispose()
$banner.Save((Join-Path $Out 'banner.bmp'), [System.Drawing.Imaging.ImageFormat]::Bmp)
$src.Dispose()
Get-ChildItem $Out -Filter *.bmp | Select-Object Name, Length
