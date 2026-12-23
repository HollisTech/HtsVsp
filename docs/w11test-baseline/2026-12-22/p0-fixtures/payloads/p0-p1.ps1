# p0-p1.ps1 -- P0.4 phase A, runs on w11test as NT AUTHORITY\SYSTEM (session 0).
#
# Device latency + driver CPU on the *installed* build, in one handle lifetime:
#   * WUDFHost.exe CPU with no transport and no read pending (idle)
#   * WUDFHost.exe CPU with one 4 KB read pending for a fixed window
#   * 4 KB time-to-first-byte, t0 = the peer's socket write, measured to the
#     ReadFile completion (the driver's read path latency, single request at a time)
# Phase B (FileTransfer.exe throughput) is p0-p2.ps1 -- a separate process so the
# manual read queue starts empty and no pnputil /restart-device is needed between
# phases (restart-device is what wedged phase 2 of p0-perf.ps1).
#
# Raw Win32 only: .NET SerialPort/FileStream refuse the device path (F6), a
# marshalled ref OVERLAPPED never reports completion (F1), so OVERLAPPED blocks and
# read buffers are native/pinned.
param(
  [int]$Port = 7411,
  [int]$IdleSeconds = 30,
  [int]$TtfbReps = 10,
  [string]$Tag = 'p0-p1',
  [string]$Root = 'C:\ProgramData\hermes-smoke'
)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class P0Io {
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sa, uint disp, uint flags, IntPtr tmpl);
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="ReadFile")]
  public static extern bool ReadFileNative(IntPtr h, IntPtr buf, uint n, IntPtr read, IntPtr ov);
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="GetOverlappedResult")]
  public static extern bool GetOverlappedResultNative(IntPtr h, IntPtr ov, out uint transferred, bool wait);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern IntPtr CreateEventW(IntPtr sa, bool manual, bool initial, IntPtr name);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern uint WaitForSingleObject(IntPtr h, uint ms);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool ResetEvent(IntPtr h);
  public const uint GENERIC_READ  = 0x80000000;
  public const uint GENERIC_WRITE = 0x40000000;
  public const uint OPEN_EXISTING = 3;
  public const uint FILE_FLAG_OVERLAPPED = 0x40000000;
  public const int  ERROR_IO_PENDING = 997;
  public const int  ERROR_IO_INCOMPLETE = 996;
  public const int  OVERLAPPED_SIZE = 32;
  public const int  HEVENT_OFFSET   = 24;
  public static int LastError() { return Marshal.GetLastWin32Error(); }
}
"@

function Log($m) { [Console]::WriteLine([string]$m) }
function J($o) { $o | ConvertTo-Json -Depth 8 -Compress }
function Pct($sorted, [double]$p) {
  $n = $sorted.Count
  if ($n -eq 0) { return $null }
  if ($n -eq 1) { return $sorted[0] }
  $idx = [int][Math]::Ceiling($p * $n) - 1
  if ($idx -lt 0) { $idx = 0 }
  if ($idx -ge $n) { $idx = $n - 1 }
  return $sorted[$idx]
}
function Stat($vals) {
  if (-not $vals -or $vals.Count -eq 0) { return $null }
  $sorted = @($vals | Sort-Object)
  $n = $sorted.Count
  $median = if ($n % 2) { $sorted[[int](($n-1)/2)] } else { ($sorted[$n/2 - 1] + $sorted[$n/2]) / 2.0 }
  [ordered]@{
    n = $n; values = $sorted; min = $sorted[0]; max = $sorted[-1]
    median = [math]::Round($median, 4); spread = [math]::Round($sorted[-1] - $sorted[0], 4)
    spreadPctOfMedian = if ($median -ne 0) { [math]::Round(100.0 * ($sorted[-1] - $sorted[0]) / $median, 2) } else { $null }
    mean = [math]::Round((($sorted | Measure-Object -Average).Average), 4)
    p50 = [math]::Round((Pct $sorted 0.50), 4); p95 = [math]::Round((Pct $sorted 0.95), 4); p99 = [math]::Round((Pct $sorted 0.99), 4)
  }
}
$result = [ordered]@{ tag = $Tag; collectedAt = (Get-Date).ToString('o') }
$fatal = $null

