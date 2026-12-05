# Builds and signs the sparse package of the File Explorer integration (#52):
# target/msi/GramVault-Explorer.msix, plus GramVault-Explorer.cer, the public
# certificate users trust to install it. The MSI ships both beside
# gramvault.exe; the setting "Show in the navigation pane" installs them.
#
#   -Pfx <file>  the project certificate (CN=GramVault, private key), password
#                in the EXPLORER_CERT_PASSWORD environment variable. The CI
#                gets it from the EXPLORER_CERT_PFX and EXPLORER_CERT_PASSWORD
#                secrets; scripts/new-explorer-certificate.ps1 makes it once.
#   without -Pfx a throwaway certificate with the same subject signs a local
#                build. It is removed from the store at the end: only its .cer
#                is left, for testing on this PC.
#
# Also target/msi/explorer-external: the logos and their index, which the MSI
# installs beside gramvault.exe.
#
# Needs the Windows SDK (makepri.exe, makeappx.exe, signtool.exe). Writes only below
# target/msi and, for a moment, to the current user's certificate store.
param([string]$Pfx)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$source = Join-Path $root 'packaging/windows/explorer'
$out = Join-Path $root 'target/msi'
$subject = 'CN=GramVault'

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
$signtool = Find-SdkTool 'signtool.exe'

# The package version follows the app's: 1.0.0 -> 1.0.0.0.
$version = (Get-Content (Join-Path $root 'apps/desktop/tauri.conf.json') -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "unexpected app version '$version'" }

$stage = Join-Path $out 'explorer-package'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
$manifest = (Get-Content (Join-Path $source 'AppxManifest.xml') -Raw).Replace('@VERSION@', "$version.0")
[IO.File]::WriteAllText((Join-Path $stage 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding($false)))
Copy-Item (Join-Path $source 'Assets') $stage -Recurse
# resources.pri: how Windows finds Assets\Square44x44Logo.png at the size it
# needs and without a plate (scripts/Make-ExplorerIcons.ps1).
$priConfig = Join-Path $out 'explorer-priconfig.xml'
Invoke-Tool $makepri @('createconfig', '/cf', $priConfig, '/dq', 'en-US', '/pv', '10.0.0', '/o')
Invoke-Tool $makepri @('new', '/pr', $stage, '/cf', $priConfig, '/mn', (Join-Path $stage 'AppxManifest.xml'),
    '/of', (Join-Path $stage 'resources.pri'), '/o')
Remove-Item $priConfig
# Windows looks for the logos and their index in the external location, the
# folder of gramvault.exe: the MSI installs this copy there
# (tauri.msi.conf.json).
$external = Join-Path $out 'explorer-external'
if (Test-Path $external) { Remove-Item -Recurse -Force $external }
New-Item -ItemType Directory -Force $external | Out-Null
Copy-Item (Join-Path $stage 'Assets'), (Join-Path $stage 'resources.pri') $external -Recurse

$msix = Join-Path $out 'GramVault-Explorer.msix'
$cer = Join-Path $out 'GramVault-Explorer.cer'
Remove-Item $msix, $cer -ErrorAction SilentlyContinue
# /nv: a sparse package holds no executable, which validation would expect.
Invoke-Tool $makeappx @('pack', '/o', '/nv', '/d', $stage, '/p', $msix)

if ($Pfx) {
    $password = $env:EXPLORER_CERT_PASSWORD
    if (-not $password) { throw 'EXPLORER_CERT_PASSWORD is not set' }
    $secure = ConvertTo-SecureString $password -AsPlainText -Force
    $cert = Import-PfxCertificate -FilePath $Pfx -Password $secure -CertStoreLocation Cert:\CurrentUser\My
} else {
    Write-Warning 'No -Pfx: signing with a throwaway certificate, for this PC only.'
    $cert = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyUsage DigitalSignature `
        -FriendlyName 'GramVault File Explorer (local build)' -CertStoreLocation Cert:\CurrentUser\My `
        -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') -NotAfter (Get-Date).AddYears(1)
}
try {
    if ($cert.Subject -ne $subject) { throw "the certificate is for '$($cert.Subject)', the package for '$subject'" }
    Invoke-Tool $signtool @('sign', '/fd', 'SHA256', '/sha1', $cert.Thumbprint, '/s', 'My', $msix)
    Export-Certificate -Cert $cert -FilePath $cer -Type CERT | Out-Null
} finally {
    Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
}
Remove-Item -Recurse -Force $stage
[pscustomobject]@{
    package = $msix
    certificate = $cer
    thumbprint = $cert.Thumbprint
    version = "$version.0"
    local = -not $Pfx
} | ConvertTo-Json
