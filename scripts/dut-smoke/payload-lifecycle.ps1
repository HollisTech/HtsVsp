<#
  payload-lifecycle.ps1 -- install 1.0.0.97 and measure the F8/F9/F11 lifecycle
  fixes on the DUT (t_3a240c30). Runs as NT AUTHORITY\SYSTEM, session 0, through
  the SMB+SCM harness (private namespace: C:\ProgramData\hermes-lc, service hermes-lc).

  Checks
    LC-00  no pending reboot (installs cannot land in that state -- runbook F10)
    LC-01  pnputil /add-driver /install exit 0 (259 accepted: same INF+version)
    LC-02  store holds htsvsp.inf at 1.0.0.97
    LC-03  ROOT\PORTS\0000 Started, no problem, on a COM port
    LC-04  the *loaded* htsvsp.dll in WUDFHost matches the staged DLL by SHA-256
           (the devnode version can lie -- runbook F10)
    LC-05  vspControl --report round-trips the grown HTS_VSP_REPORT struct
    LC-06  probe-lifecycle.exe: L0 write control, L1 (F9) killed-read drain,
           L2 (F8) peer close bounded + self-heal, L4 (F11) transport stop then
           a fresh CONFIGURE + read, L3 write control            (exit 0)
    LC-07  probe-read.exe: 5 read patterns (control: the normal read path)
    LC-08  counters monotonic: readDequeues/wr advance, no regressions
  Writes $root\lc-result.json and a transcript to stdout (harness captures it).
  Exit code = number of failed checks.
#>
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath
$root  = 'C:\ProgramData\hermes-lc'
$pkg   = Join-Path $root 'package'
$com   = '\\.\COM3'
$checks = New-Object System.Collections.ArrayList
$result = [ordered]@{
    when = (Get-Date -Format o); host = $env:COMPUTERNAME; user = "$env:USERDOMAIN\$env:USERNAME"
    installExit = $null; packageVersion = $null; loadedVersion = $null; loadedSha256 = $null
    stagedSha256 = $null; probeLifecycleExit = $null; probeReadExit = $null
    reportBefore = $null; reportAfter = $null; comPort = $null
}

function L($m) { Write-Output $m }
function Check($id, $ok, $detail) {
    $state = if ($ok) { 'PASS' } else { 'FAIL' }
    [void]$checks.Add([ordered]@{ id = $id; state = $state; detail = $detail })
    L ("{0,-7} {1}  {2}" -f $id, $state, $detail)
}

L "=== payload-lifecycle $(Get-Date -Format o) ==="
L ("host={0} user={1} session={2}" -f $env:COMPUTERNAME, $result.user, (Get-Process -Id $PID).SessionId)

