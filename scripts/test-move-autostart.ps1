# Tests scripts/move-autostart.ps1 on made-up registry keys of its own. It never opens the real Run key.
# Run with Windows PowerShell 5.1, as the installer does:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/test-move-autostart.ps1
$ErrorActionPreference = 'Stop'
$base = "HKCU:\Software\ClipCatcherTest-$([guid]::NewGuid())"
$run = "$base\Run"
$approved = "$base\StartupApproved\Run"
$script = Join-Path $PSScriptRoot 'move-autostart.ps1'
$exe = 'C:\Users\Someone Invented\AppData\Local\ClipCatcher\clipperfeed-desktop.exe'
$failed = 0
function Reset { if (Test-Path $base) { Remove-Item $base -Recurse -Force }; New-Item $run, $approved -Force | Out-Null }
function Move-It { & $script -OldName ClipperFeed -NewName ClipCatcher -ExePath $exe -RunKey $run -ApprovedKey $approved | Out-Null }
function Names($key) { @((Get-Item $key).GetValueNames() | Sort-Object) -join ',' }
function Check($name, [scriptblock]$body) {
    try { Reset; & $body; Write-Host "ok   $name" } catch { $script:failed++; Write-Host "FAIL $name`n     $_" }
}
function Same($got, $want) { if ("$got" -cne "$want") { throw "got '$got', wanted '$want'" } }
try {
    Check 'autostart on: the entry moves to the new name and the new exe' {
        Set-ItemProperty $run ClipperFeed '"C:\Old\ClipperFeed\clipperfeed-desktop.exe"'
        Set-ItemProperty $run Other 'other.exe'
        Move-It
        Same (Names $run) 'ClipCatcher,Other'
        Same (Get-ItemProperty $run).ClipCatcher ('"' + $exe + '"')
        Same (Get-ItemProperty $run).Other 'other.exe'
        Same (Names $approved) ''
    }
    Check 'never turned on: nothing is created' {
        Move-It
        Same (Names $run) ''
        Same (Names $approved) ''
    }
    Check 'turned off in Task Manager: stays off under the new name' {
        $off = [byte[]](3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8)
        Set-ItemProperty $run ClipperFeed '"C:\Old\ClipperFeed\clipperfeed-desktop.exe"'
        Set-ItemProperty $approved ClipperFeed $off -Type Binary
        Move-It
        Same (Names $run) 'ClipCatcher'
        Same (Names $approved) 'ClipCatcher'
        Same ((Get-ItemProperty $approved).ClipCatcher -join ' ') ($off -join ' ')
    }
    Check 'a leftover approval without an entry is removed, not carried' {
        Set-ItemProperty $approved ClipperFeed ([byte[]](2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)) -Type Binary
        Move-It
        Same (Names $run) ''
        Same (Names $approved) ''
    }
    Check 'run twice: the second run changes nothing' {
        Set-ItemProperty $run ClipperFeed '"C:\Old\ClipperFeed\clipperfeed-desktop.exe"'
        Move-It; Move-It
        Same (Names $run) 'ClipCatcher'
        Same (Get-ItemProperty $run).ClipCatcher ('"' + $exe + '"')
    }
    Check 'no approval key on this Windows: the entry still moves' {
        Remove-Item "$base\StartupApproved" -Recurse -Force
        Set-ItemProperty $run ClipperFeed '"C:\Old\ClipperFeed\clipperfeed-desktop.exe"'
        Move-It
        Same (Names $run) 'ClipCatcher'
    }
} finally {
    if (Test-Path $base) { Remove-Item $base -Recurse -Force }
}
if ($failed) { Write-Host "$failed failed"; exit 1 }
Write-Host 'All autostart move checks passed'
