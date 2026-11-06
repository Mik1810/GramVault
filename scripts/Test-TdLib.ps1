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
$taskLock = Get-Content -LiteralPath (Join-Path $taskRoot 'native/tdlib.lock.json') -Raw | ConvertFrom-Json
$taskNativeManifest = Get-Content -LiteralPath (Join-Path $taskRoot 'native/artifacts.windows-x64.json') -Raw | ConvertFrom-Json
if ($taskNativeManifest.format_version -ne 1 -or $taskNativeManifest.tdlib_revision -ne $taskLock.tdlib.revision -or $taskNativeManifest.vcpkg_revision -ne $taskLock.vcpkg.revision) {
    throw 'Native bundle does not match the pinned source revisions.'
}
if (-not ($taskNativeManifest.files | Where-Object name -EQ 'tdjson.dll')) { throw 'TDLib checksum missing from manifest.' }
foreach ($taskEntry in $taskNativeManifest.files) {
    if ($taskEntry.name -ne [IO.Path]::GetFileName($taskEntry.name) -or $taskEntry.name -notmatch '^[a-zA-Z0-9_.-]+\.dll$' -or $taskEntry.sha256 -notmatch '^[a-f0-9]{64}$') {
        throw 'Invalid native checksum manifest entry.'
    }
    $taskBinary = Join-Path $taskRoot ('.local/tdlib/bin/' + $taskEntry.name)
    if ((Get-Item -LiteralPath $taskBinary).Length -ne $taskEntry.bytes -or (Get-FileHash -LiteralPath $taskBinary -Algorithm SHA256).Hash.ToLowerInvariant() -ne $taskEntry.sha256) {
        throw 'Native bundle checksum/size mismatch.'
    }
}
$taskBundledExecutable = Join-Path $taskRoot '.local/tdlib/bin/gramvault-tdlib-smoke.exe'
Copy-Item -LiteralPath $taskExecutable -Destination $taskBundledExecutable -Force
$taskOriginalPath = $env:PATH
try {
    # No compiler, Cargo, vcpkg or developer-directory dependencies may be discovered via PATH.
    $env:PATH = (Join-Path $env:SystemRoot 'System32') + ';' + $env:SystemRoot
    & $taskBundledExecutable $taskDll
    if ($LASTEXITCODE -ne 0) { throw "Native TDLib smoke test failed: $LASTEXITCODE" }
    & $taskBundledExecutable --adapter $taskDll
    if ($LASTEXITCODE -ne 0) { throw "TDLib adapter smoke test failed: $LASTEXITCODE" }
    & $taskBundledExecutable --auth-probe $taskDll
    if ($LASTEXITCODE -ne 0) { throw "Local TDLib authentication probe failed: $LASTEXITCODE" }
} finally {
    $env:PATH = $taskOriginalPath
}
