# -Path checks the given files instead of the ones of this build.
param([ValidateSet('x64','arm64')][string]$Arch = 'x64', [switch]$ToolsOnly, [switch]$IncludeInstaller, [string[]]$Path,
      [string]$Desktop = "$PSScriptRoot\..\..\target\x86_64-pc-windows-msvc\release\clipperfeed-desktop.exe")
$ErrorActionPreference = 'Stop'
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$dumpbin = Get-ChildItem "$vs\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Sort-Object FullName -Descending | Select-Object -First 1
if (!$dumpbin) { throw 'MSVC dumpbin.exe missing' }
if ($ToolsOnly) { return }

$target = "$PSScriptRoot\..\..\target"
$files = @($Desktop, "$target\clipperfeed-installer\$Arch\clipperfeed-native-host.exe")
if ($IncludeInstaller) {
    $version = (Get-Content "$target\..\package.json" -Raw | ConvertFrom-Json).version
    $files += "$target\delivery\ClipCatcher_${version}_${Arch}-setup.exe"
}
if ($Path) { $files = $Path }
$bad = foreach ($file in $files) {
    if (!$Path -and $file -in $files[0..1]) {
        $machine = if ($Arch -eq 'arm64') { 'AA64' } else { '8664' }
        if (!(& $dumpbin.FullName /nologo /headers $file | Select-String "^\s*$machine machine")) {
            throw "$file is not a $Arch binary"
        }
    }
    $report = & $dumpbin.FullName /nologo /dependents $file
    $code = $LASTEXITCODE
    $dlls = @($report | Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() } | Sort-Object -Unique)
    Write-Host "$file`n  $($dlls -join ', ')"
    if ($code -or !$dlls) { "$file is not a readable executable"; continue }
    # A clean PC has none of these, so Windows would refuse to start the program. ucrtbase and api-ms-win-crt-* are part of Windows.
    $runtime = @($dlls | Where-Object { $_ -match '^(vcruntime|msvcp|concrt|vcomp)' })
    if ($runtime) { "$file needs the Visual C++ redistributable: $($runtime -join ', '). Link the runtime statically, as crates/native-host/build.rs does" }
    $openssl = @($dlls | Where-Object { $_ -match '^(libcrypto|libssl|ssleay|libeay)' })
    if ($openssl) { "$file needs OpenSSL DLLs: $($openssl -join ', '). Link OpenSSL statically, see scripts/cargo-static.ps1" }
}
if ($bad) { throw ($bad -join "`n") }
