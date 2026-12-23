<#
  Read-path diagnosis, phase 3 -- instrumented driver 1.0.0.89 on w11test.

  1.0.0.89 is the SAME instrumentation as 1.0.0.88 with one fix: processRequest
  now captures WSAGetLastError() immediately after recv() instead of after the
  diagnostic log call (the log's own Win32 calls clobbered the last error in
  the 88 run, which made the driver treat EWOULDBLOCK as a dead connection).

  Sequence, each run on a freshly restarted device:
    T1 install 1.0.0.89 and prove the DUT is running it (module version + hash)
    T2 trace 3 + restart
    T3 probe-read.exe run #1 (all read scenarios on one live connection)
    T4 restart + probe-read.exe run #2 (reproducibility)
    T5 trace 0 and copy the diag log as evidence
#>
param(
  [string]$DiagDir = 'C:\ProgramData\hermes-diag',
  [int]$Port      = 7404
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
  $null = $global:Results.Add([pscustomobject]@{
    id = $id; what = $what; pass = [bool]$ok;
    seconds = [math]::Round($sw.Elapsed.TotalSeconds,1) })
  Log ("[$id] " + $(if ($ok) {'ok'} else {'FAILED'}) + "  " + [math]::Round($sw.Elapsed.TotalSeconds,1) + "s")
}

$pkg     = Join-Path $DiagDir 'package'
$vsp     = Join-Path $pkg 'vspControl.exe'
$exe     = Join-Path $DiagDir 'probe-read.exe'
$diagLog = 'C:\ProgramData\HtsVsp-diag.log'
$inst    = 'ROOT\PORTS\0000'

function Report  { (& $vsp --report 2>&1 | Out-String).Trim() }
function Flat($t) { ($t -replace "`r?`n", ' | ') }
function ShowDiag($howMany) {
  if (-not (Test-Path $diagLog)) { Log "  (no diag log)"; return }
  $lines = @(Get-Content $diagLog)
  Log ("  diag log: " + $lines.Count + " lines; showing last $howMany")
  $start = [Math]::Max(0, $lines.Count - $howMany)
  for ($i = $start; $i -lt $lines.Count; $i++) { Log ("  D| " + $lines[$i]) }
}

function RestartDut {
  $o = (& pnputil.exe /restart-device $inst 2>&1 | Out-String).Trim()
  Log ("  pnputil /restart-device :: " + (Flat $o))
  for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Milliseconds 500
    $d = Get-PnpDevice -InstanceId $inst -ErrorAction SilentlyContinue
    if (-not $d -or $d.Status -ne 'OK') { continue }
    $sc = Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue
    $hasCom = $false
    if ($sc) { foreach ($p in $sc.PSObject.Properties) { if ($p.Value -eq 'COM3') { $hasCom = $true } } }
    if ($hasCom) { Log ("  device OK and COM3 present after " + (($i+1)*0.5) + "s"); return $true }
  }
  Log "  WARNING: device did not come back to OK + COM3 within 30s"
  return $false
}

function InvokeProbe($tag) {
  Log ("  running $exe '\\.\COM3' $Port")
  $o = (& $exe '\\.\COM3' $Port 2>&1 | Out-String).Trim()
  $rc = $LASTEXITCODE
  # keep the log readable: fold the repeated per-scenario REPORT lines out
  Log ($o -split "`r?`n" | Where-Object { $_ -notmatch '^REPORT before' } | Out-String).Trim()
  Log ("  probe exit=$rc")
  return $rc
}

Log ("DIAG3 START " + (Get-Date).ToString('o') + "  host=" + $env:COMPUTERNAME +
     "  user=" + [Security.Principal.WindowsIdentity]::GetCurrent().Name)

Step 'T1-install-89' 'install 1.0.0.89 and prove it is the loaded binary' {
  $pre = (& pnputil.exe /add-driver (Join-Path $pkg 'htsvsp.inf') /install 2>&1 | Out-String).Trim()
  Log ("  pnputil: " + (Flat $pre))
  $null = RestartDut
  $dv  = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
  $inf = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverInfPath' -ErrorAction SilentlyContinue).Data
  Log ("  active driver: inf=$inf version=$dv (expect 1.0.0.89)")
  Get-Process WUDFHost -ErrorAction SilentlyContinue | ForEach-Object {
    try {
      $m = Get-Process -Id $_.Id -Module -ErrorAction Stop | Where-Object { $_.ModuleName -eq 'HtsVsp.dll' }
      if ($m) {
        Log ("  loaded: pid=" + $_.Id + " ver=" + $m.FileVersionInfo.FileVersion +
             " sha256=" + (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower())
      }
    } catch {}
  }
  if ($dv -notlike '1.0.0.89*') { throw "device is running $dv, not 1.0.0.89" }
}

Step 'T2-setup-run1' 'trace 3 then restart the device' {
  Remove-Item $diagLog -Force -ErrorAction SilentlyContinue
  $null = RestartDut
  Log ("  trace: " + (Flat ((& $vsp --trace 3 2>&1 | Out-String).Trim())))
  Log ("  report: " + (Flat (Report)))
}

Step 'T3-probe-run1' 'fresh device: native C client, five read scenarios on one live connection' {
  $rc = InvokeProbe 'run1'
  Log ("  report after: " + (Flat (Report)))
  ShowDiag 80
  "probe exit=$rc"
}

Step 'T4-probe-run2' 'restart the device, repeat: same five scenarios' {
  $null = RestartDut
  Log ("  trace: " + (Flat ((& $vsp --trace 3 2>&1 | Out-String).Trim())))
  $rc = InvokeProbe 'run2'
  Log ("  report after: " + (Flat (Report)))
  ShowDiag 80
  "probe exit=$rc"
}

Step 'T5-teardown' 'trace 0, archive the diag log' {
  Log ("  trace: " + (Flat ((& $vsp --trace 0 2>&1 | Out-String).Trim())))
  if (Test-Path $diagLog) {
    Copy-Item $diagLog (Join-Path $DiagDir 'HtsVsp-diag89.log') -Force
    Log ("  copied: " + @(Get-Content $diagLog).Count + " lines")
  }
  Log ("  final report: " + (Flat (Report)))
}

Log ""
Log "================ SUMMARY ================"
Log (($global:Results | Select-Object id, pass, seconds | Format-Table -AutoSize | Out-String).Trim())
$global:Results | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $DiagDir 'probe3-result.json') -Encoding UTF8
exit 0
