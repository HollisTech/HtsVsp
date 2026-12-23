# p0-p2.ps1 -- P0.4 phase B, runs on w11test as NT AUTHORITY\SYSTEM (session 0).
#
# Application throughput with FileTransfer.exe as the TCP peer -- the shipping client:
# it listens, the driver dials it (client mode), and every file dropped into its watch
# directory is streamed into the port; this payload reads COM<n> and hashes what it got.
#   * 10 MB and 100 MB, N repetitions each: place -> last byte, first byte -> last byte,
#     per-read latency, SHA-256 equality against the source file
#   * WUDFHost.exe CPU during each repetition
#   * IOCTL_HTSVSP_REPORT counters before/after as a cross-check
#
# Connection detection is netstat, NOT the FileTransfer log: FileTransfer writes
# "Client connected" with "\n", not std::endl, so the line stays in the ofstream buffer
# until the next flushed line -- scanning the log for it is always false (p0-perf3).
#
# Raw Win32 only (F1/F6): native OVERLAPPED + a pinned buffer, one read outstanding.
param(
  [int]$Port = 7412,
  [int]$Reps = 3,
  [int[]]$SizesMB = @(10,100),
  [int]$Chunk = 4096,
  [int]$PacketSize = 4096,
  [int]$TransmitIntervalMs = 1,
  [int]$RepTimeoutSec = 240,
  [string]$Tag = 'p0-p2',
  [string]$Root = 'C:\ProgramData\hermes-smoke'
)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class P0IoB {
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
    p50 = [math]::Round((Pct $sorted 0.50), 4); p95 = [math]::Round((Pct $sorted 0.95), 4)
  }
}
$result = [ordered]@{ tag = $Tag; collectedAt = (Get-Date).ToString('o') }

# ---------------------------------------------------------------- cold start
# In-place restart only (never /delete-driver -- F4 renumbers COM3). A ClientThread that
# has spun with a read pending stops serving the socket, so phase B always starts clean.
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
  $reset.ready = $ready; $reset.status = 'ok'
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
$hostPid = $null; $modPath = $null; $modVer = $null; $modSha = $null
foreach ($w in @(Get-Process WUDFHost -ErrorAction SilentlyContinue)) {
  try { foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $hostPid = $w.Id; $modPath = $m.FileName; $modVer = (Get-Item $m.FileName).VersionInfo.FileVersion; $modSha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash } } } catch {}
}
Log "IDENTITY com=$comName instance=$($dev.InstanceId) status=$($dev.Status) wudfPid=$hostPid module=$modVer sha256=$modSha"
$vsp = Join-Path $Root 'package\vspControl.exe'
$ft  = Join-Path $Root 'package\FileTransfer.exe'
if (-not (Test-Path $vsp)) { Log "FATAL: missing $vsp"; exit 2 }
if (-not (Test-Path $ft))  { Log "FATAL: missing $ft";  exit 2 }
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

$phase = [ordered]@{ transfers = @(); status = 'not-run'; events = @() }
$result.phase = $phase
$ftProc = $null
$h = [IntPtr]::Zero; $evt = [IntPtr]::Zero; $pin = $null; $buf = $null

