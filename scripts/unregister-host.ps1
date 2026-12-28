# Removes the ClipCatcher native messaging host registration created by
# register-host.ps1 for the given browser: both the manifest JSON and the
# per-user registry key. Idempotent: repeated uninstalls succeed.
#
# Only touches com.clipperfeed.host's own key and manifest file; never
# anything else in the Chrome/Edge profile tree or the registry.

[CmdletBinding()]
param(
    # Browser: "Chrome" (default), "Edge", or "Both".
    [ValidateSet("Chrome", "Edge", "Both")]
    [string] $Browser = "Chrome",

    # An installer removes the registration only if it belongs to its install path.
    [string] $ExePath,

    # Dry-run: show what would be removed without making changes.
    [switch] $WhatIf
)

$ErrorActionPreference = "Stop"

if ($Browser -eq "Both") {
    foreach ($target in "Chrome", "Edge") {
        & $PSCommandPath -Browser $target -ExePath $ExePath -WhatIf:$WhatIf
    }
    return
}

$HostManifestName = "com.clipperfeed.host"

$ProfileRoot = switch ($Browser) {
    "Chrome" { Join-Path $env:LOCALAPPDATA "Google\Chrome\User Data" }
    "Edge"   { Join-Path $env:LOCALAPPDATA "Microsoft\Edge\User Data" }
}
$TargetFile = Join-Path $ProfileRoot "NativeMessagingHosts\$HostManifestName.json"

$RegPath = switch ($Browser) {
    "Chrome" { "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostManifestName" }
    "Edge"   { "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostManifestName" }
}

if ($ExePath -and (Test-Path -LiteralPath $TargetFile)) {
    $InstalledPath = (Get-Content -LiteralPath $TargetFile -Raw | ConvertFrom-Json).path
    if ($InstalledPath -ne [System.IO.Path]::GetFullPath($ExePath)) {
        return
    }
}

if ($WhatIf) {
    Write-Host "DRY-RUN: would unregister $HostManifestName for $Browser"
    Write-Host "  manifest: $TargetFile (exists: $(Test-Path $TargetFile))"
    Write-Host "  registry: $RegPath"
    return
}

$removed = @()
if (Test-Path $TargetFile) {
    Remove-Item -LiteralPath $TargetFile -Force
    $removed += "manifest $TargetFile"
}
if (Test-Path $RegPath) {
    Remove-Item -LiteralPath $RegPath -Force
    $removed += "registry key $RegPath"
}

if ($removed.Count -gt 0) {
    Write-Host "Unregistered $HostManifestName for $Browser (removed $($removed -join ' and '))"
} else {
    Write-Host "Nothing to unregister: $TargetFile and $RegPath do not exist"
}
