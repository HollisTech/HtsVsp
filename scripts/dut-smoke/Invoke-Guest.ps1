<#
.SYNOPSIS
  Run a PowerShell payload on the w11test DUT with no interactive desktop.

.DESCRIPTION
  Stages the payload plus the self-terminating service wrapper (onboard/
  hermes-onboard.exe, built by onboard/build-onboard.cmd) into
  C:\\ProgramData\\hermes-smoke over SMB, runs it as NT AUTHORITY\\SYSTEM in
  session 0, waits for the exit marker, archives nothing (Run-Smoke.ps1 does
  that) and tears the service down.

  Two transports, both ending in the same SYSTEM session-0 service:

    -Transport Smb     (default) drive the SCM remotely. Every remote sc.exe call
                       costs ~21 s on this guest (runbook 4.3), so a run pays
                       ~60-90 s of harness overhead.
    -Transport Winrm   stage over SMB, then make ONE WinRM call which runs
                       guest-runsvc.ps1 on the guest; there the SCM calls are
                       local (~0.1-1 s) and the overhead collapses to the WinRM
                       round trip.

  SMB is the default because it is the channel proven 5x and it needs no
  credential at all (the SMB session is authorised by the logged-on token).
  WinRM needs the DUT's local admin, which is read from a file at run time --
  never from this repo (see docs/dut-runbook.md 2.3).

.PARAMETER Credential
  Credential for -Transport Winrm. When omitted, HERMES_DUT_PASS_FILE /
  ~/.dut-cred is read for the password of HERMES_DUT_USER (default 'dut').

.EXAMPLE
  .\\Invoke-Guest.ps1 -Payload .\\payload-smoke.ps1 -Name smoke
  .\\Invoke-Guest.ps1 -Payload .\\payload-smoke.ps1 -Name smoke -Transport Winrm
#>
param(
  [Parameter(Mandatory)][string]$Payload,
  [string]$Name = 'smoke',
  [int]$TimeoutSec = 1800,
  [ValidateSet('Smb', 'Winrm')][string]$Transport = 'Smb',
  [System.Management.Automation.PSCredential]$Credential,
  [string]$OnboardExe,
  [switch]$KeepService
)

$ErrorActionPreference = 'Stop'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

$dut      = if ($env:HERMES_DUT) { $env:HERMES_DUT } else { '192.168.1.33' }
$share    = "\\$dut\C`$\ProgramData\hermes-smoke"
$guestDir = 'C:\ProgramData\hermes-smoke'
$svc      = 'hermes-smoke'

if (-not (Test-Path $Payload)) { throw "payload not found: $Payload" }
if (-not (Test-Path $share))  { New-Item -ItemType Directory -Path $share -Force | Out-Null }

# ---- the wrapper: the repo build is authoritative -------------------------
# onboard/hermes-onboard.exe is built from hermes-onboard.cs by
# onboard/build-onboard.cmd (in-box csc.exe). There is deliberately no silent
# fallback to the guest's old 4 KB copy: a run on the wrong binary would look
# identical in the evidence.
if (-not $OnboardExe) { $OnboardExe = Join-Path $PSScriptRoot 'onboard\hermes-onboard.exe' }
$wrapper = Join-Path $share 'hermes-onboard.exe'
if (-not (Test-Path $OnboardExe)) {
  throw "no wrapper at $OnboardExe -- build it once: .\scripts\dut-smoke\onboard\build-onboard.cmd"
}
Copy-Item $OnboardExe $wrapper -Force
Write-Output ("onboard: staged from " + $OnboardExe + "  sha256=" +
              (Get-FileHash $OnboardExe -Algorithm SHA256).Hash.ToLower())

# ---- stage payload + boot.cmd --------------------------------------------
$guestPayload = Join-Path $guestDir "$Name.ps1"
Copy-Item $Payload (Join-Path $share "$Name.ps1") -Force
# -Transport Winrm runs this file on the guest (it is the body of the single
# remote call), so it is staged here for BOTH transports: the PowerShell path
# must not depend on a previous -- bash or otherwise -- having left it there.
# Staging is ~0.1 s; a missing copy fails as "no service, no exit marker".
$runsvc = Join-Path $PSScriptRoot 'guest-runsvc.ps1'
if (-not (Test-Path $runsvc)) { throw "missing guest-runsvc.ps1 next to Invoke-Guest.ps1" }
Copy-Item $runsvc (Join-Path $share 'guest-runsvc.ps1') -Force
Write-Output ("guest-runsvc: staged from " + $runsvc +
              "  sha256=" + (Get-FileHash $runsvc -Algorithm SHA256).Hash.ToLower())

foreach ($stale in @("$Name.log", "$Name.exit", "$Name.start", 'onboard.exit', 'onboard.log')) {
  Remove-Item (Join-Path $share $stale) -Force -ErrorAction SilentlyContinue
}

$boot = @"
@echo off
echo started %DATE% %TIME% > "$guestDir\$Name.start"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$guestPayload" >> "$guestDir\$Name.log" 2>&1
echo ExitCode=%ERRORLEVEL% > "$guestDir\$Name.exit"
"@
Set-Content -LiteralPath (Join-Path $share 'boot.cmd') -Value $boot -Encoding ASCII