function Open-Device {
  $script:h = [P0IoB]::CreateFileW("\\.\$comName", ([P0IoB]::GENERIC_READ -bor [P0IoB]::GENERIC_WRITE), 0, [IntPtr]::Zero, [P0IoB]::OPEN_EXISTING, [P0IoB]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
  if ($script:h -eq [IntPtr](-1) -or $script:h -eq [IntPtr]::Zero) { throw ("CreateFile failed, error " + [P0IoB]::LastError()) }
}
function New-Ov([IntPtr]$hEvent) {
  $ov = [Runtime.InteropServices.Marshal]::AllocHGlobal([P0IoB]::OVERLAPPED_SIZE)
  for ($i = 0; $i -lt [P0IoB]::OVERLAPPED_SIZE; $i++) { [Runtime.InteropServices.Marshal]::WriteByte($ov, $i, 0) }
  [Runtime.InteropServices.Marshal]::WriteIntPtr($ov, [P0IoB]::HEVENT_OFFSET, $hEvent)
  return $ov
}
function Wait-Completion([IntPtr]$ov, [int]$timeoutMs) {
  $done = [uint32]0
  if ([P0IoB]::GetOverlappedResultNative($script:h, $ov, [ref]$done, $false)) { return [int]$done }
  $rc = [P0IoB]::WaitForSingleObject($script:evt, [uint32]$timeoutMs)
  if ($rc -ne 0) { throw ("read did not complete within " + $timeoutMs + " ms (wait rc=" + $rc + ")") }
  if ([P0IoB]::GetOverlappedResultNative($script:h, $ov, [ref]$done, $false)) { return [int]$done }
  throw ("read completed with error " + [P0IoB]::LastError())
}

# read exactly $total bytes; the pinned buffer is reused and only one read is outstanding
function Read-Exactly([long]$total, [int]$perReadTimeoutMs) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  $dummy = New-Object byte[] $Chunk
  $got = 0L; $firstByteMs = $null; $perRead = New-Object System.Collections.ArrayList; $aborts = 0
  $ov = New-Ov $evt
  $swAll = [Diagnostics.Stopwatch]::StartNew()
  try {
    while ($got -lt $total) {
      if ($swAll.Elapsed.TotalMilliseconds -gt ($RepTimeoutSec * 1000)) { throw ("transfer timed out at " + $got + "/" + $total + " bytes") }
      $n = [int][Math]::Min([long]$Chunk, ($total - $got))
      # fresh OVERLAPPED state per read: reusing a block whose Internal still holds a
      # completed status makes GetOverlappedResult report the *previous* completion --
      # measured as error 995 (ERROR_OPERATION_ABORTED) on the first rep.
      for ($z = 0; $z -lt [P0IoB]::OVERLAPPED_SIZE; $z++) { [Runtime.InteropServices.Marshal]::WriteByte($ov, $z, 0) }
      [Runtime.InteropServices.Marshal]::WriteIntPtr($ov, [P0IoB]::HEVENT_OFFSET, $evt)
      $sw1 = [Diagnostics.Stopwatch]::StartNew()
      $ok = [P0IoB]::ReadFileNative($script:h, $script:pin.AddrOfPinnedObject(), [uint32]$n, [IntPtr]::Zero, $ov)
      $err = [P0IoB]::LastError()
      if (-not $ok -and $err -ne [P0IoB]::ERROR_IO_PENDING) { throw ("ReadFile failed, error " + $err) }
      try { $bytes = Wait-Completion $ov $perReadTimeoutMs }
      catch {
        if (($_.Exception.Message -match 'error 995') -and ($aborts -lt 5)) { $aborts++; $phase.events += ("aborted read at " + $got + "/" + $total + ", re-issued"); continue }
        throw
      }
      if ($bytes -le 0) { throw "read completed with 0 bytes" }
      [void]$sha.TransformBlock($script:buf, 0, $bytes, $dummy, 0)
      $got += $bytes
      if (-not $firstByteMs) { $firstByteMs = $swAll.Elapsed.TotalMilliseconds }
      [void]$perRead.Add([math]::Round($sw1.Elapsed.TotalMilliseconds, 3))
    }
    [void]$sha.TransformFinalBlock((New-Object byte[] 0), 0, 0)
    $hex = -join ($sha.Hash | ForEach-Object { $_.ToString('x2') })
    return [pscustomobject]@{ bytes = $got; sha256 = $hex; firstByteMs = $firstByteMs
                              totalMs = $swAll.Elapsed.TotalMilliseconds; perReadMs = $perRead }
  } finally { [Runtime.InteropServices.Marshal]::FreeHGlobal($ov); $sha.Dispose() }
}

