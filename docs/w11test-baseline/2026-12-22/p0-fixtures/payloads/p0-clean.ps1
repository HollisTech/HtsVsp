# p0-clean.ps1 -- housekeeping for the P0.4 capture, runs on w11test as SYSTEM.
#
# An aborted payload (or a launcher timeout that killed the poller, not the service)
# leaves a session-0 powershell alive holding its files open -- the 2026-12-22 23:26
# p0-p2 run died mid-source-generation and left perf2\src\src-10MB.bin locked at 0 bytes.
# The agent shell cannot taskkill into the guest, so the guest clears it here.
param([string]$Root = 'C:\ProgramData\hermes-smoke', [string]$Tag = 'p0-clean')
$ErrorActionPreference = 'Continue'
function Log($m) { [Console]::WriteLine([string]$m) }

$self = $PID
$procs = @(Get-Process -Name powershell -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $self })
Log ("SELF pid=" + $self + " others=" + $procs.Count)
foreach ($p in $procs) {
  $start = ''
  try { $start = $p.StartTime.ToString('HH:mm:ss') } catch {}
  $ws = ''
  try { $ws = [math]::Round($p.WorkingSet64 / 1MB, 1) } catch {}
  Log ("ORPHAN pid=" + $p.Id + " started=" + $start + " wsMB=" + $ws)
  try { $p.Kill(); Log ("KILLED pid=" + $p.Id) } catch { Log ("KILL FAILED pid=" + $p.Id + " : " + $_.Exception.Message) }
}
Start-Sleep -Seconds 3

$stale = Join-Path $Root 'perf2\src\src-10MB.bin'
if (Test-Path $stale) {
  try { Remove-Item $stale -Force -ErrorAction Stop; Log ("REMOVED " + $stale) }
  catch { Log ("REMOVE FAILED " + $stale + " : " + $_.Exception.Message) }
} else { Log ("ABSENT " + $stale) }

$left = @(Get-Process -Name powershell -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $self })
Log ("REMAINING others=" + $left.Count)
Log "DONE"
exit 0
