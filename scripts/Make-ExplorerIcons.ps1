# Draws the logos of the File Explorer package (#52) from
# icon/gramvault-master.png into packaging/windows/explorer/Assets. With the
# package installed Windows takes the taskbar icon from Square44x44Logo at
# exact pixel sizes (targetsize). Without an "unplated" variant it draws the
# logo on a plate in the accent colour. build-explorer-package.ps1 indexes
# the variants in resources.pri, and the MSI puts Assets and resources.pri
# beside gramvault.exe: Windows looks for them in the package's external
# location. Run again when the icon changes:
#   powershell -File scripts/Make-ExplorerIcons.ps1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'packaging/windows/explorer/Assets'
if (Test-Path $assets) { Remove-Item -Recurse -Force $assets }
New-Item -ItemType Directory -Force $assets | Out-Null
$master = [Drawing.Image]::FromFile((Join-Path $root 'icon/gramvault-master.png'))

function Save-Icon([string]$name, [int]$size) {
    $bitmap = New-Object Drawing.Bitmap $size, $size
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    $graphics.InterpolationMode = 'HighQualityBicubic'
    $graphics.SmoothingMode = 'HighQuality'
    $graphics.PixelOffsetMode = 'HighQuality'
    $graphics.DrawImage($master, 0, 0, $size, $size)
    $graphics.Dispose()
    $bitmap.Save((Join-Path $assets $name), [Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
}

try {
    foreach ($size in 16, 24, 32, 48, 256) {
        Save-Icon "Square44x44Logo.targetsize-$size.png" $size
        Save-Icon "Square44x44Logo.targetsize-${size}_altform-unplated.png" $size
    }
    # One scale only: resources.pri stays a single file.
    Save-Icon 'Square44x44Logo.scale-100.png' 44
    Save-Icon 'Square150x150Logo.scale-100.png' 150
    Save-Icon 'StoreLogo.scale-100.png' 50
} finally {
    $master.Dispose()
}
Get-ChildItem $assets | Select-Object Name, Length
