[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
$taskDownload = Join-Path $taskRoot '.local/downloads'
New-Item -ItemType Directory -Force -Path $taskDownload | Out-Null
$taskInstaller = Join-Path $taskDownload 'rustup-init.exe'
$taskChecksum = Join-Path $taskDownload 'rustup-init.exe.sha256'
$taskUrl = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe'
Invoke-WebRequest -Uri $taskUrl -OutFile $taskInstaller
Invoke-WebRequest -Uri ($taskUrl + '.sha256') -OutFile $taskChecksum
$taskExpected = ((Get-Content -LiteralPath $taskChecksum -Raw).Trim() -split '\s+')[0]
$taskActual = (Get-FileHash -LiteralPath $taskInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
if ($taskExpected -notmatch '^[0-9a-f]{64}$' -or $taskExpected -ne $taskActual) {
    throw 'Official rustup installer checksum mismatch.'
}
$env:RUSTUP_HOME = Join-Path $taskRoot '.local/rustup'
$env:CARGO_HOME = Join-Path $taskRoot '.local/cargo'
$taskToolchainText = Get-Content -LiteralPath (Join-Path $taskRoot 'rust-toolchain.toml') -Raw
$taskVersion = [regex]::Match($taskToolchainText, '(?m)^channel = "([0-9.]+)"$').Groups[1].Value
if (-not $taskVersion) { throw 'Pinned toolchain version missing.' }
& $taskInstaller -y --no-modify-path --profile minimal --default-host x86_64-pc-windows-msvc --default-toolchain $taskVersion
if ($LASTEXITCODE -ne 0) { throw "rustup installation failed: $LASTEXITCODE" }
& (Join-Path $env:CARGO_HOME 'bin/rustup.exe') component add rustfmt clippy --toolchain $taskVersion
if ($LASTEXITCODE -ne 0) { throw "rustup components failed: $LASTEXITCODE" }
Write-Output "Installed Rust $taskVersion under .local; global PATH was not modified."
