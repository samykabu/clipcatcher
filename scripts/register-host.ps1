# Registers the ClipCatcher native messaging host with Chrome/Edge on Windows.
#
# Writes the host manifest JSON to %LOCALAPPDATA%\<Browser>\User Data\NativeMessagingHosts\
# AND creates the Windows per-user Native Messaging registry key:
#   HKCU\Software\Google\Chrome\NativeMessagingHosts\com.clipperfeed.host
#   HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.clipperfeed.host
# with (Default) = absolute manifest path.
#
# The allowed extensions come from extension-ids.json beside this script: the
# local build and the Chrome and Edge store copies have different IDs. An empty
# entry is skipped; any other value must be 32 lowercase letters from a to p.

[CmdletBinding()]
param(
    # Use these IDs instead of the ones in the file.
    [string[]] $ExtensionId,

    # JSON object of name and ID. Defaults to extension-ids.json beside this script.
    [string] $IdsFile,

    # Path to the built host exe. Defaults to the repo's release build.
    [string] $ExePath,

    # Browser: "Chrome" (default), "Edge", or "Both".
    [ValidateSet("Chrome", "Edge", "Both")]
    [string] $Browser = "Chrome",

    # Only supplied by setup when replacing an earlier installation.
    [string] $AutostartScript,
    [string] $OldName,
    [string] $NewName,
    [string] $AppPath,

    # Dry-run: show what would be done without making changes.
    [switch] $WhatIf
)

$ErrorActionPreference = "Stop"

# Not parameter defaults: the installer runs this with Windows PowerShell 5.1
# -File, where $PSScriptRoot is still empty while the parameters are bound.
if (-not $IdsFile) { $IdsFile = Join-Path $PSScriptRoot "extension-ids.json" }
if (-not $ExePath) { $ExePath = Join-Path $PSScriptRoot "..\target\release\clipperfeed-native-host.exe" }

if (-not $ExtensionId) {
    $Known = Get-Content -LiteralPath $IdsFile -Raw | ConvertFrom-Json
    $ExtensionId = @($Known.PSObject.Properties | ForEach-Object { $_.Value } | Where-Object { $_ -ne "" })
}
$ExtensionId = @($ExtensionId | Select-Object -Unique)
if ($ExtensionId.Count -eq 0) {
    throw "No extension ID in $IdsFile"
}
foreach ($Id in $ExtensionId) {
    if ($Id -isnot [string] -or $Id -cnotmatch '\A[a-p]{32}\z') {
        throw "Not an extension ID (32 letters from a to p): $Id"
    }
}

$HostManifestName = "com.clipperfeed.host"

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "Host exe not found: $ExePath (build with: cargo build -p clipperfeed-native-host --release)"
}
$ExePath = (Resolve-Path -LiteralPath $ExePath).Path

function Write-Manifest($Path, [byte[]] $Bytes) {
    $temp = Join-Path (Split-Path -LiteralPath $Path) ([IO.Path]::GetRandomFileName())
    try {
        [IO.File]::WriteAllBytes($temp, $Bytes)
        if ([IO.File]::Exists($Path)) {
            # A short-lived reader can block replacement during setup or rollback.
            for ($attempt = 0; ; $attempt++) {
                try {
                    [IO.File]::Replace($temp, $Path, [NullString]::Value)
                    break
                } catch [IO.IOException] {
                    # Sharing violation or ERROR_UNABLE_TO_REMOVE_REPLACED (both names intact).
                    if ($attempt -ge 5 -or $_.Exception.GetBaseException().HResult -notin 0x80070020, 0x80070497) { throw }
                    Start-Sleep -Milliseconds 100
                }
            }
        } else {
            [IO.File]::Move($temp, $Path)
        }
    } finally {
        [IO.File]::Delete($temp)
    }
}

function Read-Manifest($Path) {
    if (Test-Path -LiteralPath $Path) {
        return [Convert]::ToBase64String([IO.File]::ReadAllBytes($Path))
    }
}

