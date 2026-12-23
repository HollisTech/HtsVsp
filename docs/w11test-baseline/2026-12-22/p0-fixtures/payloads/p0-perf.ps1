# p0-perf.ps1 -- P0.4 perf capture, runs on w11test as NT AUTHORITY\SYSTEM (session 0).
#
# Phase 1 (device latency/CPU, in-process TCP peer):
#   * time-to-first-byte for a 4 KB pending read (t0 = the socket write on the peer side)
#   * WUDFHost.exe CPU time over a fixed window, idle (no read pending)
#   * WUDFHost.exe CPU time over a fixed window with one 4 KB read pending
# Phase 2 (application throughput, FileTransfer.exe as the TCP peer -- the shipping client):
#   * 4 KB end-to-end TTFB (file placement -> first byte on COM<n>)
#   * 10 MB and 100 MB transfers, N repetitions, SHA-256 equality against the source file
# Phase 3: IOCTL_HTSVSP_REPORT counters before/after as a cross-check.
#
# Raw Win32 only: .NET SerialPort/FileStream refuse the device path (F6), a marshalled
# ref OVERLAPPED never reports completion (F1), so OVERLAPPED and buffers are native/pinned.
param(
  [int]$Port = 7402,
  [int]$Reps = 3,
  [int[]]$SizesMB = @(10,100),
  [int]$IdleSeconds = 30,
  [int]$TtfbReps = 10,
  [int]$ChunkBytes = 65536,
  [int]$PacketSize = 4096,
  [int]$TransmitIntervalMs = 1,
  [string]$Tag = 'p0-perf',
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
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="WriteFile")]
  public static extern bool WriteFileNative(IntPtr h, IntPtr buf, uint n, IntPtr written, IntPtr ov);
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="GetOverlappedResult")]
  public static extern bool GetOverlappedResultNative(IntPtr h, IntPtr ov, out uint transferred, bool wait);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern IntPtr CreateEventW(IntPtr sa, bool manual, bool initial, IntPtr name);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool CloseHandle(IntPtr h);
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
$result = [ordered]@{}
$ts = { (Get-Date).ToString('o') }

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
$ft  = Join-Path $Root 'package\FileTransfer.exe'
if (-not (Test-Path $vsp)) { Log "FATAL: missing $vsp"; exit 2 }
if (-not (Test-Path $ft))  { Log "FATAL: missing $ft";  exit 2 }

function GetReport { (((& $vsp --report 2>&1) | Out-String).Trim() -replace "`r?`n", ' | ') }
function GetCounters {
  $t = ((& $vsp --report 2>&1) | Out-String)
  $o = [ordered]@{}
  foreach ($k in 'bytes written','bytes read','interval events','total tm events','total sock events','read sock events','recv data success','read queue events','read de-queues','wait timeouts') {
    $m = [regex]::Match($t, [regex]::Escape($k) + ':\s+(\d+)')
    $o[$k] = if ($m.Success) { [int]$m.Groups[1].Value } else { -1 }
  }
  $o
}

$reportBefore = GetReport
Log ("REPORT before: " + $reportBefore)

$result.dut = [ordered]@{
  collectedAt = & $ts; comPort = $comName; comNumber = $comNum
  deviceInstance = $(if ($dev) { $dev.InstanceId } else { 'MISSING' })
  deviceStatus = $(if ($dev) { $dev.Status } else { 'MISSING' })
  wudfHostPid = $hostPid; modulePath = $modPath; moduleFileVersion = $modVer; moduleSha256 = $modSha
  powerPlan = (((& powercfg.exe /getactivescheme) -join ' ').Trim())
  osBuild = (Get-CimInstance Win32_OperatingSystem).BuildNumber
  osUBR = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
  bootTime = (Get-Process -Id 4).StartTime.ToString('o')
  fileTransfer = "$ft -p $Port -d <watch> -a <archive> -s $PacketSize -i $TransmitIntervalMs -l <log>"
  vspControl = "$vsp --client --port $Port --ipaddress 127.0.0.1 --selectPort $comNum"
  chunkBytes = $ChunkBytes; idleSeconds = $IdleSeconds; reps = $Reps
  reportBefore = $reportBefore
}