# ---------------------------------------------------------------- cold start
# A ClientThread that has spun with a read pending stops processing socket events
# (measured in phase A run 1: 30 s pending -> 99.5 % of a core, then the read never
# completed). Phase A therefore always starts from a restarted device instance.
# In-place restart only -- never pnputil /delete-driver (F4: it renumbers COM3).
$reset = [ordered]@{ status = 'not-run' }
$result.deviceReset = $reset
try {
  $rd = ((& pnputil.exe /restart-device 'ROOT\PORTS\0000' 2>&1) | Out-String).Trim()
  $reset.restartDevice = ($rd -replace "`r?`n", ' / ')
  Log ("RESET pnputil /restart-device: " + $reset.restartDevice)
  $dl = (Get-Date).AddSeconds(45)
  while ((Get-Date) -lt $dl) {
    $ready = $false
    try {
      foreach ($w in @(Get-Process WUDFHost -ErrorAction SilentlyContinue)) {
        try { foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $ready = $true } } } catch {}
      }
    } catch {}
    if ($ready) { break }
    Start-Sleep -Milliseconds 500
  }
  Start-Sleep -Seconds 2
  $reset.ready = $ready
  $reset.status = 'ok'
  Log ("RESET ready=" + $ready)
} catch {
  $reset.status = 'FAILED: ' + $_.Exception.Message
  Log ("RESET FAILED: " + $_.Exception.Message)
}

# ---------------------------------------------------------------- identity
$serial = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
$comName = $null
foreach ($p in $serial.PSObject.Properties) { if ($p.Value -match '^COM\d+$') { $comName = $p.Value; break } }
if (-not $comName) { Log 'FATAL: no COM port in SERIALCOMM'; exit 2 }
$comNum = [int]($comName -replace 'COM','')
$dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
$wudf = @(Get-Process WUDFHost -ErrorAction SilentlyContinue)
$hostPid = $null; $modPath = $null; $modVer = $null; $modSha = $null
foreach ($w in $wudf) { foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $hostPid = $w.Id; $modPath = $m.FileName; $modVer = (Get-Item $m.FileName).VersionInfo.FileVersion; $modSha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash } } }
Log "IDENTITY com=$comName instance=$($dev.InstanceId) status=$($dev.Status) wudfPid=$hostPid module=$modVer sha256=$modSha"
Log ("IDENTITY modulePath=" + $modPath)
Log ("POWER " + (((& powercfg.exe /getactivescheme) -join ' ').Trim()))

$vsp = Join-Path $Root 'package\vspControl.exe'
if (-not (Test-Path $vsp)) { Log "FATAL: missing $vsp"; exit 2 }
function GetReport { (((& $vsp --report 2>&1) | Out-String).Trim() -replace "`r?`n", ' | ') }

$reportBefore = GetReport
Log ("REPORT before: " + $reportBefore)

$result.dut = [ordered]@{
  comPort = $comName; comNumber = $comNum
  deviceInstance = $(if ($dev) { $dev.InstanceId } else { 'MISSING' })
  deviceStatus = $(if ($dev) { $dev.Status } else { 'MISSING' })
  wudfHostPid = $hostPid; modulePath = $modPath; moduleFileVersion = $modVer; moduleSha256 = $modSha
  powerPlan = (((& powercfg.exe /getactivescheme) -join ' ').Trim())
  osBuild = (Get-CimInstance Win32_OperatingSystem).BuildNumber
  osUBR = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
  reportBefore = $reportBefore
}

$h = [IntPtr]::Zero; $evt = [IntPtr]::Zero
$listener = $null; $client = $null; $stream = $null
$readBuf = $null; $pinR = $null

