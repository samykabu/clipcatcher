#Requires -Version 5.1
<#
.SYNOPSIS
    Fast local development check for ClipCatcher: npm install, cargo check --workspace, contracts validation.
.DESCRIPTION
    Run from the repo root (or anywhere): ./scripts/dev-check.ps1
    Exits non-zero on the first failing stage.

    This is the FAST check (compilation + fixtures only). For the full M1
    milestone verification (cargo test, extension build+tests, release host
    build, schema-validated handshake) run scripts/m1-verify.ps1 instead.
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
Invoke-Stage "cargo check --workspace" { cargo check --workspace }
Invoke-Stage "contracts validate" { npm run contracts:validate }

Write-Host "`nAll checks passed. (Fast check only — full M1 verification: scripts/m1-verify.ps1)" -ForegroundColor Green
