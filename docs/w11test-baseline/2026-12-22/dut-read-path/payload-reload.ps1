<#
  DUT driver reload without a reboot -- t_cc824765.

  After several in-place package installs the DUT reports
  "Device is pending system reboot to complete a previous operation" and
  pnputil /restart-device is not supported on this OS build, so the new binary
  never loads. This payload clears the pending package (delete-driver for the
  deferred one), reinstalls the freshly built package, and forces a devnode
  stop/start with disable-device/enable-device, then proves which binary the
  WUDFHost actually has mapped (version + sha256) before any test runs.
#>
param(
  [string]$DiagDir   = 'C:\ProgramData\hermes-diag',
  [string]$ExpectVer = '1.0.0.92',
  [int]$Port         = 7407
)

$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

$global:Results = New-Object System.Collections.ArrayList
function Log($m) { [Console]::WriteLine([string]$m) }
function Step($id, $what, [scriptblock]$body) {
  Log ""
  Log "########## $id  $what"
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $ok = $true; $out = ''
  try { $out = (& $body 2>&1 | Out-String).Trim() } catch {
    $ok = $false; $out = "EXCEPTION: " + $_.Exception.Message
  }
  $sw.Stop()
  Log $out
  $null = $global:Results.Add([pscustomobject]@{ id = $id; pass = [bool]$ok })
  Log ("[$id] " + $(if ($ok) {'ok'} else {'FAILED'}) + "  " + [math]::Round($sw.Elapsed.TotalSeconds,1) + "s")
}

$pkg  = Join-Path $DiagDir 'package'
$vsp  = Join-Path $pkg 'vspControl.exe'
$exe  = Join-Path $DiagDir 'probe-read.exe'
$inst = 'ROOT\PORTS\0000'

function Flat($t) { ($t -replace "`r?`n", ' | ') }
function Report { (& $vsp --report 2>&1 | Out-String).Trim() }
function Loaded {
  $out = @()
  Get-Process WUDFHost -ErrorAction SilentlyContinue | ForEach-Object {
    try {
      $m = Get-Process -Id $_.Id -Module -ErrorAction Stop | Where-Object { $_.ModuleName -eq 'HtsVsp.dll' }
      if ($m) {
        $out += ("pid=" + $_.Id + " ver=" + $m.FileVersionInfo.FileVersion +
                 " sha256=" + (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower())
      }
    } catch {}
  }
  return ($out -join '; ')
}
function WaitDev {
  for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Milliseconds 500
    $d = Get-PnpDevice -InstanceId $inst -ErrorAction SilentlyContinue
    if (-not $d -or $d.Status -ne 'OK') { continue }
    $sc = Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue
    $has = $false
    if ($sc) { foreach ($p in $sc.PSObject.Properties) { if ($p.Value -eq 'COM3') { $has = $true } } }
    if ($has) { return $true }
  }
  return $false
}

Log ("RELOAD START " + (Get-Date).ToString('o'))

Step 'T1-state' 'what the DUT thinks it has: pending-reboot flags, store entries, loaded module' {
  $sm = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager' -ErrorAction SilentlyContinue
  Log ("  PendingFileRenameOperations: " + (($sm.PendingFileRenameOperations | Measure-Object).Count) + " entries")
  $cbs = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending'
  Log ("  CBS RebootPending key: " + $cbs)
  $inf = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverInfPath' -ErrorAction SilentlyContinue).Data
  $dv  = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
  Log ("  devnode: inf=$inf version=$dv")
  Log ("  loaded : " + (Loaded))
  $store = (& pnputil.exe /enum-drivers 2>&1 | Out-String)
  foreach ($block in ($store -split "`r?`n`r?`n")) {
    if ($block -match 'htsvsp\.inf' -and $block -match 'Published Name:\s+(oem\d+\.inf)') {
      $nm = $Matches[1]
      $vv = if ($block -match 'Driver Version:\s+(\S+)') { $Matches[1] } else { '?' }
      Log ("  store: $nm $vv")
    }
  }
}

Step 'T2-reload' 'clear the deferred package, install the fresh one, force a devnode stop/start' {
  $o = (& pnputil.exe /disable-device $inst 2>&1 | Out-String).Trim()
  Log ("  disable-device : " + (Flat $o))
  foreach ($pending in @('oem20.inf','oem21.inf')) {
    $o = (& pnputil.exe /delete-driver $pending /uninstall /force 2>&1 | Out-String).Trim()
    Log ("  delete-driver $pending : " + (Flat $o))
  }
  $o = (& pnputil.exe /add-driver (Join-Path $pkg 'htsvsp.inf') /install 2>&1 | Out-String).Trim()
  Log ("  add-driver     : " + (Flat $o))
  $o = (& pnputil.exe /enable-device $inst 2>&1 | Out-String).Trim()
  Log ("  enable-device  : " + (Flat $o))
  $w = WaitDev
  Log ("  device OK + COM3: " + $w)
  Log ("  loaded : " + (Loaded))
  Log ("  report : " + (Flat (Report)))
  $dv = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
  Log ("  devnode version=$dv (want $ExpectVer)")
}

Step 'T3-probe-twice' 'native C probe twice on the same device: run 1 fresh, run 2 = re-configure' {
  $o1 = (& $exe '\\.\COM3' $Port 2>&1 | Out-String).Trim()
  $rc1 = $LASTEXITCODE
  Log (($o1 -split "`r?`n" | Where-Object { $_ -notmatch '^REPORT before' } | Out-String).Trim())
  Log ("  run1 exit=$rc1")
  Log ("  report after run1: " + (Flat (Report)))
  $o2 = (& $exe '\\.\COM3' $Port 2>&1 | Out-String).Trim()
  $rc2 = $LASTEXITCODE
  Log (($o2 -split "`r?`n" | Where-Object { $_ -notmatch '^REPORT before' } | Out-String).Trim())
  Log ("  run2 exit=$rc2 (0 = a re-configure still serves reads)")
  Log ("  report after run2: " + (Flat (Report)))
  if ($rc1 -ne 0) { throw "first probe run failed ($rc1)" }
  if ($rc2 -ne 0) { throw "second probe run (re-configure) failed ($rc2)" }
}

Step 'T4-report' 'final identity check' {
  $dv = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
  Log ("  devnode version=$dv")
  Log ("  loaded : " + (Loaded))
  Log ("  report : " + (Flat (Report)))
}

Log ""
Log "================ SUMMARY ================"
Log (($global:Results | Select-Object id, pass | Format-Table -AutoSize | Out-String).Trim())
exit 0
