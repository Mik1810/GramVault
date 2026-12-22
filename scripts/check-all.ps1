# Every check a change needs before it is committed, in one command, from
# Windows PowerShell: the WSL dev check (fmt, clippy, tests on Linux), the
# two clippy runs CI does on Windows (without and with desktop-ui), and the
# window's TypeScript and node tests. Prints one line per check and the log
# of any that fails; exit code 1 if one failed.
#
#   powershell -File scripts/check-all.ps1          all checks
#   powershell -File scripts/check-all.ps1 -SkipWsl  Windows and window only
param([switch]$SkipWsl)

$root = Split-Path -Parent $PSScriptRoot
$logs = Join-Path $root 'target\check-all'
New-Item -ItemType Directory -Force $logs | Out-Null
# Native tools write progress on stderr: judge them by exit code only.
$ErrorActionPreference = 'Continue'

$checks = @()
if (-not $SkipWsl) {
    $wslRoot = '/mnt/' + $root.Substring(0, 1).ToLower() + ($root.Substring(2) -replace '\\', '/')
    $checks += @{ Name = 'WSL check-dev'; Dir = $root; Run = { wsl -d Ubuntu -- bash "$wslRoot/scripts/check-dev.sh" } }
}
$checks += @(
    @{ Name = 'clippy Windows (CI)'; Dir = $root; Run = { cargo clippy --locked --workspace --all-targets -- -D warnings } },
    @{ Name = 'clippy Windows desktop-ui'; Dir = $root; Run = { cargo clippy --locked -p gramvault-desktop --features desktop-ui --all-targets -- -D warnings } },
    @{ Name = 'TypeScript'; Dir = (Join-Path $root 'apps\desktop'); Run = { npx tsc --noEmit } },
    @{ Name = 'node --test'; Dir = (Join-Path $root 'apps\desktop'); Run = { npm test } }
)

$failed = @()
foreach ($check in $checks) {
    $log = Join-Path $logs (($check.Name -replace '[^A-Za-z0-9]+', '-') + '.log')
    $start = Get-Date
    Push-Location $check.Dir
    & $check.Run *> $log
    $code = $LASTEXITCODE
    Pop-Location
    $seconds = [int]((Get-Date) - $start).TotalSeconds
    if ($code -eq 0) {
        Write-Host ("ok      {0,-28} {1,4}s" -f $check.Name, $seconds)
    } else {
        Write-Host ("FALLITO {0,-28} {1,4}s  (log: {2})" -f $check.Name, $seconds, $log) -ForegroundColor Red
        $failed += $log
    }
}
foreach ($log in $failed) {
    Write-Host "`n--- $log (ultime 30 righe)"
    Get-Content $log -Tail 30
}
if ($failed.Count) { exit 1 }
