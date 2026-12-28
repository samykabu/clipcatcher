#Requires -Version 5.1
<#
.SYNOPSIS
    Full M1 milestone verification for ClipCatcher.
.DESCRIPTION
    Runs the complete M1 exit-criterion verification (issue 14):
      1. cargo test --workspace          (core + native-host unit/integration tests)
      2. contracts validate              (fixtures incl. envelope type-binding cases)
      3. extension build + tests         (tsc + node --test)
      4. native-host release build + schema-validated handshake round trip
    Exits non-zero on the first failing stage. Run from anywhere:
      ./scripts/m1-verify.ps1
    The fast developer check (npm install, cargo check, contracts validate) stays
    in scripts/dev-check.ps1.
#>
$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

function Invoke-Stage {
    param([string]$Name, [scriptblock]$Block)
    Write-Host "`n=== $Name ===" -ForegroundColor Cyan
    & $Block
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name (exit $LASTEXITCODE)" -ForegroundColor Red
        exit $LASTEXITCODE
    }
    Write-Host "OK: $Name" -ForegroundColor Green
}

Invoke-Stage "npm install" { npm install }
Invoke-Stage "cargo test --workspace" { cargo test --workspace }
Invoke-Stage "contracts validate (fixtures incl. envelopes)" { npm run contracts:validate }
Invoke-Stage "extension build" { npm --workspace @clipperfeed/extension run build }
Invoke-Stage "extension tests" { npm --workspace @clipperfeed/extension test }
Invoke-Stage "native-host release build" { cargo build -p clipperfeed-native-host --release }
Invoke-Stage "handshake round trip (schema-validated)" { pwsh -NoProfile -File (Join-Path $PSScriptRoot "test-handshake.ps1") }

Write-Host "`nM1 verification passed." -ForegroundColor Green