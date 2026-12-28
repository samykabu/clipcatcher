# M1 exit criterion: Chrome-to-host round trip over native messaging framing.
#
# THIN WRAPPER (issue 13 r4): all exchange logic lives in the Node runner
# scripts/test-handshake.mjs (one monotonic deadline, real stdout EOF, exact
# ordinal correlation, complete bridge v1 schema validation). This script only
# resolves paths relative to itself, forwards -ExePath / -ExeArg as DISTINCT
# values (no shell, no string concatenation), and propagates the runner's exit
# code. Deleted per the round-4 strategy: Assert-TimeLeft, Write-FramedMessage,
# Start/Stop-DeadlineWatchdog, Read-Bounded, inline C#, pipe peeking and the
# fixed exit wait.
#
# Usage: pwsh scripts/test-handshake.ps1 [-ExePath <path>] [-DeadlineSeconds <n>] [-ExeArg <value>]

[CmdletBinding()]
param(
    [string] $ExePath = (Join-Path $PSScriptRoot "..\target\release\clipperfeed-native-host.exe"),
    [double] $DeadlineSeconds = 15,
    # Extra argument passed to the host exe as a distinct value (used by the
    # handshake fixture driver; the real host ignores it).
    [string] $ExeArg = ""
)

$ErrorActionPreference = "Stop"

# Resolve paths relative to the script so the wrapper works from any cwd
# (m1-verify.ps1 invokes it from outside the repository).
$ExePath = (Resolve-Path -LiteralPath $ExePath).Path
$runner = Join-Path $PSScriptRoot "test-handshake.mjs"
if (-not (Test-Path -LiteralPath $runner)) {
    Write-Host "FAIL: handshake runner not found: $runner"
    exit 1
}

$runnerArgs = @(
    $runner,
    "--exe", $ExePath,
    "--deadline", $DeadlineSeconds.ToString([System.Globalization.CultureInfo]::InvariantCulture)
)
if ($ExeArg) { $runnerArgs += @("--exe-arg", $ExeArg) }

& node @runnerArgs
exit $LASTEXITCODE
