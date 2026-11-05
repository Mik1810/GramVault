[CmdletBinding()]
param(
    [ValidateRange(1, 32)][int]$Jobs = 2,
    [string]$NativeSourceRoot = (Join-Path $env:USERPROFILE '.cache/gramvault-native')
)
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'Use-DevEnvironment.ps1')
# vcpkg canonicalizes NTFS short names back to long names. Its autotools host ports
# therefore need a physically space-free cache, separate from the user's source tree.
$NativeSourceRoot = [IO.Path]::GetFullPath($NativeSourceRoot)
if ($NativeSourceRoot.Contains(' ') -or $NativeSourceRoot.Length -gt 64) {
    throw 'NativeSourceRoot must be a short absolute path (at most 64 characters) without embedded spaces.'
}
$taskLock = Get-Content -LiteralPath (Join-Path $taskRoot 'native/tdlib.lock.json') -Raw | ConvertFrom-Json
if ($taskLock.format_version -ne 1) { throw 'Unsupported native lock format.' }
function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
function Get-PinnedSource {
    param([string]$Name, [string]$Owner, [string]$Revision)
    if ($Revision -notmatch '^[0-9a-f]{40}$') { throw 'Invalid source revision.' }
    $taskSources = $NativeSourceRoot
    $taskDownloads = Join-Path $taskRoot '.local/downloads'
    New-Item -ItemType Directory -Force -Path $taskSources, $taskDownloads | Out-Null
    $taskDestination = Join-Path $taskSources ($Name + '-' + $Revision)
    if (-not (Test-Path -LiteralPath $taskDestination)) {
        $taskArchive = Join-Path $taskDownloads ($Name + '-' + $Revision + '.zip')
        Invoke-WebRequest -Uri "https://codeload.github.com/$Owner/$Name/zip/$Revision" -OutFile $taskArchive
        Expand-Archive -LiteralPath $taskArchive -DestinationPath $taskSources -Force
    }
    return $taskDestination
}
$taskTd = Get-PinnedSource -Name 'td' -Owner 'tdlib' -Revision $taskLock.tdlib.revision
$taskVcpkg = Get-PinnedSource -Name 'vcpkg' -Owner 'microsoft' -Revision $taskLock.vcpkg.revision
$env:VCPKG_ROOT = $taskVcpkg
$taskVcpkgExe = Join-Path $taskVcpkg 'vcpkg.exe'
if (-not (Test-Path -LiteralPath $taskVcpkgExe)) {
    Invoke-Checked -Program (Join-Path $taskVcpkg 'bootstrap-vcpkg.bat') -Arguments @('-disableMetrics')
}
Invoke-Checked -Program $taskVcpkgExe -Arguments @('install', 'gperf:x64-windows', 'openssl:x64-windows', 'zlib:x64-windows', '--disable-metrics')
$taskBuild = Join-Path $taskRoot '.local/tdlib-build'
$taskInstall = Join-Path $taskRoot '.local/tdlib'
$taskCmake = (Get-Command cmake.exe -ErrorAction Stop).Source
Invoke-Checked -Program $taskCmake -Arguments @(
    '-S', $taskTd, '-B', $taskBuild,
    '-G', $taskLock.generator, '-A', $taskLock.architecture,
    ('-DCMAKE_TOOLCHAIN_FILE=' + (Join-Path $taskVcpkg 'scripts/buildsystems/vcpkg.cmake')),
    ('-DVCPKG_TARGET_TRIPLET=' + $taskLock.triplet),
    ('-DCMAKE_INSTALL_PREFIX=' + $taskInstall),
    '-DTD_ENABLE_LTO=OFF', '-DTD_ENABLE_JNI=OFF', '-DTD_ENABLE_DOTNET=OFF'
)
Invoke-Checked -Program $taskCmake -Arguments @('--build', $taskBuild, '--config', $taskLock.configuration, '--target', 'tdjson', '--parallel', "$Jobs")
New-Item -ItemType Directory -Force -Path (Join-Path $taskInstall 'bin'), (Join-Path $taskInstall 'licenses') | Out-Null
$taskDll = Get-ChildItem -LiteralPath $taskBuild -Filter tdjson.dll -Recurse | Where-Object { $_.DirectoryName -match 'Release' } | Select-Object -First 1
if (-not $taskDll) { throw 'Release tdjson.dll was not generated.' }
Copy-Item -LiteralPath $taskDll.FullName -Destination (Join-Path $taskInstall 'bin/tdjson.dll') -Force
$taskRuntime = Join-Path $taskVcpkg 'installed/x64-windows/bin'
Get-ChildItem -LiteralPath $taskRuntime -Filter '*.dll' | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $taskInstall 'bin') -Force
}
$taskCrtRoot = Join-Path $env:VCToolsRedistDir 'x64/Microsoft.VC143.CRT'
if (-not (Test-Path -LiteralPath $taskCrtRoot)) {
    throw 'MSVC redistributable files missing; cannot produce a self-contained smoke directory.'
}
Get-ChildItem -LiteralPath $taskCrtRoot -Filter '*.dll' | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $taskInstall 'bin') -Force
}
Copy-Item -LiteralPath (Join-Path $taskTd 'LICENSE_1_0.txt') -Destination (Join-Path $taskInstall 'licenses/TDLib.txt') -Force
foreach ($taskPort in @('openssl', 'zlib', 'gperf')) {
    $taskCopyright = Join-Path $taskVcpkg "installed/x64-windows/share/$taskPort/copyright"
    Copy-Item -LiteralPath $taskCopyright -Destination (Join-Path $taskInstall "licenses/$taskPort.txt") -Force
}
$taskArtifacts = @(Get-ChildItem -LiteralPath (Join-Path $taskInstall 'bin') -File -Filter '*.dll' | Sort-Object Name | ForEach-Object {
    [ordered]@{ name = $_.Name; sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(); bytes = $_.Length }
})
$taskManifest = [ordered]@{
    format_version = 1
    tdlib_revision = $taskLock.tdlib.revision
    vcpkg_revision = $taskLock.vcpkg.revision
    configuration = $taskLock.configuration
    architecture = $taskLock.architecture
    schema_sha256 = (Get-FileHash -LiteralPath (Join-Path $taskTd 'td/generate/scheme/td_api.tl') -Algorithm SHA256).Hash.ToLowerInvariant()
    files = $taskArtifacts
}
$taskManifest | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $taskRoot 'native/artifacts.windows-x64.json') -Encoding utf8
Write-Output "Native artifacts ready: $taskInstall"
