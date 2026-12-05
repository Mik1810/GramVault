# Adds GramVault to File Explorer's navigation pane, next to OneDrive (#52).
# Optional: the archive folders in %USERPROFILE%\GramVault work without it.
#
# GramVault is not signed by a paid certificate authority. This script, in
# the GramVault installation folder, does two things:
#   1. trusts GramVault's own certificate (GramVault-Explorer.cer) on this PC,
#      in Trusted People of the local machine: Windows asks for administrator
#      rights once. Only packages signed with this exact certificate are
#      trusted; it is not a certificate authority and signs nothing else;
#   2. installs GramVault-Explorer.msix for your user: a package without a
#      program that gives gramvault.exe, in this folder, the identity File
#      Explorer needs.
# Then close GramVault (Exit) and open it again.
#
# Run it with a right click > Run with PowerShell. To undo both steps:
#   Install-ExplorerIntegration.ps1 -Remove
param([switch]$Remove, [switch]$NoPause)

$ErrorActionPreference = 'Stop'
$package = 'GramVault.FileExplorer'
$here = $PSScriptRoot
$msix = Join-Path $here 'GramVault-Explorer.msix'
$cer = Join-Path $here 'GramVault-Explorer.cer'

# Runs a command as administrator in a separate window (one UAC prompt).
function Invoke-Elevated([string]$command) {
    $script = "try { $command; exit 0 } catch { Write-Error `$_; exit 1 }"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
    $process = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden `
        -ArgumentList '-NoProfile', '-EncodedCommand', $encoded
    if ($process.ExitCode -ne 0) { throw 'the step as administrator did not succeed' }
}

function Quote([string]$text) { "'" + $text.Replace("'", "''") + "'" }

try {
    foreach ($file in $cer, $msix, (Join-Path $here 'gramvault.exe')) {
        if (-not (Test-Path -LiteralPath $file)) { throw "$file is missing: run the script from the GramVault installation folder" }
    }
    $thumbprint = (New-Object Security.Cryptography.X509Certificates.X509Certificate2($cer)).Thumbprint
    $trusted = "Cert:\LocalMachine\TrustedPeople\$thumbprint"
    if ($Remove) {
        Get-AppxPackage -Name $package | Remove-AppxPackage
        Write-Host 'GramVault left the navigation pane.'
        if (Test-Path -LiteralPath $trusted) {
            Write-Host 'Removing the GramVault certificate (Windows asks for administrator rights)...'
            Invoke-Elevated "Remove-Item -LiteralPath $(Quote $trusted)"
        }
        Write-Host 'Done. The archive folders stay in your GramVault folder.'
    } else {
        if (-not (Test-Path -LiteralPath $trusted)) {
            Write-Host "Trusting the GramVault certificate $thumbprint (Windows asks for administrator rights)..."
            Invoke-Elevated "Import-Certificate -FilePath $(Quote $cer) -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null"
        }
        Write-Host 'Installing the File Explorer package...'
        Add-AppxPackage -Path $msix -ExternalLocation $here -ForceUpdateFromAnyVersion
        Write-Host 'Done. Close GramVault (Exit) and open it again: it appears in the navigation pane.'
    }
} catch {
    Write-Host "Not done: $($_.Exception.Message)" -ForegroundColor Red
    if (-not $NoPause) { Read-Host 'Press Enter to close' | Out-Null }
    exit 1
}
if (-not $NoPause) { Read-Host 'Press Enter to close' | Out-Null }
