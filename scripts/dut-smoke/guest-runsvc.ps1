<#
.SYNOPSIS
  Run on the DUT: create/start the smoke service, wait for the payload, delete it.

.DESCRIPTION
  This is the body of the WinRM transport's SINGLE remote call. It performs
  locally the same SCM work the SMB transport performs remotely -- and local
  sc.exe calls cost ~0.1-1 s here versus ~21 s each over the network
  (runbook 4.3), which is where the whole time saving comes from.

  It stages nothing: invoke-guest.sh / Invoke-Guest.ps1 have already put
  hermes-onboard.exe, <Name>.ps1 and boot.cmd in $GuestDir over SMB.

  The payload still runs as NT AUTHORITY\SYSTEM in session 0 (through the
  service), so the 13-check payload behaves identically on both transports.

.NOTES
  Prints CREATE_SECONDS / START_SECONDS / PAYLOAD_SECONDS / WRAPPER_SECONDS /
  TEARDOWN_SECONDS / TOTAL_SECONDS and both exit markers, then exits with the
  payload's failed-check count parsed out of <Name>.exit.
#>
param(
  [string]$Name      = 'smoke',
  [string]$GuestDir  = 'C:\ProgramData\hermes-smoke',
  [string]$Svc       = 'hermes-smoke',
  [int]$TimeoutSec   = 900
)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

$exe      = Join-Path $GuestDir 'hermes-onboard.exe'
$exitFile = Join-Path $GuestDir "$Name.exit"
$svcMark  = Join-Path $GuestDir 'onboard.exit'
$total    = [Diagnostics.Stopwatch]::StartNew()

Write-Output ("host=" + $env:COMPUTERNAME + " whoami=" + [Security.Principal.WindowsIdentity]::GetCurrent().Name +
              " session=" + [Diagnostics.Process]::GetCurrentProcess().SessionId)
if (-not (Test-Path $exe)) { Write-Output "ERROR wrapper missing: $exe"; exit 90 }

# a previous instance must not shadow this run
$q = & sc.exe query $Svc 2>&1 | Out-String
if ($q -notmatch '1060') {
  Write-Output "clearing a previous instance of $Svc"
  & sc.exe stop $Svc 2>&1 | Out-Null
  Start-Sleep -Seconds 1
  & sc.exe delete $Svc 2>&1 | Out-Null
  Start-Sleep -Seconds 1
}

# TRAP (F12): "binPath=" and its value must be TWO arguments. One argument
# containing "binPath= C:\path\x.exe" is stored with a leading space and every
# start then fails with 87 ERROR_INVALID_PARAMETER. The same applies to every
# other option: sc.exe wants "type=" and "own" as separate argv items.
$sw = [Diagnostics.Stopwatch]::StartNew()
$c  = & sc.exe create $Svc "binPath=" "`"$exe`" $Svc" "type=" own "start=" demand "obj=" LocalSystem 2>&1 | Out-String
$createSec = [math]::Round($sw.Elapsed.TotalSeconds, 2)
Write-Output ("create: " + ($c.Trim() -replace "`r?`n", ' '))

$sw.Restart()
$s  = & sc.exe start $Svc 2>&1 | Out-String
$startSec = [math]::Round($sw.Elapsed.TotalSeconds, 2)
$startOne = ($s -replace "`r?`n", ' ').Trim()
Write-Output ("start:  " + $startOne.Substring(0, [Math]::Min(140, $startOne.Length)))

$payloadSec = 0; $wrapperSec = 0
if ($startOne -match 'FAILED') {
  Write-Output "start failed -- not waiting, tearing the service down"
} else {
  $sw.Restart()
  while ($true) {
    if (Test-Path $exitFile) { break }
    if ($sw.Elapsed.TotalSeconds -ge $TimeoutSec) { break }
    Start-Sleep -Milliseconds 500
  }
  $payloadSec = [math]::Round($sw.Elapsed.TotalSeconds, 1)

  # the wrapper is not finished the instant boot.cmd writes its marker: wait for
  # onboard.exit so `sc delete` hits a STOPPED service (no 1072 window)
  $sw.Restart()
  while ($sw.Elapsed.TotalSeconds -lt 30) { if (Test-Path $svcMark) { break }; Start-Sleep -Milliseconds 250 }
  $wrapperSec = [math]::Round($sw.Elapsed.TotalSeconds, 1)
}

$sw.Restart()
$d = & sc.exe delete $Svc 2>&1 | Out-String
if ($d -match '1072') {
  Write-Output "delete: 1072 -- stopping and retrying"
  & sc.exe stop $Svc 2>&1 | Out-Null
  Start-Sleep -Seconds 2
  $d = & sc.exe delete $Svc 2>&1 | Out-String
}
$teardownSec = [math]::Round($sw.Elapsed.TotalSeconds, 2)
$total.Stop()

$markExit = if (Test-Path $exitFile) { (Get-Content $exitFile -Raw).Trim() } else { 'TIMEOUT' }
Write-Output ("SERVICE_EXIT_MARKER=" + $markExit)
if (Test-Path $svcMark) { Write-Output ("ONBOARD_EXIT=" + ((Get-Content $svcMark -Raw).Trim() -replace "`r?`n", ' ')) }
Write-Output ("CREATE_SECONDS="   + $createSec)
Write-Output ("START_SECONDS="    + $startSec)
Write-Output ("PAYLOAD_SECONDS="  + $payloadSec)
Write-Output ("WRAPPER_SECONDS="  + $wrapperSec)
Write-Output ("TEARDOWN_SECONDS=" + $teardownSec)
Write-Output ("TOTAL_SECONDS="    + [math]::Round($total.Elapsed.TotalSeconds, 1))

if ($markExit -match 'ExitCode=(\d+)') { exit [int]$Matches[1] }
exit 1