try {
  $watch = Join-Path $Root 'perf2\watch'
  $arch  = Join-Path $Root 'perf2\archive'
  $src   = Join-Path $Root 'perf2\src'
  foreach ($d in @($watch, $arch, $src)) { $null = New-Item -ItemType Directory -Path $d -Force }
  Get-ChildItem $watch -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
  Get-ChildItem $arch  -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
  $ftLog = Join-Path $Root 'perf2\filetransfer.log'
  Remove-Item $ftLog -Force -ErrorAction SilentlyContinue

  $ftArgs = @('-p', "$Port", '-d', $watch, '-a', $arch, '-s', "$PacketSize", '-i', "$TransmitIntervalMs", '-l', $ftLog)
  $phase.fileTransferCmd = "$ft " + ($ftArgs -join ' ')
  Log ("START FileTransfer: " + $phase.fileTransferCmd)
  $ftProc = Start-Process -FilePath $ft -ArgumentList $ftArgs -PassThru -WindowStyle Hidden
  Start-Sleep -Seconds 2
  if ($ftProc.HasExited) { throw ("FileTransfer.exe exited rc=" + $ftProc.ExitCode) }

  # the driver starts its socket in the file-object context: open the handle first
  Open-Device
  $script:buf = New-Object byte[] $Chunk
  $script:pin = [Runtime.InteropServices.GCHandle]::Alloc($script:buf, 'Pinned')
  $script:evt = [P0IoB]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero)

  $cfg = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  $phase.configure = $cfg
  Log ("CONFIGURE exit=$LASTEXITCODE :: " + ($cfg -replace "`r?`n", ' / '))

  # connection detection: netstat, not the FileTransfer log (see header)
  $connected = $false; $netLines = @(); $dl = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $dl) {
    $netLines = @((& netstat.exe -ano 2>&1) | Select-String -SimpleMatch (":" + $Port) | ForEach-Object { $_.ToString().Trim() })
    if (($netLines | Where-Object { $_ -match 'ESTABLISHED' }).Count -gt 0) { $connected = $true; break }
    Start-Sleep -Milliseconds 250
  }
  $phase.netstat = $netLines
  $phase.connected = $connected
  Log ("CONNECTED " + $connected + " :: " + ($netLines -join ' ; '))
  if (-not $connected) { throw 'no ESTABLISHED connection to FileTransfer.exe after CONFIGURE' }

  $sources = @{}
  foreach ($mb in $SizesMB) {
    $p = Join-Path $src ("src-{0}MB.bin" -f $mb)
    if (-not (Test-Path $p)) { throw ("missing source file $p -- it is staged from the host, never generated in the guest") }
    if ((Get-Item $p).Length -ne ($mb * 1MB)) { throw ("source file $p is " + (Get-Item $p).Length + " bytes, expected " + ($mb * 1MB)) }
    $sources[$mb] = [pscustomobject]@{ path = $p; sha256 = (Get-FileHash $p -Algorithm SHA256).Hash; bytes = (Get-Item $p).Length }
    Log ("SOURCE " + $mb + "MB bytes=" + $sources[$mb].bytes + " sha256=" + $sources[$mb].sha256)
  }

  foreach ($mb in $SizesMB) {
    $s = $sources[$mb]
    for ($i = 1; $i -le $Reps; $i++) {
      $name = "rep-{0}MB-{1}.bin" -f $mb, $i
      $dst = Join-Path $watch $name
      $w = Get-Process -Id $hostPid -ErrorAction SilentlyContinue
      $cpu0 = if ($w) { $w.Refresh(); $w.TotalProcessorTime.TotalSeconds } else { $null }
      $swPlace = [Diagnostics.Stopwatch]::StartNew()
      Copy-Item $s.path $dst -Force
      $rec = [ordered]@{ sizeMB = $mb; rep = $i; file = $name; targetBytes = $s.bytes; sourceSha256 = $s.sha256 }
      try {
        $r = Read-Exactly $s.bytes 30000
        $placeToLast = $swPlace.Elapsed.TotalMilliseconds
        $firstToLast = $placeToLast - $r.firstByteMs
        $rec.bytes = $r.bytes
        $rec.shaMatch = ($r.sha256 -eq $s.sha256)
        $rec.receivedSha256 = $r.sha256
        $rec.placeToFirstByteMs = [math]::Round($r.firstByteMs, 3)
        $rec.placeToLastByteMs = [math]::Round($placeToLast, 3)
        $rec.firstToLastByteMs = [math]::Round($firstToLast, 3)
        $rec.MBpsPlaceToLast = [math]::Round($mb / ($placeToLast / 1000.0), 3)
        $rec.MBpsFirstToLast = [math]::Round($mb / ($firstToLast / 1000.0), 3)
        $reads = @($r.perReadMs)
        $rec.reads = $reads.Count
        $rec.perReadMs = Stat $reads
        if ($w) { $w.Refresh(); $cpu1 = $w.TotalProcessorTime.TotalSeconds
                  $rec.wudfCpuSec = [math]::Round(($cpu1 - $cpu0), 3)
                  $rec.wudfCpuPercentOfOneCore = [math]::Round(100.0 * ($cpu1 - $cpu0) / ($placeToLast / 1000.0), 2) }
        $rec.status = if ($rec.shaMatch) { 'ok' } else { 'HASH-MISMATCH' }
        Log ("TRANSFER " + $mb + "MB rep" + $i + " bytes=" + $r.bytes + " sha=" + $rec.shaMatch + " placeToLast=" + $rec.placeToLastByteMs + "ms firstToLast=" + $rec.firstToLastByteMs + "ms firstByte=" + $rec.placeToFirstByteMs + "ms MBps(dev)=" + $rec.MBpsFirstToLast + " reads=" + $rec.reads + " wudfCpu=" + $rec.wudfCpuSec + "s")
      } catch {
        $rec.status = 'FAILED: ' + $_.Exception.Message
        Log ("TRANSFER " + $mb + "MB rep" + $i + " FAILED: " + $_.Exception.Message)
        $phase.events += ("$mb MB rep $i : " + $_.Exception.Message)
      }
      $phase.transfers += $rec
      # let FileTransfer archive the file so the next rep starts from an empty watch dir
      $dl2 = (Get-Date).AddSeconds(30)
      while ((Get-Date) -lt $dl2) {
        if (-not (Test-Path $dst)) { break }
        if (Test-Path (Join-Path $arch $name)) { break }
        Start-Sleep -Milliseconds 100
      }
      if (Test-Path $dst) { Start-Sleep -Seconds 2 }
      if (Test-Path $dst) { Remove-Item $dst -Force -ErrorAction SilentlyContinue; $phase.events += ("$mb MB rep $i : FileTransfer did not archive the file; removed by hand") }
      Start-Sleep -Milliseconds 300
    }
  }
  $phase.status = 'ok'
} catch {
  $phase.status = 'FAILED: ' + $_.Exception.Message
  Log ("PHASE B FAILED: " + $_.Exception.Message)
} finally {
  if ($ftProc -and -not $ftProc.HasExited) { try { $ftProc.Kill(); Log 'FileTransfer.exe killed' } catch {} }
  if ($pin) { try { $pin.Free() } catch {} ; $pin = $null }
  if ($h -ne [IntPtr]::Zero -and $h -ne [IntPtr](-1)) { try { [void][P0IoB]::CloseHandle($h) } catch {}; $h = [IntPtr]::Zero }
  if ($evt -ne [IntPtr]::Zero) { try { [void][P0IoB]::CloseHandle($evt) } catch {}; $evt = [IntPtr]::Zero }
}