function Read-Registration($Path) {
    if (Test-Path -LiteralPath $Path) {
        $key = Get-Item -LiteralPath $Path
        $value = $key.GetValue("", $null, "DoNotExpandEnvironmentNames")
        if ($null -ne $value -and $value -isnot [string]) {
            throw "Unexpected browser host registry value at $Path"
        }
        return $value
    }
}

$Origins = @($ExtensionId | ForEach-Object { "chrome-extension://$_/" })
$Manifest = [ordered]@{
    name              = $HostManifestName
    description       = "ClipCatcher native messaging host"
    path              = $ExePath
    type              = "stdio"
    allowed_origins   = $Origins
}
$bytes = [Text.Encoding]::UTF8.GetBytes(($Manifest | ConvertTo-Json -Depth 5))
$vendors = @{ Chrome = "Google\Chrome"; Edge = "Microsoft\Edge" }
$targets = if ($Browser -eq "Both") { "Chrome", "Edge" } else { $Browser }
$changes = @()
try {
    foreach ($target in $targets) {
        $vendor = $vendors[$target]
        $dir = Join-Path $env:LOCALAPPDATA "$vendor\User Data\NativeMessagingHosts"
        $file = Join-Path $dir "$HostManifestName.json"
        $reg = "HKCU:\Software\$vendor\NativeMessagingHosts\$HostManifestName"
        if ($WhatIf) {
            Write-Host "DRY-RUN: would register $HostManifestName for $target"
        } else {
            # The old manifest may allow IDs no longer shipped with this package.
            $previous = @{
                File = $file; Manifest = Read-Manifest $file
                Reg = $reg; HadKey = Test-Path -LiteralPath $reg
                Value = Read-Registration $reg
            }
            if (-not (Test-Path -LiteralPath $dir)) {
                New-Item -ItemType Directory -Path $dir -Force | Out-Null
            }
            $changes = @($previous) + $changes
            Write-Manifest $file $bytes
            if (-not $previous.HadKey) {
                New-Item -Path $reg -Force | Out-Null
            }
            Set-ItemProperty -LiteralPath $reg -Name "(Default)" -Value $file
            Write-Host "Registered $HostManifestName for $target"
        }
        Write-Host "  manifest: $file"
        Write-Host "  exe:      $ExePath"
        Write-Host "  origins:  $($Origins -join ' ')"
        Write-Host "  registry: $reg (Default) = $file"
    }
    # Keep both browser snapshots until the sign-in entry has moved.
    if ($AutostartScript -and -not $WhatIf) {
        & $AutostartScript -OldName $OldName -NewName $NewName -ExePath $AppPath
    }
} catch {
    $failed = $false
    foreach ($old in $changes) {
        try {
            if ($old.Manifest -cne (Read-Manifest $old.File)) {
                if ($null -eq $old.Manifest) {
                    [IO.File]::Delete($old.File)
                } else {
                    Write-Manifest $old.File ([Convert]::FromBase64String($old.Manifest))
                }
                if ($old.Manifest -cne (Read-Manifest $old.File)) { throw "Manifest mismatch" }
            }
        } catch {
            Write-Warning "Could not restore $($old.File): $_"
            $failed = $true
        }
        try {
            if (-not $old.HadKey) {
                if (Test-Path -LiteralPath $old.Reg) { Remove-Item -LiteralPath $old.Reg }
            } elseif ($old.Value -cne (Read-Registration $old.Reg)) {
                if ($null -eq $old.Value) {
                    Remove-ItemProperty -LiteralPath $old.Reg -Name "(Default)"
                } else {
                    Set-ItemProperty -LiteralPath $old.Reg -Name "(Default)" -Value $old.Value
                }
            }
            if ($old.HadKey -ne (Test-Path -LiteralPath $old.Reg) -or
                $old.Value -cne (Read-Registration $old.Reg)) { throw "Registry mismatch" }
        } catch {
            Write-Warning "Could not restore $($old.Reg): $_"
            $failed = $true
        }
    }
    if ($failed) {
        Write-Warning "Browser registration failed: $_"
        exit 2
    }
    throw
}
