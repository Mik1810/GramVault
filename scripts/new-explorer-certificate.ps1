# Makes the project certificate that signs the File Explorer package (#52),
# once, on the maintainer's PC. Self-signed: GramVault pays for no code
# signing certificate (#70), so users who want the integration trust this
# certificate on their own PC from the setting "Show in the navigation pane".
#
#   -Out <folder>  where to write GramVault-Explorer.pfx (private key, keep it
#                  out of the repository) and GramVault-Explorer.cer (public)
#
# Asks for a password for the .pfx. Then, in the repository settings
# (Settings > Secrets and variables > Actions), or with gh:
#   gh secret set EXPLORER_CERT_PFX --repo Mik1810/GramVault < GramVault-Explorer.pfx.base64
#   gh secret set EXPLORER_CERT_PASSWORD --repo Mik1810/GramVault
# The certificate is removed from the store at the end: the .pfx is the only
# copy of the private key. Valid 10 years; a new one means every user trusts
# the new .cer again.
param([Parameter(Mandatory)][string]$Out)

$ErrorActionPreference = 'Stop'
try {
    New-Item -ItemType Directory -Force $Out | Out-Null
    $pfx = Join-Path $Out 'GramVault-Explorer.pfx'
    $cer = Join-Path $Out 'GramVault-Explorer.cer'
    if (Test-Path $pfx) { throw "$pfx exists already: refusing to replace the project certificate" }

    $password = Read-Host 'Password for the .pfx' -AsSecureString
    $cert = New-SelfSignedCertificate -Type Custom -Subject 'CN=GramVault' -KeyUsage DigitalSignature `
        -FriendlyName 'GramVault File Explorer' -CertStoreLocation Cert:\CurrentUser\My `
        -KeyAlgorithm RSA -KeyLength 3072 -HashAlgorithm SHA256 -KeyExportPolicy Exportable `
        -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') -NotAfter (Get-Date).AddYears(10)
    try {
        Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $password | Out-Null
        Export-Certificate -Cert $cert -FilePath $cer -Type CERT | Out-Null
        [IO.File]::WriteAllText("$pfx.base64", [Convert]::ToBase64String([IO.File]::ReadAllBytes($pfx)))
    } finally {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
    }
    [pscustomobject]@{
        pfx = $pfx
        base64 = "$pfx.base64"
        certificate = $cer
        thumbprint = $cert.Thumbprint
        expires = $cert.NotAfter.ToString('yyyy-MM-dd')
    } | ConvertTo-Json
} catch {
    Write-Host "Not done: $($_.Exception.Message)" -ForegroundColor Red
}
# Started with a double click or Run with PowerShell, the window would close
# before the result can be read.
Read-Host 'Press Enter to close' | Out-Null
