<#
.SYNOPSIS
  Run the DUT smoke test end to end and archive the evidence under docs/.

.DESCRIPTION
  Three steps, all unattended: stage the built package over SMB, run
  payload-smoke.ps1 on w11test as NT AUTHORITY\SYSTEM in session 0, then copy
  the guest-side artefacts back into docs/w11test-baseline/<date>/dut-smoke/.

  Run build-package.ps1 first (and stage-package.ps1 is called from here, so a
  build number that is not already in the driver store is what makes DUT-03 a
  genuine install rather than an idempotent 259).

.PARAMETER Tag
  Evidence file prefix, e.g. -Tag run5 -> run5-stage.txt, run5-smoke.log ...

.PARAMETER TimeoutSec
  How long to wait for the guest payload's exit marker.

.PARAMETER Transport
  Smb (default) drives the SCM remotely over SMB; Winrm makes one Invoke-Command
  call and drives the SCM locally on the guest. Both run the payload as
  NT AUTHORITY\SYSTEM in session 0. See docs/dut-runbook.md 2.1 and 5.5.

.EXAMPLE
  .\Run-Smoke.ps1 -Tag run5

.EXAMPLE
  .\Run-Smoke.ps1 -Tag run6 -Transport Winrm

.NOTES
  Nothing here needs WinRM or SSH: SMB (445) + the service control manager is
  the default transport. See docs/dut-runbook.md for the whole procedure.
#>
param(
  [string]$Tag = 'run1',
  [int]$TimeoutSec = 600,
  [ValidateSet('Smb', 'Winrm')][string]$Transport = 'Smb'
)
$ErrorActionPreference = 'Stop'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

# everything is resolved relative to this script, so the harness works from any
# clone -- no workspace or user-profile paths are baked in
$scripts = $PSScriptRoot
$repo    = Split-Path (Split-Path $scripts -Parent) -Parent
$dateTag = Get-Date -Format 'yyyy-MM-dd'
$outDir  = Join-Path $repo "docs\w11test-baseline\$dateTag\dut-smoke"
$null    = [IO.Directory]::CreateDirectory($outDir)
# UNC must be built in a DOUBLE-quoted string: a single-quoted
# '\\host\C$\dir' keeps its doubled backslashes literally and every Test-Path /
# Copy-Item on it fails. `$ escapes the $ in C$.
$dutIp   = if ($env:HERMES_DUT) { $env:HERMES_DUT } else { '192.168.1.33' }
$share   = "\\$dutIp\C`$\ProgramData\hermes-smoke"

# preflight: the sibling scripts and a built package must exist, or the failure
# below would surface as a confusing guest-side error. guest-runsvc.ps1 is the
# body of the single -Transport Winrm remote call: Invoke-Guest.ps1 stages it,
# but a missing one here would only show up as "no smoke-result.json archived".
foreach ($f in @('stage-package.ps1', 'Invoke-Guest.ps1', 'guest-runsvc.ps1', 'payload-smoke.ps1', 'onboard\hermes-onboard.exe')) {
  if (-not (Test-Path (Join-Path $scripts $f))) {
    if ($f -like 'onboard\*') { throw "missing $f -- build it once: .\scripts\dut-smoke\onboard\build-onboard.cmd" }
    throw "missing $f next to Run-Smoke.ps1"
  }
}
$dll = Join-Path $repo 'bin\Release\x64\htsVsp\HtsVsp.dll'
if (-not (Test-Path $dll)) { throw "no built package at $dll -- run .\build-package.ps1 -BuildNumber <n> first" }
Write-Output ("package: " + $dll + "  " + (Get-Item $dll).LastWriteTime)

$overall = [Diagnostics.Stopwatch]::StartNew()

# 1. stage the built package
$stageSw = [Diagnostics.Stopwatch]::StartNew()
$stageOut = & powershell.exe -NoProfile -File (Join-Path $scripts 'stage-package.ps1') 2>&1 | Out-String
$stageSw.Stop()
$stageOut | Set-Content -LiteralPath (Join-Path $outDir "$Tag-stage.txt") -Encoding ASCII
Write-Output $stageOut

# 2. run the payload on the DUT
$runSw = [Diagnostics.Stopwatch]::StartNew()
$runOut = & powershell.exe -NoProfile -File (Join-Path $scripts 'Invoke-Guest.ps1') `
            -Payload (Join-Path $scripts 'payload-smoke.ps1') -Name smoke -TimeoutSec $TimeoutSec `
            -Transport $Transport 2>&1 | Out-String
$runSw.Stop()
$runOut | Set-Content -LiteralPath (Join-Path $outDir "$Tag-console.txt") -Encoding ASCII

# 3. archive the guest-side artefacts verbatim
foreach ($f in @('smoke.log','smoke-result.json','smoke.start','smoke.exit')) {
  $src = Join-Path $share $f
  if (Test-Path $src) {
    $dst = Join-Path $outDir ("$Tag-" + $f)
    Copy-Item $src $dst -Force
  }
}
$overall.Stop()

$resultPath = Join-Path $outDir "$Tag-smoke-result.json"
if (-not (Test-Path $resultPath)) { throw "no smoke-result.json archived -- see $outDir\$Tag-console.txt" }
$verdict = ((Get-Content $resultPath -Raw) | ConvertFrom-Json)
Write-Output ("TRANSPORT=" + $Transport)
Write-Output ("STAGE_SECONDS="   + [math]::Round($stageSw.Elapsed.TotalSeconds,1))
Write-Output ("GUEST_RUN_SECONDS=" + [math]::Round($runSw.Elapsed.TotalSeconds,1))
Write-Output ("TOTAL_SECONDS="   + [math]::Round($overall.Elapsed.TotalSeconds,1))
Write-Output ("VERDICT=" + $verdict.verdict + " passed=" + $verdict.passed + "/" + $verdict.checks +
              " payloadWallclock=" + $verdict.totalSeconds + "s")
Write-Output ("DRIVER=" + $verdict.driverInf + " " + $verdict.driverVersion + " device=" + $verdict.device + " com=" + $verdict.comPort)
Write-Output ("READ_PROBE=" + $verdict.readProbe)
Write-Output ("evidence=" + $outDir)
if ($verdict.failed -ne 0) { exit $verdict.failed }
exit 0
