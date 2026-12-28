param([switch]$Screens)
# From a Windows checkout after npm ci, run pwsh -NoProfile -File e2e/probe/run.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Resolve-Path "$PSScriptRoot/../..")
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '8' }
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$buildProfile = Join-Path ([IO.Path]::GetTempPath()) "CFBuild-$([guid]::NewGuid().ToString('N'))"
$env:CLIPPERFEED_PROFILE_DIR = $buildProfile
try {
    npm run build -w @clipperfeed/desktop
    if ($LASTEXITCODE) { throw 'Frontend build failed' }
    # Keep the real passphrase parameters in debug scenarios without paying for unoptimized scrypt.
    $options = if ($Screens) { @('--config', 'profile.dev.package.scrypt.opt-level=3', '--config', 'profile.dev.package.salsa20.opt-level=3') }
    & ./scripts/cargo-static.ps1 build @options --locked -p clipperfeed-desktop -p clipperfeed-native-host --features tauri/custom-protocol
    if ($LASTEXITCODE) { throw 'Debug build failed' }
    if ($Screens) {
        node e2e/screens/run.mjs @args
        if ($LASTEXITCODE) { throw 'Screen scenarios failed' }
        return
    }
    $messages = & ./scripts/cargo-static.ps1 test --locked -p clipperfeed-desktop --lib --no-run --message-format=json-render-diagnostics
    if ($LASTEXITCODE) { throw 'Fixture build failed' }
    $env:CF_PROBE_SEED = $messages | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
        Where-Object { $_.target.name -eq 'clipperfeed_desktop_lib' -and $_.executable } |
        Select-Object -ExpandProperty executable -Last 1
    if (!$env:CF_PROBE_SEED) { throw 'No fixture executable' }
    node e2e/probe/run.mjs @args
    if ($LASTEXITCODE) { throw 'Desktop probe failed' }
} finally {
    if ((Test-Path -LiteralPath $buildProfile) -and (Resolve-Path -LiteralPath $buildProfile).Path -eq $buildProfile) {
        Remove-Item -LiteralPath $buildProfile -Force -Recurse
    }
}