function Open-Device {
  $script:h = [P0Io]::CreateFileW("\\.\$comName", ([P0Io]::GENERIC_READ -bor [P0Io]::GENERIC_WRITE), 0, [IntPtr]::Zero, [P0Io]::OPEN_EXISTING, [P0Io]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
  if ($script:h -eq [IntPtr](-1) -or $script:h -eq [IntPtr]::Zero) { throw ("CreateFile \\.\" + $comName + " failed, error " + [P0Io]::LastError()) }
  if ($script:evt -eq [IntPtr]::Zero) { $script:evt = [P0Io]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero) }
}
function Close-Device { if ($script:h -ne [IntPtr]::Zero -and $script:h -ne [IntPtr](-1)) { [void][P0Io]::CloseHandle($script:h); $script:h = [IntPtr]::Zero } }
function New-Ov([IntPtr]$hEvent) {
  $ov = [Runtime.InteropServices.Marshal]::AllocHGlobal([P0Io]::OVERLAPPED_SIZE)
  for ($i = 0; $i -lt [P0Io]::OVERLAPPED_SIZE; $i++) { [Runtime.InteropServices.Marshal]::WriteByte($ov, $i, 0) }
  [Runtime.InteropServices.Marshal]::WriteIntPtr($ov, [P0Io]::HEVENT_OFFSET, $hEvent)
  return $ov
}
function Start-Read([IntPtr]$ov, [int]$n) {
  $script:readBuf = New-Object byte[] $n
  $script:pinR = [Runtime.InteropServices.GCHandle]::Alloc($script:readBuf, 'Pinned')
  [void][P0Io]::ResetEvent($script:evt)
  $ok = [P0Io]::ReadFileNative($script:h, $script:pinR.AddrOfPinnedObject(), [uint32]$n, [IntPtr]::Zero, $ov)
  $err = [P0Io]::LastError()
  if (-not $ok -and $err -ne [P0Io]::ERROR_IO_PENDING) {
    $script:pinR.Free(); $script:pinR = $null; $script:readBuf = $null
    throw ("ReadFile failed, error " + $err)
  }
  return $ok
}
# wait on the OVERLAPPED event, not a 1 ms poll loop: polling quantises every measurement
# to whole milliseconds, which is the same order as the latency being measured.
function Wait-Read([IntPtr]$ov, [int]$timeoutMs) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $done = [uint32]0
  if ([P0Io]::GetOverlappedResultNative($script:h, $ov, [ref]$done, $false)) {
    return [pscustomobject]@{ bytes = [int]$done; ms = $sw.Elapsed.TotalMilliseconds; buf = $script:readBuf }
  }
  $rc = [P0Io]::WaitForSingleObject($script:evt, [uint32]$timeoutMs)
  if ($rc -ne 0) { throw ("the pending read did not complete within " + $timeoutMs + " ms (wait rc=" + $rc + ")") }
  if ([P0Io]::GetOverlappedResultNative($script:h, $ov, [ref]$done, $false)) {
    return [pscustomobject]@{ bytes = [int]$done; ms = $sw.Elapsed.TotalMilliseconds; buf = $script:readBuf }
  }
  throw ("read completed with error " + [P0Io]::LastError())
}
function Free-Read { if ($script:pinR) { $script:pinR.Free(); $script:pinR = $null } ; $script:readBuf = $null }

function CpuWindow([int]$seconds, [string]$label) {
  $w = Get-Process -Id $hostPid -ErrorAction SilentlyContinue
  if (-not $w) { return [ordered]@{ status = "no WUDFHost pid $hostPid" } }
  $w.Refresh(); $c0 = $w.TotalProcessorTime.TotalSeconds
  $sw = [Diagnostics.Stopwatch]::StartNew()
  Start-Sleep -Seconds $seconds
  $sw.Stop()
  $w.Refresh(); $c1 = $w.TotalProcessorTime.TotalSeconds
  $o = [ordered]@{ label = $label; windowSec = [math]::Round($sw.Elapsed.TotalSeconds, 3); cpuSec = [math]::Round(($c1 - $c0), 3)
                   percentOfOneCore = [math]::Round(100.0 * ($c1 - $c0) / $sw.Elapsed.TotalSeconds, 3) }
  Log ("CPU " + $label + " " + (J $o))
  return $o
}

$phase = [ordered]@{ ttfb4k = @(); idleCpu = $null; pendingReadCpu = $null; status = 'not-run'; events = @() }
$result.phase = $phase

try {
  # ---- bring the transport up: listener first, then CONFIGURE (the driver dials)
  Open-Device
  $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
  $listener.Start()
  $cfg = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  Log ("CONFIGURE exit=$LASTEXITCODE :: " + ($cfg -replace "`r?`n", ' / '))
  $phase.configure = $cfg
  $deadline = (Get-Date).AddSeconds(20)
  while (-not $listener.Pending() -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
  if (-not $listener.Pending()) { throw 'driver never connected to the phase-A listener' }
  $client = $listener.AcceptTcpClient(); $client.ReceiveTimeout = 8000; $stream = $client.GetStream()
  $phase.peer = $client.Client.RemoteEndPoint.ToString()
  Log ("PEER accepted driver connection from " + $phase.peer)

  # ---- 4 KB time-to-first-byte, one untimed warm-up (first completion after an idle
  # period also pays for the thread's first socket event -- measured at ~10-120 ms)
  $ovW = New-Ov $evt
  try {
    $warm = New-Object byte[] 4096
    $null = Start-Read $ovW 4096
    Start-Sleep -Milliseconds 200
    $stream.Write($warm, 0, $warm.Length); $stream.Flush()
    $rw = Wait-Read $ovW 15000
    $phase.warmup = [ordered]@{ bytes = $rw.bytes; ms = [math]::Round($rw.ms, 3) }
    Log ("TTFB warmup bytes=" + $rw.bytes + " ms=" + [math]::Round($rw.ms,3))
  } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ovW) }

  for ($i = 1; $i -le $TtfbReps; $i++) {
    $ov = New-Ov $evt
    try {
      $payload = New-Object byte[] 4096
      (New-Object Random ($i * 7)).NextBytes($payload)
      $null = Start-Read $ov 4096
      Start-Sleep -Milliseconds 250
      $swT = [Diagnostics.Stopwatch]::StartNew()
      $stream.Write($payload, 0, $payload.Length); $stream.Flush()
      $writeMs = $swT.Elapsed.TotalMilliseconds
      $r = Wait-Read $ov 15000
      $same = ([Convert]::ToBase64String($r.buf) -eq [Convert]::ToBase64String($payload))
      $rec = [ordered]@{ rep = $i; bytes = $r.bytes; ttfbMs = [math]::Round($r.ms, 3); socketWriteMs = [math]::Round($writeMs, 3); identical = $same }
      $phase.ttfb4k += $rec
      Log ("TTFB rep" + $i + " bytes=" + $r.bytes + " ttfbMs=" + $rec.ttfbMs + " identical=" + $same)
    } catch {
      $phase.events += ("rep" + $i + ": " + $_.Exception.Message)
      Log ("TTFB rep" + $i + " FAILED: " + $_.Exception.Message)
    } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ov) }
  }
  # ---- idle CPU: transport up, no read pending
  $phase.idleCpu = CpuWindow $IdleSeconds 'idle-transport-up-no-read-pending'

  # ---- CPU with exactly one 4 KB read pending (the state a waiting reader sits in).
  # Deliberately last: on the installed build this window is expected to be hot, and a
  # read left pending for the whole window is not needed for anything that follows.
  $ovP = New-Ov $evt
  try {
    $null = Start-Read $ovP 4096
    Start-Sleep -Milliseconds 200
    $phase.pendingReadCpu = CpuWindow $IdleSeconds 'one-read-pending'
    $fill = New-Object byte[] 4096
    $stream.Write($fill, 0, $fill.Length); $stream.Flush()
    try {
      $rp = Wait-Read $ovP 5000
      $phase.pendingReadCompleted = [ordered]@{ completed = $true; bytes = $rp.bytes; ms = [math]::Round($rp.ms, 3) }
      Log ("PENDING read completed with " + $rp.bytes + " bytes in " + [math]::Round($rp.ms,3) + " ms after the write")
    } catch {
      $phase.pendingReadCompleted = [ordered]@{ completed = $false; error = $_.Exception.Message }
      Log ("PENDING read NOT completed after the write: " + $_.Exception.Message)
    }
  } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ovP) }

  $phase.status = 'ok'
} catch {
  $phase.status = 'FAILED: ' + $_.Exception.Message
  Log ("PHASE A FAILED: " + $_.Exception.Message)
} finally {
  if ($stream) { try { $stream.Close() } catch {} }
  if ($client) { try { $client.Close() } catch {} }
  if ($listener) { try { $listener.Stop() } catch {} }
  Close-Device
  if ($evt -ne [IntPtr]::Zero) { [void][P0Io]::CloseHandle($evt); $evt = [IntPtr]::Zero }
}

$result.reportAfter = GetReport
Log ("REPORT after: " + $result.reportAfter)

$result.summary = [ordered]@{
  ttfb4k = Stat (@($phase.ttfb4k | ForEach-Object { $_.ttfbMs }))
  ttfb4kAllIdentical = (@($phase.ttfb4k | Where-Object { -not $_.identical }).Count -eq 0)
  idleCpu = $phase.idleCpu
  pendingReadCpu = $phase.pendingReadCpu
  status = $phase.status
}
Log ("SUMMARY " + (J $result.summary))

$out = Join-Path $Root ($Tag + '.json')
$result | ConvertTo-Json -Depth 10 | Set-Content -Path $out -Encoding UTF8
Log ("WROTE: " + $out)
if ($phase.status -ne 'ok') { exit 1 }
exit 0