# ---- run -----------------------------------------------------------------
$sw = [Diagnostics.Stopwatch]::StartNew()
if ($Transport -eq 'Smb') {
  # three remote sc.exe calls on a clean guest (create, start, delete), each
  # ~21 s on this DUT. There is no state probe: the wrapper exits by itself, so
  # a 1072/1073 on create is the only leftover signal and it is handled below
  # by clearing and re-creating -- same rule as invoke-guest.sh, and ~21 s
  # cheaper than probing the state first.
  # TRAP (F12): "binPath=" and its value are TWO arguments. One argument
  # containing "binPath= C:\path\x.exe" stores a leading space and every start
  # then fails with 87 ERROR_INVALID_PARAMETER.
  $mkArgs = @("\\$dut", 'create', $svc, 'binPath=', "`"$guestDir\hermes-onboard.exe`" $svc",
              'type=', 'own', 'start=', 'demand', 'obj=', 'LocalSystem')
  $create = & sc.exe @mkArgs 2>&1
  $createText = ($create -join ' ')
  Write-Output ("create: " + $createText)
  if ($LASTEXITCODE -eq 1072 -or $LASTEXITCODE -eq 1073 -or $createText -match '1072|1073') {
    # A leftover registration (--KeepService, a killed run) may point at a stale
    # ImagePath. Starting it would look identical in the evidence, so clear it
    # and create ours -- same rule as invoke-guest.sh.
    Write-Output 'create: 1073 (already registered) -- clearing it and retrying'
    & sc.exe "\\$dut" stop $svc 2>&1 | Out-Null
    & sc.exe "\\$dut" delete $svc 2>&1 | Out-Null
    Start-Sleep -Seconds 2
    $create = & sc.exe @mkArgs 2>&1
    $createText = ($create -join ' ')
    Write-Output ("create: " + $createText)
    if ($LASTEXITCODE -ne 0 -or $createText -match 'FAILED') {
      throw "sc create failed after clearing a stale registration ($LASTEXITCODE): $createText"
    }
  }
  elseif ($LASTEXITCODE -ne 0) { throw "sc create failed ($LASTEXITCODE): $createText" }
  $start = & sc.exe "\\$dut" start $svc 2>&1
  Write-Output ("start:  " + ($start -join ' '))
  if (($start -join ' ') -match 'FAILED') { throw "sc start failed: $start" }

  $exitFile = Join-Path $share "$Name.exit"
  while ($sw.Elapsed.TotalSeconds -lt $TimeoutSec) {
    if (Test-Path $exitFile) { break }
    Start-Sleep -Seconds 2
  }
  $payloadSec = [math]::Round($sw.Elapsed.TotalSeconds, 1)
  # wait for the wrapper's own marker: it is still finishing when boot.cmd
  # writes its exit file, and `sc delete` on a running service leaves it
  # "marked for deletion" (1072)
  $wsw = [Diagnostics.Stopwatch]::StartNew()
  while ($wsw.Elapsed.TotalSeconds -lt 30) {
    if (Test-Path (Join-Path $share 'onboard.exit')) { break }
    Start-Sleep -Milliseconds 250
  }
  if (-not $KeepService) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    $del = & sc.exe "\\$dut" delete $svc 2>&1
    if (($del -join ' ') -match '1072') {
      & sc.exe "\\$dut" stop $svc 2>&1 | Out-Null
      Start-Sleep -Seconds 2
      $del = & sc.exe "\\$dut" delete $svc 2>&1
    }
    Write-Output ("delete: " + ($del -join ' ') + "  (" + [math]::Round($t.Elapsed.TotalSeconds, 1) + " s)")
  }
  $sw.Stop()
  Write-Output ("--- smb transport: " + [math]::Round($sw.Elapsed.TotalSeconds, 1) +
                " s wall, of which " + $payloadSec + " s payload ---")
}
else {
  # ONE WinRM call. Everything else happens on the guest, where sc.exe is local.
  if (-not $Credential) {
    $user = if ($env:HERMES_DUT_USER) { $env:HERMES_DUT_USER } else { 'dut' }
    $file = if ($env:HERMES_DUT_PASS_FILE) { $env:HERMES_DUT_PASS_FILE } else { Join-Path $HOME '.dut-cred' }
    if (-not (Test-Path $file)) { throw "no password file at $file; pass -Credential or set HERMES_DUT_PASS_FILE" }
    $plain = (Get-Content -LiteralPath $file -Raw).Trim()
    $Credential = New-Object System.Management.Automation.PSCredential(
      $user, (ConvertTo-SecureString $plain -AsPlainText -Force))
  }
  $remote = {
    param($n, $t, $s)
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File 'C:\ProgramData\hermes-smoke\guest-runsvc.ps1' `
        -Name $n -TimeoutSec $t -Svc $s
    exit $LASTEXITCODE
  }
  $out = Invoke-Command -ComputerName $dut -Credential $Credential -Authentication Negotiate `
           -ScriptBlock $remote -ArgumentList $Name, $TimeoutSec, $svc 2>&1
  $sw.Stop()
  Write-Output (($out | Out-String).Trim())
  Write-Output ("--- winrm transport: " + [math]::Round($sw.Elapsed.TotalSeconds, 1) + " s wall (one Invoke-Command) ---")
}

# ---- report ----------------------------------------------------------------
Write-Output ("--- guest payload wall clock: " + [math]::Round($sw.Elapsed.TotalSeconds, 1) + " s ---")
$exitFile = Join-Path $share "$Name.exit"
if (Test-Path $exitFile) {
  Write-Output ("guest exit marker: " + ((Get-Content $exitFile -Raw).Trim()))
} else {
  Write-Output "guest exit marker: TIMEOUT"
}
$svcMark = Join-Path $share 'onboard.exit'
if (Test-Path $svcMark) {
  Write-Output "--- onboard.exit (wrapper) ---"
  Get-Content $svcMark -Raw | Write-Output
}
$logFile = Join-Path $share "$Name.log"
if (Test-Path $logFile) {
  Write-Output "--- guest log: $logFile ---"
  Get-Content $logFile -Raw | Write-Output
} else {
  Write-Output "no guest log produced"
}