$h = [IntPtr]::Zero; $evt = [IntPtr]::Zero
$listener = $null; $client = $null; $stream = $null
$ovR = [IntPtr]::Zero; $bufPtr = [IntPtr]::Zero; $readBuf = $null ; $pinR = $null

function Open-Device {
  $script:h = [P0Io]::CreateFileW("\\.\$comName", ([P0Io]::GENERIC_READ -bor [P0Io]::GENERIC_WRITE), 0, [IntPtr]::Zero, [P0Io]::OPEN_EXISTING, [P0Io]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
  if ($script:h -eq [IntPtr](-1) -or $script:h -eq [IntPtr]::Zero) { throw ("CreateFile \\.\" + $comName + " failed, error " + [P0Io]::LastError()) }
  $script:evt = [P0Io]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero)
}
function New-Ov([IntPtr]$hEvent) {
  $ov = [Runtime.InteropServices.Marshal]::AllocHGlobal([P0Io]::OVERLAPPED_SIZE)
  [Runtime.InteropServices.Marshal]::WriteIntPtr($ov, [P0Io]::HEVENT_OFFSET, $hEvent)
  return $ov
}
# issue a read of exactly $n bytes; returns $true if it completed without waiting
function Start-Read([IntPtr]$ov, [int]$n) {
  $script:rollBuf = New-Object byte[] $n
  $script:pinR = [Runtime.InteropServices.GCHandle]::Alloc($script:rollBuf, 'Pinned')
  $ok = [P0Io]::ReadFileNative($h, $script:pinR.AddrOfPinnedObject(), [uint32]$n, [IntPtr]::Zero, $ov)
  $err = [P0Io]::LastError()
  if (-not $ok -and $err -ne [P0Io]::ERROR_IO_PENDING) {
    $script:pinR.Free(); $script:pinR = $null
    throw ("ReadFile failed, error " + $err)
  }
  return $ok
}
function Wait-Read([IntPtr]$ov, [int]$timeoutMs) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalMilliseconds -lt $timeoutMs) {
    $done = [uint32]0
    if ([P0Io]::GetOverlappedResultNative($h, $ov, [ref]$done, $false)) { return [pscustomobject]@{ bytes = [int]$done; ms = $sw.Elapsed.TotalMilliseconds; buf = $script:rollBuf } }
    $e = [P0Io]::LastError()
    if ($e -ne [P0Io]::ERROR_IO_INCOMPLETE) { throw ("read completed with error " + $e) }
    Start-Sleep -Milliseconds 1
  }
  throw ("the pending read did not complete within " + $timeoutMs + " ms")
}
function Free-Read { if ($script:pinR) { $script:pinR.Free(); $script:pinR = $null } ; $script:rollBuf = $null }

