$ErrorActionPreference = 'Stop'
# Prefer the side-by-side OpenSSL installation.
$env:OPENSSL_DIR = "$env:ProgramFiles\ClipperFeedBuild\OpenSSL-Win64"
if (!(Test-Path $env:OPENSSL_DIR)) { $env:OPENSSL_DIR = "$env:ProgramFiles\OpenSSL-Win64" }
$env:OPENSSL_INCLUDE_DIR = "$env:OPENSSL_DIR\include"
$env:OPENSSL_LIB_DIR = (New-Item -Force -ItemType Directory "$PSScriptRoot\..\target\openssl").FullName
$env:X86_64_PC_WINDOWS_MSVC_OPENSSL_INCLUDE_DIR = $env:OPENSSL_INCLUDE_DIR
$env:X86_64_PC_WINDOWS_MSVC_OPENSSL_LIB_DIR = $env:OPENSSL_LIB_DIR
$env:OPENSSL_STATIC = '1'
foreach ($lib in 'libcrypto','libssl') {
    $source = "$env:OPENSSL_DIR\lib\VC\x64\MD\${lib}_static.lib"
    $dest = "$env:OPENSSL_LIB_DIR\$lib.lib"
    if (!(Test-Path $dest) -or (Get-FileHash $source).Hash -ne (Get-FileHash $dest).Hash) {
        Copy-Item $source $dest -Force
    }
}
if ($args.Count) {
    cargo @args
    exit $LASTEXITCODE
}
