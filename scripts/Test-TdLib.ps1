[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'Use-DevEnvironment.ps1')
$env:CARGO_TARGET_DIR = Join-Path $taskRoot '.local/target-windows'
$taskManifest = Join-Path $taskRoot 'tools/tdlib-smoke/Cargo.toml'
& cargo.exe build --locked --release --target x86_64-pc-windows-msvc --manifest-path $taskManifest
if ($LASTEXITCODE -ne 0) { throw "Smoke executable build failed: $LASTEXITCODE" }
$taskExecutable = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/gramvault-tdlib-smoke.exe'
$taskDll = Join-Path $taskRoot '.local/tdlib/bin/tdjson.dll'
if (-not (Test-Path -LiteralPath $taskDll)) { throw 'Build TDLib before running the native smoke test.' }
$taskBundledExecutable = Join-Path $taskRoot '.local/tdlib/bin/gramvault-tdlib-smoke.exe'
Copy-Item -LiteralPath $taskExecutable -Destination $taskBundledExecutable -Force
$taskOriginalPath = $env:PATH
try {
    # No compiler, Cargo, vcpkg or developer-directory dependencies may be discovered via PATH.
    $env:PATH = (Join-Path $env:SystemRoot 'System32') + ';' + $env:SystemRoot
    & $taskBundledExecutable $taskDll
    if ($LASTEXITCODE -ne 0) { throw "Native TDLib smoke test failed: $LASTEXITCODE" }
} finally {
    $env:PATH = $taskOriginalPath
}
