# Unpack the pinned development libraries without changing system DLLs.
$ErrorActionPreference = 'Stop'
function Get-CheckedDownload($Url, $Name, $Digest) {
    $file = Join-Path $env:RUNNER_TEMP $Name
    Invoke-WebRequest -Uri $Url -OutFile $file -MaximumRetryCount 3
    if ((Get-FileHash -Algorithm SHA256 $file).Hash -ne $Digest) { throw "Unexpected SHA256 for $Name" }
    return $file
}
$setup = Get-CheckedDownload 'https://slproweb.com/download/Win64OpenSSL-4_1_1.exe' 'openssl.exe' 'e3a54837735bdab319ab46de7a3473dca6ad1d8efcec12065b48034557ee6f79'
$zip = Get-CheckedDownload 'https://github.com/dscharrer/innoextract/releases/download/1.9/innoextract-1.9-windows.zip' 'inno.zip' '6989342c9b026a00a72a38f23b62a8e6a22cc5de69805cf47d68ac2fec993065'
Expand-Archive -LiteralPath $zip -DestinationPath "$env:RUNNER_TEMP/inno"
$stage = "$env:RUNNER_TEMP/openssl"
& "$env:RUNNER_TEMP/inno/innoextract.exe" --silent --output-dir $stage $setup
if ($LASTEXITCODE) { throw 'OpenSSL extraction failed' }
$base = New-Item -ItemType Directory -Force "$env:ProgramFiles/ClipperFeedBuild"
Move-Item -LiteralPath "$stage/app" -Destination "$base/OpenSSL-Win64"
. "$PSScriptRoot/cargo-static.ps1"
foreach ($name in 'X86_64_PC_WINDOWS_MSVC_OPENSSL_INCLUDE_DIR','X86_64_PC_WINDOWS_MSVC_OPENSSL_LIB_DIR','OPENSSL_DIR','OPENSSL_INCLUDE_DIR','OPENSSL_LIB_DIR','OPENSSL_STATIC') {
    "$name=$([Environment]::GetEnvironmentVariable($name))" >> $env:GITHUB_ENV
}