# ---------- LC-00 pending reboot -------------------------------------------
$pfr = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager' -Name PendingFileRenameOperations -ErrorAction SilentlyContinue).PendingFileRenameOperations
$pfrCount = if ($pfr) { $pfr.Count } else { 0 }
$cbs = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending'
$wu  = Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired'
$result.pendingReboot = [ordered]@{ pfr = $pfrCount; cbs = $cbs; wu = $wu }
L ("before-install pending reboot: PendingFileRenameOperations={0} CBS={1} WU={2} uptime_min={3}" -f `
    $pfrCount, $cbs, $wu, [int]((Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime).TotalMinutes)
Check 'LC-00' (($pfrCount -eq 0) -and (-not $cbs)) "pending reboot markers: pfr=$pfrCount cbs=$cbs wu=$wu"
if (($pfrCount -ne 0) -or $cbs) {
    L 'ABORT: the guest is in a pending-reboot state; in-place installs cannot land (runbook F10). Reboot first.'
    $result.abort = 'pending-reboot'
    $result.checks = $checks
    $result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $root 'lc-result.json') -Encoding UTF8
    exit 10
}

# ---------- LC-01/02 install ------------------------------------------------
L '--- pnputil /add-driver htsvsp.inf /install ---'
$installOut = & pnputil.exe /add-driver (Join-Path $pkg 'htsvsp.inf') /install 2>&1
$installExit = $LASTEXITCODE
$installOut | ForEach-Object { L ("  pnputil| " + $_) }
$result.installExit = $installExit
Check 'LC-01' (($installExit -eq 0) -or ($installExit -eq 259)) "pnputil exit=$installExit (0 = installed, 259 = same INF+version already present)"

$storeOut = & pnputil.exe /enum-drivers 2>&1
$cur = @{}; $store = @()
foreach ($line in $storeOut) {
    if ($line -match 'Published Name\s*:\s*(\S+)') { $cur = @{ pub = $Matches[1] } }
    elseif ($line -match 'Original Name\s*:\s*(\S+)') { $cur.orig = $Matches[1] }
    elseif ($line -match 'Driver Version\s*:\s*(.+)$') { $cur.ver = $Matches[1].Trim() }
    elseif ($line -match '^\s*$' -and $cur.Count -gt 0) {
        if ($cur.orig -like '*htsvsp*') { $store += [pscustomobject]$cur }
        $cur = @{}
    }
}
#
# pnputil prints "Driver Version: 12/22/2026 1.0.0.97" -- date AND version in one
# field, so match the version inside it (the old (\S+) captured the date and
# LC-02 always reported MISSING even on a landed install).
#
$mine = $store | Where-Object { $_.ver -like '*1.0.0.97*' } | Select-Object -First 1
$result.packageVersion = if ($mine) { $mine.ver } else { $null }
Check 'LC-02' ($null -ne $mine) ("store entry at 1.0.0.97: " + ($(if ($mine) { $mine.pub + ' ' + $mine.ver } else { 'MISSING' })))

# ---------- LC-03 device ----------------------------------------------------
$dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
$devOk = $dev -and ($dev.Status -eq 'OK')
$coms = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
$comNames = @()
if ($coms) { $coms.PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' } | ForEach-Object { $comNames += [string]$_.Value } }
$result.comPort = ($comNames -join ',')
Check 'LC-03' ($devOk -and ($comNames.Count -gt 0)) ("device status=" + $(if ($dev) { $dev.Status } else { 'MISSING' }) + " com=" + ($comNames -join ','))

# ---------- LC-04 loaded module identity ------------------------------------
$staged = Join-Path $pkg 'HtsVsp.dll'
$stagedHash = (Get-FileHash $staged -Algorithm SHA256).Hash.ToLower()
$result.stagedSha256 = $stagedHash
$loaded = $null
foreach ($p in (Get-Process WUDFHost -ErrorAction SilentlyContinue)) {
    try {
        $m = $p.Modules | Where-Object { $_.ModuleName -like 'htsvsp*' }
        if ($m) { $loaded = $m; break }
    } catch {}
}
if ($loaded) {
    $loadedHash = (Get-FileHash $loaded.FileName -Algorithm SHA256).Hash.ToLower()
    $result.loadedVersion = $loaded.FileVersionInfo.FileVersion
    $result.loadedSha256 = $loadedHash
    Check 'LC-04' ($loadedHash -eq $stagedHash) ("loaded=" + $loaded.FileVersionInfo.FileVersion + " sha=" + $loadedHash.Substring(0,16) + " staged sha=" + $stagedHash.Substring(0,16))
} else {
    Check 'LC-04' $false 'no htsvsp.dll loaded in any WUDFHost'
}

# ---------- LC-05 report ----------------------------------------------------
$vsp = Join-Path $pkg 'vspControl.exe'
L '--- vspControl --report (before) ---'
$repBefore = & $vsp --report 2>&1
$repBefore | ForEach-Object { L ("  vsp| " + $_) }
$result.reportBefore = ($repBefore -join "`n")
Check 'LC-05' (($repBefore -join "`n") -match 'transport state') "IOCTL_HTSVSP_REPORT returned the extended counter structure"

function Get-Stat($text, $label) {
    $m = [regex]::Match(($text -join "`n"), [regex]::Escape($label) + '\s*(\d+)')
    if ($m.Success) { return [int64]$m.Groups[1].Value } else { return $null }
}

# ---------- LC-06 lifecycle probe -------------------------------------------
$probe = Join-Path $root 'probe-lifecycle.exe'
L '--- probe-lifecycle.exe (F9 kill-mid-read, F8 peer close, F11 stop+configure) ---'
if (Test-Path $probe) {
    $lc = & $probe $com 7501 2>&1
    $lcExit = $LASTEXITCODE
    $lc | ForEach-Object { L ("  lc| " + $_) }
    $result.probeLifecycleExit = $lcExit
    Check 'LC-06' ($lcExit -eq 0) "probe-lifecycle exit=$lcExit (0 = all lifecycle scenarios passed)"
} else {
    $result.probeLifecycleExit = -1
    Check 'LC-06' $false "probe-lifecycle.exe missing at $probe"
}

# ---------- LC-07 read patterns (control) -----------------------------------
$pr = Join-Path $root 'probe-read.exe'
L '--- probe-read.exe (read-path control) ---'
if (Test-Path $pr) {
    $rd = & $pr $com 7402 2>&1
    $rdExit = $LASTEXITCODE
    $rd | ForEach-Object { L ("  rd| " + $_) }
    $result.probeReadExit = $rdExit
    Check 'LC-07' ($rdExit -eq 0) "probe-read exit=$rdExit (0 = all read patterns completed)"
} else {
    $result.probeReadExit = -1
    Check 'LC-07' $false "probe-read.exe missing at $pr"
}

# ---------- LC-08 counters --------------------------------------------------
L '--- vspControl --report (after) ---'
$repAfter = & $vsp --report 2>&1
$repAfter | ForEach-Object { L ("  vsp| " + $_) }
$result.reportAfter = ($repAfter -join "`n")
$ddBefore = Get-Stat $repBefore 'read de-queues:'
$ddAfter  = Get-Stat $repAfter  'read de-queues:'
$fcAfter  = Get-Stat $repAfter  'file cleanups:'
$qrAfter  = Get-Stat $repAfter  'queue drains:'
$nrAfter  = Get-Stat $repAfter  'reads no transport:'
$pdAfter  = Get-Stat $repAfter  'peer disconnects:'
$rcAfter  = Get-Stat $repAfter  'reconnects:'
$result.counters = [ordered]@{ readDequeuesBefore = $ddBefore; readDequeuesAfter = $ddAfter
    fileCleanups = $fcAfter; queueDrains = $qrAfter; readsNoTransport = $nrAfter
    peerDisconnects = $pdAfter; reconnects = $rcAfter }
$mono = ($null -ne $ddAfter) -and ($ddAfter -ge $ddBefore) -and ($fcAfter -ge 1) -and ($pdAfter -ge 1) -and (($rcAfter -ge 1) -or ($nrAfter -ge 1))
Check 'LC-08' $mono ("readDequeues $ddBefore -> $ddAfter, fileCleanups=$fcAfter, drains=$qrAfter, peerDisc=$pdAfter, reconnects=$rcAfter, noTransport=$nrAfter")

# ---------- verdict ---------------------------------------------------------
$failed = @($checks | Where-Object { $_.state -eq 'FAIL' })
$result.checks = $checks
$result.failed = $failed.Count
$result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $root 'lc-result.json') -Encoding UTF8
L ''
L ("VERDICT={0} passed={1}/{2}" -f $(if ($failed.Count -eq 0) { 'PASS' } else { 'FAIL' }), ($checks.Count - $failed.Count), $checks.Count)
L "RESULT_JSON=$root\lc-result.json"
exit $failed.Count
