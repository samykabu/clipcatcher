# Headless registration tests for the Edge/Chrome native messaging host
# (RS-9 / F21, T017/T022).
#
# Runs register-host.ps1 / unregister-host.ps1 against a TEMP LOCALAPPDATA
# (never the real one) and asserts:
#   1. Edge registration writes the Edge manifest + HKCU key with
#      allowed_origins exactly chrome-extension://<id>/.
#   2. Registering Edge does not create a Chrome profile.
#   3. Unregistering Edge removes only the Edge artifacts.
#   4. Registering Chrome after Edge leaves the Edge artifacts untouched.
#   5. A clean-profile Edge registration creates only the Edge profile root.
#   6. Without -ExtensionId, every ID in extension-ids.json is allowed.
#   7. The installer's own command line works: Windows PowerShell 5.1, -File,
#      with the scripts and the ID file copied to a folder with a space.
#
# -NoRegistry keeps the registry writes in memory, so a real registration on
# this PC is not touched.
#
# Requires a built host exe (cargo build -p clipperfeed-native-host --release).
# Run: pwsh -NoProfile -File scripts/test-register-host.ps1

[CmdletBinding()]
param(
    [string] $ExePath,
    [switch] $NoRegistry
)

$ErrorActionPreference = "Stop"
if (-not $ExePath) { $ExePath = Join-Path $PSScriptRoot "..\target\release\clipperfeed-native-host.exe" }

# The extension ID is the Chromium ID derived from the published key in
# apps/extension/manifest.json (shared by Chrome and Edge).
$ExtensionId = "mmeglmijabmlcanjieiamdbbegmpfcdd"
$HostName = "com.clipperfeed.host"

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "Host exe not found: $ExePath (build with: cargo build -p clipperfeed-native-host --release)"
}
$ExePath = (Resolve-Path -LiteralPath $ExePath).Path

$failures = @()
function Assert-True([bool] $Condition, [string] $Message) {
    if (-not $Condition) {
        $script:failures += $Message
        Write-Host "FAIL: $Message"
    } else {
        Write-Host "ok:   $Message"
    }
}
function Assert-Equal($Expected, $Actual, [string] $Message) {
    Assert-True ($Expected -eq $Actual) "$Message (expected '$Expected', got '$Actual')"
}

if ($NoRegistry) {
    # The scripts under test find these functions before the real commands.
    $global:FakeRegistry = @{}
    function global:Test-Path([string] $Path, [string] $LiteralPath, [string] $PathType = "Any") {
        $at = "$Path$LiteralPath"
        if ($at -like "HKCU:*") { return $global:FakeRegistry.ContainsKey($at) }
        Microsoft.PowerShell.Management\Test-Path -LiteralPath $at -PathType $PathType
    }
    function global:New-Item([string] $Path, [string] $ItemType, [switch] $Force) {
        if ($Path -like "HKCU:*") { $global:FakeRegistry[$Path] = $null; return }
        Microsoft.PowerShell.Management\New-Item -Path $Path -ItemType $ItemType -Force:$Force
    }
    function global:Set-ItemProperty([string] $LiteralPath, [string] $Name, $Value) {
        if ($LiteralPath -notlike "HKCU:*") { throw "Unexpected path $LiteralPath" }
        if ($LiteralPath -eq $global:IgnoreRestore -and $Value -eq "custom.json") { return }
        $global:FakeRegistry[$LiteralPath] = $Value
        if ($LiteralPath -eq $global:FailOnce) {
            $global:FailOnce = $null
            throw "Injected Edge failure"
        }
    }
    function global:Get-Item([string] $LiteralPath) {
        if ($LiteralPath -notlike "HKCU:*") { throw "Unexpected path $LiteralPath" }
        if ($LiteralPath -eq $RunKey -and $global:FakeRegistry.ContainsKey($RunKey)) {
            Assert-Equal $EdgeManifest $global:FakeRegistry[$EdgeReg] "Edge switched before autostart"
            Assert-Equal $ExePath (Get-Content -LiteralPath $ChromeManifest -Raw | ConvertFrom-Json).path "Chrome switched before autostart"
            throw "Injected autostart failure"
        }
        $key = [pscustomobject]@{ Value = $global:FakeRegistry[$LiteralPath] }
        $key | Add-Member ScriptMethod GetValue { $this.Value }
        return $key
    }
    function global:Remove-ItemProperty([string] $LiteralPath, [string] $Name) {
        $global:FakeRegistry[$LiteralPath] = $null
    }
    function global:Get-ItemProperty([string] $LiteralPath, [string] $Name) {
        [pscustomobject]@{ "(Default)" = $global:FakeRegistry[$LiteralPath] }
    }
    function global:Remove-Item([string] $LiteralPath, [switch] $Recurse, [switch] $Force) {
        if ($LiteralPath -like "HKCU:*") { $global:FakeRegistry.Remove($LiteralPath); return }
        Microsoft.PowerShell.Management\Remove-Item -LiteralPath $LiteralPath -Recurse:$Recurse -Force:$Force -ErrorAction SilentlyContinue
    }
}

