# Cross-compile static libraries with the ARM64 MSVC tools on the x64 runner.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$dest = "$PSScriptRoot\..\target\openssl-arm64"
if (!(Test-Path "$dest\lib\libcrypto.lib")) {
    $temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { "$PSScriptRoot\..\target" }
    $archive = "$temp\openssl-4.1.1.tar.gz"
    Invoke-WebRequest https://github.com/openssl/openssl/releases/download/openssl-4.1.1/openssl-4.1.1.tar.gz -OutFile $archive -MaximumRetryCount 3
    if ((Get-FileHash $archive).Hash -ne 'cb6a1080edd2f71fd0cf785d57df479fe67998aa166151f407cb50e50db8fc62') {
        throw 'OpenSSL source checksum mismatch'
    }
    tar -xzf $archive -C $temp
    $vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath
    if (!$vs) { throw 'Install the MSVC ARM64 build tools' }
    Push-Location "$temp\openssl-4.1.1"
    try {
        cmd.exe /d /c "call `"$vs\VC\Auxiliary\Build\vcvarsall.bat`" amd64_arm64 && perl Configure VC-WIN64-ARM no-shared no-tests no-asm no-module -MD && nmake /s build_libs"
        New-Item -ItemType Directory -Force "$dest\lib" | Out-Null
        Copy-Item include "$dest\include" -Recurse -Force
        Copy-Item LICENSE.txt "$dest\license.txt"
        Copy-Item libcrypto.lib,libssl.lib "$dest\lib"
    } finally { Pop-Location }
}
$env:OPENSSL_DIR = (Resolve-Path $dest).Path
$env:OPENSSL_LIB_DIR = "$env:OPENSSL_DIR\lib"
$env:OPENSSL_INCLUDE_DIR = "$env:OPENSSL_DIR\include"
$env:OPENSSL_STATIC = '1'
if ($env:GITHUB_ENV) {
    foreach ($name in 'OPENSSL_DIR','OPENSSL_INCLUDE_DIR','OPENSSL_LIB_DIR','OPENSSL_STATIC') {
        "$name=$([Environment]::GetEnvironmentVariable($name))" >> $env:GITHUB_ENV
    }
}