# =========================================================== phase 1
$phase1 = [ordered]@{ ttfb4k = @(); idleCpu = $null; pendingReadCpu = $null; status = 'not-run' }
$result.phase1 = $phase1
try {
  Open-Device
  $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
  $listener.Start()
  $cfg = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  Log ("P1 configure exit=$LASTEXITCODE :: " + ($cfg -replace "`r?`n", ' / '))
  $deadline = (Get-Date).AddSeconds(20)
  while (-not $listener.Pending() -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
  if (-not $listener.Pending()) { throw 'driver never connected to the phase-1 listener' }
  $client = $listener.AcceptTcpClient(); $client.ReceiveTimeout = 8000; $stream = $client.GetStream()
  $peer = $client.Client.RemoteEndPoint.ToString()
  Log ("P1 accepted driver connection from $peer")
  $phase1.peer = $peer

  # ---- 4 KB time-to-first-byte, device only (t0 = the peer's socket write)
  # one untimed warm-up: the first completion after an idle period also pays for the
  # driver's queue/thread start-up (measured at 9.8 ms vs 0.03-0.04 ms afterwards)
  $ovW = New-Ov $evt
  try {
    $warm = New-Object byte[] 4096
    $null = Start-Read $ovW 4096
    Start-Sleep -Milliseconds 200
    $stream.Write($warm, 0, $warm.Length); $stream.Flush()
    $rw = Wait-Read $ovW 15000
    $phase1.warmup = [ordered]@{ bytes = $rw.bytes; ms = [math]::Round($rw.ms, 3) }
    Log ("P1 ttfb4k warmup bytes=" + $rw.bytes + " ms=" + [math]::Round($rw.ms,3))
  } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ovW) }

  for ($i = 1; $i -le $TtfbReps; $i++) {
    $ov = New-Ov $evt
    try {
      $payload = New-Object byte[] 4096
      (New-Object Random ($i * 7)).NextBytes($payload)
      $startedAt = Start-Read $ov 4096
      Start-Sleep -Milliseconds 250
      $swT = [Diagnostics.Stopwatch]::StartNew()
      $stream.Write($payload, 0, $payload.Length); $stream.Flush()
      $writeMs = $swT.Elapsed.TotalMilliseconds
      $r = Wait-Read $ov 15000
      $same = ([Convert]::ToBase64String($r.buf) -eq [Convert]::ToBase64String($payload))
      $rec = [ordered]@{ rep = $i; bytes = $r.bytes; ttfbMs = [math]::Round($r.ms, 3); socketWriteMs = [math]::Round($writeMs, 3); identical = $same; needsAsyncWait = (-not $startedAt) }
      $phase1.ttfb4k += $rec
      Log ("P1 ttfb4k rep" + $i + " bytes=" + $r.bytes + " ttfbMs=" + $rec.ttfbMs + " identical=" + $same)
    } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ov) }
  }

  # ---- idle CPU, nothing pending
  $w = Get-Process -Id $hostPid -ErrorAction SilentlyContinue
  $c0 = $w.TotalProcessorTime.TotalSeconds
  $swIdle = [Diagnostics.Stopwatch]::StartNew()
  Start-Sleep -Seconds $IdleSeconds
  $swIdle.Stop()
  $w.Refresh(); $c1 = $w.TotalProcessorTime.TotalSeconds
  $phase1.idleCpu = [ordered]@{ windowSec = [math]::Round($swIdle.Elapsed.TotalSeconds,2); cpuSec = [math]::Round($c1 - $c0, 3); percentOfOneCore = [math]::Round(100.0 * ($c1 - $c0) / $swIdle.Elapsed.TotalSeconds, 2) }
  Log ("P1 idleCpu " + (J $phase1.idleCpu))

  # ---- CPU with one read pending (the state a WinDbg-style reader sits in)
  $ov = New-Ov $evt
  $pendingPayload = New-Object byte[] 4096
  try {
    $null = Start-Read $ov 4096
    Start-Sleep -Milliseconds 200
    $w.Refresh(); $c0 = $w.TotalProcessorTime.TotalSeconds
    $swP = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $IdleSeconds
    $swP.Stop()
    $w.Refresh(); $c1 = $w.TotalProcessorTime.TotalSeconds
    $phase1.pendingReadCpu = [ordered]@{ windowSec = [math]::Round($swP.Elapsed.TotalSeconds,2); cpuSec = [math]::Round($c1 - $c0, 3); percentOfOneCore = [math]::Round(100.0 * ($c1 - $c0) / $swP.Elapsed.TotalSeconds, 2) }
    Log ("P1 pendingReadCpu " + (J $phase1.pendingReadCpu))
    # complete it cleanly so the driver's manual read queue is not left with a dead request (F9)
    $stream.Write($pendingPayload, 0, $pendingPayload.Length); $stream.Flush()
    $r = Wait-Read $ov 15000
    $phase1.pendingReadCompleted = ($r.bytes -eq 4096)
    Log ("P1 pending read completed with $($r.bytes) bytes after the write")
  } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ov) }
  $phase1.status = 'ok'
} catch {
  $phase1.status = 'FAILED: ' + $_.Exception.Message
  Log ("P1 FAILED: " + $_.Exception.Message)
} finally {
  if ($stream) { try { $stream.Close() } catch {} }
  if ($client) { try { $client.Close() } catch {} }
  if ($listener) { try { $listener.Stop() } catch {} }
  if ($h -ne [IntPtr]::Zero -and $h -ne [IntPtr](-1)) { [void][P0Io]::CloseHandle($h); $h = [IntPtr]::Zero }
  if ($evt -ne [IntPtr]::Zero) { [void][P0Io]::CloseHandle($evt); $evt = [IntPtr]::Zero }
}
Start-Sleep -Seconds 2

