# Dot-source this file to configure only the current PowerShell process.
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
if (Test-Path -LiteralPath (Join-Path $taskRoot '.local/cargo/bin/rustup.exe')) {
    $env:RUSTUP_HOME = Join-Path $taskRoot '.local/rustup'
    $env:CARGO_HOME = Join-Path $taskRoot '.local/cargo'
    $env:PATH = (Join-Path $env:CARGO_HOME 'bin') + [IO.Path]::PathSeparator + $env:PATH
}
$taskVswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$taskVsRoot = $null
if (Test-Path -LiteralPath $taskVswhere) {
    $taskVsRoot = & $taskVswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
if (-not $taskVsRoot) {
    throw 'MSVC C++ Build Tools not found. Install the C++ workload and Windows SDK, then retry.'
}
$taskDevShell = Join-Path $taskVsRoot 'Common7/Tools/Launch-VsDevShell.ps1'
if (-not (Test-Path -LiteralPath $taskDevShell)) {
    throw "Developer shell missing: $taskDevShell"
}
& $taskDevShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    throw 'MSVC developer environment did not expose cl.exe.'
}