# Isolated temp LOCALAPPDATA for the whole run.
$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("clipperfeed-reg-test-" + [System.IO.Path]::GetRandomFileName())
$BackupLocalAppData = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $TempRoot
try {
    $Register = Join-Path $PSScriptRoot "register-host.ps1"
    $Unregister = Join-Path $PSScriptRoot "unregister-host.ps1"
    $EdgeManifest = Join-Path $TempRoot "Microsoft\Edge\User Data\NativeMessagingHosts\$HostName.json"
    $ChromeManifest = Join-Path $TempRoot "Google\Chrome\User Data\NativeMessagingHosts\$HostName.json"
    $EdgeReg = "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostName"
    $ChromeReg = "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostName"

    # 1. Edge registration: manifest + registry key, exact origin.
    & $Register -ExtensionId $ExtensionId -ExePath $ExePath -Browser Edge | Out-Null
    Assert-True (Test-Path -LiteralPath $EdgeManifest) "Edge manifest written"
    Assert-True (Test-Path -LiteralPath $EdgeReg) "Edge registry key written"
    $manifest = Get-Content -LiteralPath $EdgeManifest -Raw | ConvertFrom-Json
    Assert-Equal $HostName $manifest.name "manifest name is the host name"
    Assert-Equal $ExePath $manifest.path "manifest path points at the built host exe"
    Assert-Equal "stdio" $manifest.type "manifest type is stdio"
    Assert-True (@($manifest.allowed_origins).Count -eq 1) "manifest has exactly one allowed origin"
    Assert-Equal "chrome-extension://$ExtensionId/" $manifest.allowed_origins[0] "allowed origin is exactly chrome-extension://<id>/"
    Assert-Equal $EdgeManifest (Get-ItemProperty -LiteralPath $EdgeReg -Name "(Default)")."(Default)" "Edge registry (Default) points at the Edge manifest"

    # 2. Registering Edge does not create a Chrome profile.
    Assert-True (-not (Test-Path (Join-Path $TempRoot "Google\Chrome\User Data"))) "no Chrome profile created by Edge registration"

    # 3. Unregistering Edge removes only the Edge artifacts.
    & $Unregister -Browser Edge | Out-Null
    Assert-True (-not (Test-Path -LiteralPath $EdgeManifest)) "Edge manifest removed"
    Assert-True (-not (Test-Path -LiteralPath $EdgeReg)) "Edge registry key removed"
    # Idempotent: a second unregister succeeds.
    & $Unregister -Browser Edge | Out-Null
    Assert-True ($true) "second Edge unregister is idempotent"

    # 4. Registering Chrome after Edge leaves the Edge artifacts untouched.
    & $Register -ExtensionId $ExtensionId -ExePath $ExePath -Browser Edge | Out-Null
    $edgeBefore = Get-Content -LiteralPath $EdgeManifest -Raw
    & $Register -ExtensionId $ExtensionId -ExePath $ExePath -Browser Chrome | Out-Null
    Assert-True (Test-Path -LiteralPath $ChromeManifest) "Chrome manifest written"
    Assert-Equal $edgeBefore (Get-Content -LiteralPath $EdgeManifest -Raw) "Edge manifest unchanged by Chrome registration"
    Assert-True (Test-Path -LiteralPath $EdgeReg) "Edge registry key still present after Chrome registration"

    if ($NoRegistry) {
        $oldId = "a" * 32
        # Deny delete sharing, first throughout registration, then until the first retry.
        $lock = [IO.File]::Open($ChromeManifest, "Open", "Read", "ReadWrite")
        try {
            $blocked = $false
            try { & $Register -ExtensionId $oldId -ExePath $Register -Browser Chrome | Out-Null }
            catch [IO.IOException] { $blocked = $true }
            Assert-True $blocked "persistent lock reaches setup"
            Assert-Equal $ExePath (Get-Content -LiteralPath $ChromeManifest -Raw | ConvertFrom-Json).path "locked Chrome manifest preserved"
            & {
                function Start-Sleep([int] $Milliseconds) { $lock.Dispose() }
                & $Register -ExtensionId $oldId -ExePath $Register -Browser Chrome | Out-Null
            }
            Assert-Equal $Register (Get-Content -LiteralPath $ChromeManifest -Raw | ConvertFrom-Json).path "Chrome updated after temporary lock"
        } finally {
            $lock.Dispose()
        }
        $oldChrome = [IO.File]::ReadAllBytes($ChromeManifest)
        $global:FakeRegistry[$EdgeReg] = "custom.json"
        $global:FailOnce = $EdgeReg
        $errorText = ""
        try { & $Register -Browser Both -ExePath $ExePath } catch { $errorText = $_.Exception.Message }
        Assert-Equal "Injected Edge failure" $errorText "failure after both writes reaches setup"
        $global:FailOnce = $null
        Assert-True ([Convert]::ToBase64String($oldChrome) -ceq [Convert]::ToBase64String([IO.File]::ReadAllBytes($ChromeManifest))) "Chrome keeps exact earlier executable and extension IDs"
        Assert-Equal $edgeBefore (Get-Content -LiteralPath $EdgeManifest -Raw) "Edge manifest restored"
        Assert-Equal "custom.json" $global:FakeRegistry[$EdgeReg] "custom Edge registration restored"

        $RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
        $global:FakeRegistry[$RunKey] = "old"
        $errorText = ""
        try {
            & $Register -Browser Both -ExePath $ExePath -AutostartScript (Join-Path $PSScriptRoot "move-autostart.ps1") -OldName Old -NewName New -AppPath $ExePath
        } catch { $errorText = $_.Exception.Message }
        Assert-Equal "Injected autostart failure" $errorText "autostart failure reaches setup"
        Assert-True ([Convert]::ToBase64String($oldChrome) -ceq [Convert]::ToBase64String([IO.File]::ReadAllBytes($ChromeManifest))) "autostart failure restores earlier Chrome IDs and executable"
        Assert-Equal $ChromeManifest $global:FakeRegistry[$ChromeReg] "Chrome registration preserved"
        Assert-Equal $edgeBefore (Get-Content -LiteralPath $EdgeManifest -Raw) "autostart failure restores Edge manifest"
        Assert-Equal "custom.json" $global:FakeRegistry[$EdgeReg] "autostart failure restores custom Edge registration"

        $global:FakeRegistry[$ChromeReg] = $null
        & $Unregister -Browser Edge | Out-Null
        $global:FailOnce = $EdgeReg
        try { & $Register -Browser Both -ExePath $ExePath } catch { if ($_ -notmatch "Injected Edge") { throw } }
        Assert-True ($global:FakeRegistry.ContainsKey($ChromeReg) -and $null -eq $global:FakeRegistry[$ChromeReg]) "existing key without a default preserved"
        Assert-True (-not (Test-Path $EdgeReg) -and -not (Test-Path $EdgeManifest)) "new Edge artifacts rolled back"

        $global:FakeRegistry[$ChromeReg] = "custom.json"
        $global:IgnoreRestore = $ChromeReg
        $global:FailOnce = $EdgeReg
        & $Register -Browser Both -ExePath $ExePath
        Assert-Equal 2 $LASTEXITCODE "silent registry restoration failure reported to setup"
        $global:IgnoreRestore = $null
    }

    # 5. Clean-profile Edge registration: only the Edge profile root exists.
    $FreshRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("clipperfeed-reg-clean-" + [System.IO.Path]::GetRandomFileName())
    $env:LOCALAPPDATA = $FreshRoot
    try {
        & $Register -ExtensionId $ExtensionId -ExePath $ExePath -Browser Edge | Out-Null
        Assert-True (Test-Path (Join-Path $FreshRoot "Microsoft\Edge\User Data\NativeMessagingHosts\$HostName.json")) "clean Edge profile has the manifest"
        Assert-True (-not (Test-Path (Join-Path $FreshRoot "Google\Chrome"))) "clean Edge registration creates no Chrome directory"
    } finally {
        Remove-Item -LiteralPath $FreshRoot -Recurse -Force -ErrorAction SilentlyContinue
    }

    # 6. IDs from the file: all of them in both browsers, empty ones skipped.
    $IdsRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("clipperfeed-reg-ids-" + [System.IO.Path]::GetRandomFileName())
    $env:LOCALAPPDATA = $IdsRoot
    try {
        New-Item -Path $IdsRoot -ItemType Directory -Force | Out-Null
        $IdsFile = Join-Path $IdsRoot "ids.json"
        $Store = "abcdefghijklmnopabcdefghijklmnop"
        [System.IO.File]::WriteAllText($IdsFile, "{`"localDev`":`"$ExtensionId`",`"chromeStore`":`"$Store`",`"edgeStore`":`"`"}")
        & $Register -IdsFile $IdsFile -ExePath $ExePath -Browser Both | Out-Null
        foreach ($folder in "Microsoft\Edge", "Google\Chrome") {
            $file = Join-Path $IdsRoot "$folder\User Data\NativeMessagingHosts\$HostName.json"
            $origins = @((Get-Content -LiteralPath $file -Raw | ConvertFrom-Json).allowed_origins)
            Assert-Equal "chrome-extension://$ExtensionId/ chrome-extension://$Store/" ($origins -join " ") "$folder allows every published ID"
        }
        & $Register -ExePath $ExePath -Browser Chrome | Out-Null
        $origins = @((Get-Content -LiteralPath $file -Raw | ConvertFrom-Json).allowed_origins)
        Assert-True ($origins -ccontains "chrome-extension://$ExtensionId/") "the repository's ID file is used by default"
        $before = Get-Content -LiteralPath $file -Raw
        foreach ($bad in '{"a":""}', '{"a":"*"}', '{"a":"ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP"}', ('{"a":"' + $Store + '\n"}'), ('{"a":"' + $Store + '","b":"short"}'), '{"a":["x"]}', 'not json') {
            [System.IO.File]::WriteAllText($IdsFile, $bad)
            $threw = $false
            try { & $Register -IdsFile $IdsFile -ExePath $ExePath -Browser Chrome | Out-Null } catch { $threw = $true }
            Assert-True $threw "refused ID file: $bad"
        }
        Assert-Equal $before (Get-Content -LiteralPath $file -Raw) "a refused ID file changes nothing"
    } finally {
        Remove-Item -LiteralPath $IdsRoot -Recurse -Force -ErrorAction SilentlyContinue
    }

    # 7. As the installer runs it. The registry can't be faked in another
    # process, so with -NoRegistry this is a dry run.
    $InstRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("clipperfeed reg inst-" + [System.IO.Path]::GetRandomFileName())
    $env:LOCALAPPDATA = $InstRoot
    try {
        New-Item -Path $InstRoot -ItemType Directory -Force | Out-Null
        foreach ($name in "register-host.ps1", "unregister-host.ps1", "extension-ids.json") {
            Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $InstRoot
        }
        $ids = @((Get-Content -LiteralPath (Join-Path $InstRoot "extension-ids.json") -Raw | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $_.Value } | Where-Object { $_ })
        $dry = @(if ($NoRegistry) { "-WhatIf" })
        foreach ($bits in "System32", "SysWOW64") {
            $shell = Join-Path $env:WINDIR "$bits\WindowsPowerShell\v1.0\powershell.exe"
            $common = @("-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File")
            $out = & $shell @common (Join-Path $InstRoot "register-host.ps1") -Browser Both -ExePath $ExePath @dry | Out-String
            Assert-Equal 0 $LASTEXITCODE "$bits Windows PowerShell registers as the installer does"
            foreach ($id in $ids) { Assert-True ($out.Contains("chrome-extension://$id/")) "$bits registration allows $id" }
            $out = & $shell @common (Join-Path $InstRoot "unregister-host.ps1") -Browser Both -ExePath $ExePath @dry | Out-String
            Assert-Equal 0 $LASTEXITCODE "$bits Windows PowerShell unregisters as the uninstaller does"
        }
        if (-not $NoRegistry) {
            Assert-True (-not (Test-Path -LiteralPath $ChromeReg)) "the uninstaller's command removes the Chrome key"
            Assert-True (-not (Test-Path -LiteralPath $EdgeReg)) "the uninstaller's command removes the Edge key"
        }
    } finally {
        Remove-Item -LiteralPath $InstRoot -Recurse -Force -ErrorAction SilentlyContinue
    }

    # Invalid extension IDs are refused before any write.
    $BadRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("clipperfeed-reg-bad-" + [System.IO.Path]::GetRandomFileName())
    $env:LOCALAPPDATA = $BadRoot
    try {
        $threw = $false
        try { & $Register -ExtensionId "INVALID_ID" -ExePath $ExePath -Browser Edge | Out-Null } catch { $threw = $true }
        Assert-True $threw "invalid extension ID is refused"
        Assert-True (-not (Test-Path (Join-Path $BadRoot "Microsoft\Edge"))) "invalid ID writes no manifest"
    } finally {
        Remove-Item -LiteralPath $BadRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
} finally {
    $env:LOCALAPPDATA = $BackupLocalAppData
    Remove-Item -LiteralPath $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    Write-Host "$($failures.Count) registration assertion(s) failed"
    exit 1
}
Write-Host "All registration assertions passed"
exit 0