# ---- clean device instance between phases: phase 1 closed its socket and the driver's
# ClientThread dies with it (F8), so the manual read queue must be reset before phase 2.
$reset = [ordered]@{ status = 'not-run' }
$result.deviceReset = $reset
try {
  $rd = (& pnputil.exe /restart-device 'ROOT\PORTS\0000' 2>&1 | Out-String).Trim()
  $reset.restartDevice = ($rd -replace "`r?`n", ' / ')
  Log ("RESET pnputil /restart-device: " + $reset.restartDevice)
  $st = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
  if ($st.Status -ne 'OK' -or $reset.restartDevice -match 'not supported|failed|reboot') {
    $reset.disable = ((& Disable-PnpDevice -InstanceId 'ROOT\PORTS\0000' -Confirm:$false 2>&1 | Out-String).Trim() -replace "`r?`n", ' / ')
    Start-Sleep -Seconds 3
    $reset.enable = ((& Enable-PnpDevice -InstanceId 'ROOT\PORTS\0000' -Confirm:$false 2>&1 | Out-String).Trim() -replace "`r?`n", ' / ')
    Log ("RESET disable: " + $reset.disable + " enable: " + $reset.enable)
    $dl = (Get-Date).AddSeconds(25)
    while ((Get-Date) -lt $dl) { $st = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue; if ($st.Status -eq 'OK') { break }; Start-Sleep -Milliseconds 500 }
  }
  Start-Sleep -Seconds 3
  $serial2 = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
  $comAfter = $null
  foreach ($p in $serial2.PSObject.Properties) { if ($p.Value -match '^COM\d+$') { $comAfter = $p.Value; break } }
  $reset.status = 'ok'; $reset.deviceStatus = $st.Status; $reset.comAfter = $comAfter; $reset.comUnchanged = ($comAfter -eq $comName)
  $hap = Get-Process WUDFHost -ErrorAction SilentlyContinue | Select-Object -First 1
  $reset.wudfHostPidAfter = $(if ($hap) { $hap.Id } else { $null })
  Log ("RESET after: status=" + $st.Status + " com=" + $comAfter + " (unchanged=" + $reset.comUnchanged + ") wudfPid=" + $reset.wudfHostPidAfter)
  if ($reset.wudfHostPidAfter) { $hostPid = $reset.wudfHostPidAfter }
} catch {
  $reset.status = 'FAILED: ' + $_.Exception.Message
  Log ("RESET FAILED: " + $_.Exception.Message)
}
Start-Sleep -Seconds 2
$phase2 = [ordered]@{ status = 'not-run'; ttfb4k = @(); transfers = @() }
$result.phase2 = $phase2
$ftProc = $null
try {
  $watch = Join-Path $Root 'perf\watch'
  $arch  = Join-Path $Root 'perf\archive'
  $src   = Join-Path $Root 'perf\src'
  foreach ($d in @($watch, $arch, $src)) { $null = New-Item -ItemType Directory -Path $d -Force }
  Get-ChildItem $watch -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
  Get-ChildItem $arch  -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue

  $ftLog = Join-Path $Root 'perf\filetransfer.log'
  Remove-Item $ftLog -Force -ErrorAction SilentlyContinue
  $ftArgs = @('-p', "$Port", '-d', $watch, '-a', $arch, '-s', "$PacketSize", '-i', "$TransmitIntervalMs", '-l', $ftLog)
  Log ("P2 starting: $ft " + ($ftArgs -join ' '))
  $phase2.fileTransferCmd = "$ft " + ($ftArgs -join ' ')
  $ftProc = Start-Process -FilePath $ft -ArgumentList $ftArgs -PassThru -WindowStyle Hidden
  Start-Sleep -Seconds 2
  if ($ftProc.HasExited) { throw ("FileTransfer.exe exited rc=" + $ftProc.ExitCode) }

  # open the device BEFORE configuring: the driver starts its socket in the file-object
  # context, so a CONFIGURE issued with no open handle reports success and never dials
  Open-Device
  $cfg2 = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  Log ("P2 configure exit=$LASTEXITCODE :: " + ($cfg2 -replace "`r?`n", ' / '))
  $phase2.secondConfigure = $cfg2
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline) { if ((Get-Content $ftLog -Raw -ErrorAction SilentlyContinue) -match 'Client connected') { break }; Start-Sleep -Milliseconds 200 }
  $ftLogSoFar = (Get-Content $ftLog -Raw -ErrorAction SilentlyContinue)
  $phase2.ftSawConnection = [bool]($ftLogSoFar -match 'Client connected')
  Log ("P2 FileTransfer saw connection: " + $phase2.ftSawConnection)
  if (-not $phase2.ftSawConnection) { throw 'the driver did not connect to FileTransfer.exe after CONFIGURE' }

  $ov = New-Ov $evt

  # ---- source files
  $sources = @{}
  foreach ($mb in $SizesMB) {
    $p = Join-Path $src ("src-{0}MB.bin" -f $mb)
    if (-not (Test-Path $p) -or (Get-Item $p).Length -ne ($mb * 1MB)) {
      $fs = [IO.File]::Create($p); $rnd = New-Object Random (1000 + $mb)
      $chunk = New-Object byte[] (1MB)
      for ($k = 0; $k -lt $mb; $k++) { $rnd.NextBytes($chunk); $fs.Write($chunk, 0, $chunk.Length) }
      $fs.Close()
    }
    $sources[$mb] = [pscustomobject]@{ path = $p; sha256 = (Get-FileHash $p -Algorithm SHA256).Hash; bytes = (Get-Item $p).Length }
    Log ("P2 source " + $mb + "MB sha256=" + $sources[$mb].sha256)
  }

  function Read-Exactly([int]$total, [int]$timeoutMs) {
    $buf = New-Object byte[] $total
    $got = 0
    $readMs = New-Object System.Collections.ArrayList
    $swR = [Diagnostics.Stopwatch]::StartNew()
    while ($got -lt $total -and $swR.Elapsed.TotalMilliseconds -lt $timeoutMs) {
      $n = [Math]::Min($ChunkBytes, $total - $got)
      $ov2 = New-Ov $evt
      try {
        $null = Start-Read $ov2 $n
        $r = Wait-Read $ov2 20000
        if ($r.bytes -le 0) { throw 'zero-length read' }
        $null = $readMs.Add([math]::Round($r.ms, 4))
        [Array]::Copy($r.buf, 0, $buf, $got, $r.bytes)
        $got += $r.bytes
      } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ov2) }
    }
    $swR.Stop()
    return [pscustomobject]@{ bytes = $got; ms = $swR.Elapsed.TotalMilliseconds; readMs = $readMs; sha256 = ([Security.Cryptography.SHA256]::Create().ComputeHash($buf, 0, $got)) }
  }

  # ---- 4 KB end-to-end TTFB through FileTransfer (file placement -> first byte)
  $tiny = Join-Path $src 'src-4KB.bin'
  if (-not (Test-Path $tiny)) { $b = New-Object byte[] 4096; (New-Object Random 4096).NextBytes($b); [IO.File]::WriteAllBytes($tiny, $b) }
  for ($i = 1; $i -le [Math]::Min($Reps,3); $i++) {
    $ov3 = New-Ov $evt
    try {
      $null = Start-Read $ov3 4096
      Start-Sleep -Milliseconds 150
      $swT = [Diagnostics.Stopwatch]::StartNew()
      Copy-Item $tiny (Join-Path $watch ("ttfb-{0}.bin" -f $i)) -Force
      $r = Wait-Read $ov3 20000
      $phase2.ttfb4k += [ordered]@{ rep = $i; placeToFirstByteMs = [math]::Round($swT.Elapsed.TotalMilliseconds, 3); bytes = $r.bytes }
      Log ("P2 ttfb4k-e2e rep" + $i + " ms=" + [math]::Round($swT.Elapsed.TotalMilliseconds,3) + " bytes=" + $r.bytes)
    } finally { Free-Read; [Runtime.InteropServices.Marshal]::FreeHGlobal($ov3) }
    # let FileTransfer archive the file so the next rep starts from an empty watch dir
    $dlW = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $dlW) { if (-not (Get-ChildItem $watch -File -ErrorAction SilentlyContinue)) { break }; Start-Sleep -Milliseconds 200 }
  }
  Start-Sleep -Seconds 1

  # ---- sizes x reps
  foreach ($mb in $SizesMB) {
    $s = $sources[$mb]
    for ($rep = 1; $rep -le $Reps; $rep++) {
      Get-ChildItem $watch -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
      $dst = Join-Path $watch ("transfer-{0}MB-rep{1}.bin" -f $mb, $rep)
      Copy-Item $s.path $dst -Force
      Start-Sleep -Milliseconds 400          # let FileTransfer open+start; TCP backpressure holds the rest
      $r = Read-Exactly $s.bytes 180000
      $shaHex = ([BitConverter]::ToString($r.sha256) -replace '-','')
      $ok = ($r.bytes -eq $s.bytes) -and ($shaHex -eq $s.sha256)
      $mbps = [math]::Round(($r.bytes / 1MB) / ($r.ms / 1000.0), 3)
      $phase2.transfers += [ordered]@{ sizeMB = $mb; rep = $rep; bytes = $r.bytes; ms = [math]::Round($r.ms, 2); MBps = $mbps; sha256Ok = $ok; sha256 = $shaHex; reads = Stat (@($r.readMs)) }
      Log ("P2 transfer " + $mb + "MB rep" + $rep + " bytes=" + $r.bytes + " ms=" + [math]::Round($r.ms,1) + " MBps=" + $mbps + " sha256Ok=" + $ok)
      # wait until FileTransfer has archived the file, so the next rep starts clean
      $dl = (Get-Date).AddSeconds(60)
      while ((Get-Date) -lt $dl) { if (-not (Test-Path $dst)) { break }; Start-Sleep -Milliseconds 200 }
      Start-Sleep -Milliseconds 300
    }
  }
  $phase2.ftLogTail = ((Get-Content $ftLog -Raw -ErrorAction SilentlyContinue) -split "`r?`n" | Select-Object -Last 8) -join ' / '
  $phase2.status = 'ok'
} catch {
  $phase2.status = 'FAILED: ' + $_.Exception.Message
  Log ("P2 FAILED: " + $_.Exception.Message)
} finally {
  Free-Read
  if ($h -ne [IntPtr]::Zero -and $h -ne [IntPtr](-1)) { [void][P0Io]::CloseHandle($h); $h = [IntPtr]::Zero }
  if ($evt -ne [IntPtr]::Zero) { [void][P0Io]::CloseHandle($evt); $evt = [IntPtr]::Zero }
  if ($ftProc -and -not $ftProc.HasExited) { try { $ftProc.Kill(); Log 'P2 FileTransfer.exe killed' } catch {} }
  try { $null = & $vsp --stop 2>&1 } catch {}
}

