<#
  payload-stop-read.ps1 -- the F11 reproduction, run as NT AUTHORITY\SYSTEM over the
  SMB+SCM harness (t_3a240c30).

  Before the fix, `vspControl --stop` (IOCTL_HTSVSP_CONFIGURE{closeConnections})
  left the read path dead: the next CONFIGURE dialled out and writes worked, but
  no socket event was ever seen again (CloseNetwork had closed ThreadEvent and
  nothing recreated it, so the read loop waited on a NULL handle).

  This payload measures exactly that sequence:
    SR-1  vspControl --report before
    SR-2  probe-read.exe before the stop            (exit 0 expected)
    SR-3  vspControl --stop                         (exit 0, transport state 0)
    SR-4  vspControl --report after the stop        (transport state 0)
    SR-5  probe-read.exe right after the stop       (exit 0 = the fix holds)
    SR-6  vspControl --report after the second run  (socket events advanced)
  Exit code = number of failed checks.
#>
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath
$root = 'C:\ProgramData\hermes-lc'
$pkg  = Join-Path $root 'package'
$com  = '\\.\COM3'
$vsp  = Join-Path $pkg 'vspControl.exe'
$pr   = Join-Path $root 'probe-read.exe'
$fail = 0
$result = [ordered]@{ when = (Get-Date -Format o); host = $env:COMPUTERNAME }

function L($m) { Write-Output $m }
function Check($id, $ok, $detail) {
    L ("{0,-6} {1}  {2}" -f $id, $(if ($ok) { 'PASS' } else { 'FAIL' }), $detail)
    if (-not $ok) { $script:fail++ }
}
function Stat($text, $label) {
    $m = [regex]::Match(($text -join "`n"), [regex]::Escape($label) + '\s*(\d+)')
    if ($m.Success) { return [int64]$m.Groups[1].Value } else { return $null }
}

L "=== payload-stop-read $(Get-Date -Format o) ==="

$r1 = & $vsp --report 2>&1; $r1 | ForEach-Object { L ("  vsp| " + $_) }
$sock1 = Stat $r1 'total sock events:'; $recv1 = Stat $r1 'recv data success:'
$deq1  = Stat $r1 'read de-queues:';    $xport1 = Stat $r1 'transport state:'
Check 'SR-1' ($null -ne $sock1) "report before: sockEvents=$sock1 recv=$recv1 dequeues=$deq1 xport=$xport1"
$result.before = [ordered]@{ sockEvents = $sock1; recv = $recv1; dequeues = $deq1; xport = $xport1 }

L '--- probe-read.exe (before the stop) ---'
$p1 = & $pr $com 7601 2>&1; $p1exit = $LASTEXITCODE
$p1 | ForEach-Object { L ("  rd| " + $_) }
Check 'SR-2' ($p1exit -eq 0) "probe-read before stop exit=$p1exit"
$result.probeReadBefore = $p1exit

L '--- vspControl --stop (CONFIGURE closeConnections) ---'
$st = & $vsp --stop 2>&1; $stExit = $LASTEXITCODE
$st | ForEach-Object { L ("  vsp| " + $_) }
Check 'SR-3' ($stExit -eq 0) "vspControl --stop exit=$stExit"
$result.stopExit = $stExit

$r2 = & $vsp --report 2>&1; $r2 | ForEach-Object { L ("  vsp| " + $_) }
$xport2 = Stat $r2 'transport state:'
Check 'SR-4' ($xport2 -eq 0) "transport state after the stop = $xport2 (0 = stopped)"
$result.afterStop = [ordered]@{ xport = $xport2 }

L '--- probe-read.exe (right after the stop: the F11 case) ---'
$p2 = & $pr $com 7602 2>&1; $p2exit = $LASTEXITCODE
$p2 | ForEach-Object { L ("  rd| " + $_) }
Check 'SR-5' ($p2exit -eq 0) "probe-read after the stop exit=$p2exit (0 = read path alive again)"
$result.probeReadAfter = $p2exit

$r3 = & $vsp --report 2>&1; $r3 | ForEach-Object { L ("  vsp| " + $_) }
$sock3 = Stat $r3 'total sock events:'; $recv3 = Stat $r3 'recv data success:'
$deq3  = Stat $r3 'read de-queues:';    $xport3 = Stat $r3 'transport state:'
Check 'SR-6' (($sock3 -gt $sock1) -and ($deq3 -ge $deq1)) "counter transition: sockEvents $sock1 -> $sock3, recv $recv1 -> $recv3, dequeues $deq1 -> $deq3, xport $xport3"
$result.after = [ordered]@{ sockEvents = $sock3; recv = $recv3; dequeues = $deq3; xport = $xport3 }

$result.failed = $fail
$result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $root 'stopread-result.json') -Encoding UTF8
L ''
L ("VERDICT={0} failed={1}" -f $(if ($fail -eq 0) { 'PASS' } else { 'FAIL' }), $fail)
exit $fail
