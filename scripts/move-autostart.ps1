# Carries the "open at sign-in" choice from the earlier product name to the new one.
#
# The app's autostart entry is a value under the current user's Run key, named after the product.
# After the rename the app looks for "ClipCatcher" and would neither see nor remove a "ClipperFeed"
# value. The installer runs this before it removes the earlier install:
#   Run\<OldName>               -> Run\<NewName> = "<ExePath>"   (only if the old value exists)
#   StartupApproved\Run\<Old>   -> StartupApproved\Run\<New>     (same bytes, so "off in Task Manager" stays off)
# Nothing is created when the person never turned autostart on. Running it twice changes nothing more.
#
# Windows PowerShell 5.1. The key parameters exist for the test, which uses made-up keys.

[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $OldName,
    [Parameter(Mandatory)][string] $NewName,
    # Full path of the newly installed main exe.
    [Parameter(Mandatory)][string] $ExePath,
    [string] $RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run',
    [string] $ApprovedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
)

$ErrorActionPreference = 'Stop'

function Get-Value($key, $name) {
    if (-not (Test-Path -LiteralPath $key)) { return $null }
    $item = Get-Item -LiteralPath $key
    if ($item.GetValueNames() -notcontains $name) { return $null }
    , $item.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
}

$old = Get-Value $RunKey $OldName
if ($null -ne $old) {
    # The quoted path. The app adds its own argument to the entry at its next start.
    Set-ItemProperty -LiteralPath $RunKey -Name $NewName -Value ('"' + $ExePath + '"') -Type String
    Remove-ItemProperty -LiteralPath $RunKey -Name $OldName
    Write-Host "Autostart moved from $OldName to $NewName"
} else {
    Write-Host "No autostart entry named $OldName"
}

$approved = Get-Value $ApprovedKey $OldName
if ($null -ne $approved) {
    if ($null -ne $old) {
        Set-ItemProperty -LiteralPath $ApprovedKey -Name $NewName -Value ([byte[]] $approved) -Type Binary
    }
    Remove-ItemProperty -LiteralPath $ApprovedKey -Name $OldName
}