# =========================================================== phase 3
Start-Sleep -Seconds 1
$reportAfter = GetReport
Log ("REPORT after: " + $reportAfter)
$result.reportAfter = $reportAfter
$ca = GetCounters
$result.countersAfter = $ca

# ---------------------------------------------------------------- statistics
$result.summary = [ordered]@{}
$result.summary.ttfb4kDevice = Stat (@($result.phase1.ttfb4k | ForEach-Object { $_.ttfbMs } | Where-Object { $_ -ge 0 }))
$result.summary.ttfb4kEndToEnd = Stat (@($result.phase2.ttfb4k | ForEach-Object { $_.placeToFirstByteMs }))
foreach ($mb in $SizesMB) {
  $rows = @($result.phase2.transfers | Where-Object { $_.sizeMB -eq $mb })
  $result.summary["transfer_${mb}MB"] = [ordered]@{
    ms = Stat (@($rows | ForEach-Object { $_.ms }))
    MBps = Stat (@($rows | ForEach-Object { $_.MBps }))
    perReadMs = Stat (@($rows | ForEach-Object { $_.reads.values }))
    allHashOk = [bool](@($rows | Where-Object { -not $_.sha256Ok }).Count -eq 0)
  }
}
$result.finishedAt = & $ts
$result | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath (Join-Path $Root "$Tag.json") -Encoding UTF8
Log ("WROTE: " + (Join-Path $Root "$Tag.json"))
Log ("SUMMARY " + (J $result.summary))
$fails = 0
if ($result.phase1.status -ne 'ok') { $fails++ }
if ($result.phase2.status -ne 'ok') { $fails++ }
exit $fails