$result.reportAfter = GetReport
Log ("REPORT after: " + $result.reportAfter)
Log ("FTLOG " + ((@(Get-Content (Join-Path $Root 'perf2\filetransfer.log') -ErrorAction SilentlyContinue | Select-Object -Last 8) -join ' / ')))

$ok = @($phase.transfers | Where-Object { $_.status -eq 'ok' })
$result.summary = [ordered]@{
  status = $phase.status
  connected = $phase.connected
  transfers = $ok.Count
  failed = @($phase.transfers).Count - $ok.Count
  bySize = @{}
}
foreach ($mb in $SizesMB) {
  $rows = @($ok | Where-Object { $_.sizeMB -eq $mb })
  $result.summary.bySize["$mb"] = [ordered]@{
    n = $rows.Count
    MBpsFirstToLast = Stat (@($rows | ForEach-Object { $_.MBpsFirstToLast }))
    placeToLastByteMs = Stat (@($rows | ForEach-Object { $_.placeToLastByteMs }))
    placeToFirstByteMs = Stat (@($rows | ForEach-Object { $_.placeToFirstByteMs }))
    wudfCpuSec = Stat (@($rows | ForEach-Object { $_.wudfCpuSec }))
    allHashesMatch = (@($rows | Where-Object { -not $_.shaMatch }).Count -eq 0)
  }
}
Log ("SUMMARY " + (J $result.summary))
$out = Join-Path $Root ($Tag + '.json')
try {
  Log 'JSON-BUILD'
  $json = $result | ConvertTo-Json -Depth 10
  Log ("JSON-BUILT len=" + $json.Length)
  Set-Content -Path $out -Value $json -Encoding UTF8
  Log ("WROTE: " + $out)
} catch {
  Log ("WRITE FAILED: " + $_.Exception.Message)
  try {
    $min = [ordered]@{ tag = $Tag; status = $phase.status; transfers = $phase.transfers; summary = (J $result.summary)
                        reportBefore = $reportBefore; reportAfter = $result.reportAfter; writeError = $_.Exception.Message }
    [IO.File]::WriteAllText(($out + '.fallback.json'), (J $min), (New-Object Text.UTF8Encoding($false)))
    Log ("WROTE fallback: " + $out + '.fallback.json')
  } catch { Log ("FALLBACK WRITE FAILED: " + $_.Exception.Message) }
}
if ($phase.status -ne 'ok') { exit 1 }
exit 0
