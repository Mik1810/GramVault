# Builds GramVault for the Microsoft Store (#70): target/store/
# gramvault-<version>-x64.msix, a full MSIX with gramvault.exe from
# target/release, the pinned TDLib DLLs listed in tauri.msi.conf.json, the
# logos of packaging/windows/explorer/Assets, LICENSE and the third-party
# notices. Run it after `npm run desktop:msi`, which builds the executable and
# writes target/msi/THIRD_PARTY_NOTICES.txt.
#
# The package for Partner Center stays unsigned: the Store signs it after
# certification.
#
#   -Sign  signs it with a throwaway certificate whose subject is the Store
#          publisher, removed from the store at the end, and leaves its .cer
#          beside the package: only to install and try the package on this
#          PC (trust the .cer in TrustedPeople first).
#
# Needs the Windows SDK (makepri.exe, makeappx.exe, signtool.exe). Writes only
# below target/store and, with -Sign, for a moment to the current user's
# certificate store.
param([switch]$Sign)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$desktop = Join-Path $root 'apps/desktop'
$out = Join-Path $root 'target/store'

function Find-SdkTool([string]$name) {
    $found = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter $name -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object { [version]($_.FullName -replace '.*\\bin\\([\d.]+)\\.*', '$1') } |
        Select-Object -Last 1
    if (-not $found) { throw "$name not found: install the Windows SDK" }
    $found.FullName
}

function Invoke-Tool([string]$tool, [string[]]$arguments) {
    & $tool @arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$(Split-Path -Leaf $tool) failed with exit code $LASTEXITCODE" }
}

$makeappx = Find-SdkTool 'makeappx.exe'
$makepri = Find-SdkTool 'makepri.exe'

# The package version follows the app's: 1.4.3 -> 1.4.3.0 (the Store wants
# the fourth number at 0).
$version = (Get-Content (Join-Path $desktop 'tauri.conf.json') -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "unexpected app version '$version'" }

$exe = Join-Path $root 'target/release/gramvault.exe'
$notices = Join-Path $root 'target/msi/THIRD_PARTY_NOTICES.txt'
foreach ($file in $exe, $notices) {
    if (-not (Test-Path $file)) { throw "$file is missing: run npm run desktop:msi first" }
}

$stage = Join-Path $out 'layout'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
$manifest = (Get-Content (Join-Path $root 'packaging/windows/store/AppxManifest.xml') -Raw).Replace('@VERSION@', "$version.0")
[IO.File]::WriteAllText((Join-Path $stage 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding($false)))
Copy-Item $exe $stage
# The same DLLs as the MSI, from the same pinned TDLib bundle.
$resources = (Get-Content (Join-Path $desktop 'tauri.msi.conf.json') -Raw | ConvertFrom-Json).bundle.resources
foreach ($property in $resources.PSObject.Properties) {
    if ($property.Value -like '*.dll') { Copy-Item (Join-Path $desktop $property.Name) (Join-Path $stage $property.Value) }
}
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage 'LICENSE.txt')
Copy-Item $notices $stage
Copy-Item (Join-Path $root 'packaging/windows/explorer/Assets') $stage -Recurse

# resources.pri: how Windows finds the logos at the size it needs and without
# a plate.
$priConfig = Join-Path $out 'store-priconfig.xml'
Invoke-Tool $makepri @('createconfig', '/cf', $priConfig, '/dq', 'en-US', '/pv', '10.0.0', '/o')
Invoke-Tool $makepri @('new', '/pr', $stage, '/cf', $priConfig, '/mn', (Join-Path $stage 'AppxManifest.xml'),
    '/of', (Join-Path $stage 'resources.pri'), '/o')
Remove-Item $priConfig

$msix = Join-Path $out "gramvault-$version-x64.msix"
$cer = Join-Path $out "gramvault-$version-x64.cer"
Remove-Item $msix, $cer -ErrorAction SilentlyContinue
Invoke-Tool $makeappx @('pack', '/o', '/d', $stage, '/p', $msix)
Remove-Item -Recurse -Force $stage

if ($Sign) {
    $signtool = Find-SdkTool 'signtool.exe'
    $subject = ([xml]$manifest).Package.Identity.Publisher
    Write-Warning 'Signing with a throwaway certificate, to try the package on this PC only.'
    $cert = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyUsage DigitalSignature `
        -FriendlyName 'GramVault Store package (local test)' -CertStoreLocation Cert:\CurrentUser\My `
        -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') -NotAfter (Get-Date).AddDays(7)
    try {
        Invoke-Tool $signtool @('sign', '/fd', 'SHA256', '/sha1', $cert.Thumbprint, '/s', 'My', $msix)
        Export-Certificate -Cert $cert -FilePath $cer -Type CERT | Out-Null
    } finally {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
    }
}
[pscustomobject]@{
    package = $msix
    version = "$version.0"
    signed = [bool]$Sign
    certificate = if ($Sign) { $cer } else { $null }
    thumbprint = if ($Sign) { $cert.Thumbprint } else { $null }
} | ConvertTo-Json
