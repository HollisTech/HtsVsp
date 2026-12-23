# p0-throughput.ps1 -- P0.4 TCP->COM throughput, runs on w11test as SYSTEM (session 0).
#
# WHY THIS EXISTS: FileTransfer.exe could not be driven as the TCP peer on this build --
# the driver dials an in-process .NET listener fine (p0-perf.ps1 phase 1) but never dials
# FileTransfer.exe's socket (two attempts, no "Client connected" line, empty watch dir; see
# evidence 11-perf-run1.json / 15-perf-final-console.txt). Rather than ship a fixture with no
# throughput number, this payload streams the same files with the same packet size from an
# in-payload TCP writer. The device under measurement is unchanged: one CONFIGURE, one socket,
# reads on \\.\COM<n> in 64 KB chunks, SHA-256 equality against the source.
param(
  [int]$Port = 7403, [int]$Reps = 3, [int[]]$SizesMB = @(10,100), [int]$ChunkBytes = 65536,
  [int]$PacketSize = 4096, [string]$Tag = 'p0-throughput', [string]$Root = 'C:\ProgramData\hermes-smoke'
)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Net.Sockets;
using System.Threading;
public static class P0T {
  // waits for the driver to dial, then writes the file in PacketSize chunks (what
  // FileTransfer.exe does) and reports bytes written + elapsed on the sender side
  public static volatile bool Done;
  public static volatile bool Failed;
  public static string Error = "";
  public static long Sent;
  public static double SendMs;
  public static void SendFile(TcpListener listener, string path, int packetSize) {
    Done = false; Failed = false; Sent = 0; Error = "";
    try {
      var sw = System.Diagnostics.Stopwatch.StartNew();
      using (var client = listener.AcceptTcpClient()) {
        client.NoDelay = true;
        var ns = client.GetStream();
        var buf = new byte[packetSize];
        using (var fs = File.OpenRead(path)) {
          int n;
          while ((n = fs.Read(buf, 0, buf.Length)) > 0) ns.Write(buf, 0, n);
          ns.Flush();
          Sent = fs.Length;
        }
      }
      sw.Stop(); SendMs = sw.Elapsed.TotalMilliseconds; Done = true;
    } catch (Exception e) { Error = e.GetType().Name + ": " + e.Message; Failed = true; Done = true; }
  }
  public static void Start(TcpListener listener, string path, int packetSize) {
    var t = new Thread(delegate() { SendFile(listener, path, packetSize); });
    t.IsBackground = true; t.Start();
  }
  [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sa, uint disp, uint flags, IntPtr tmpl);
  [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError=true, EntryPoint="ReadFile")]
  public static extern bool ReadFileNative(IntPtr h, IntPtr buf, uint n, IntPtr read, IntPtr ov);
  [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError=true, EntryPoint="GetOverlappedResult")]
  public static extern bool GetOverlappedResultNative(IntPtr h, IntPtr ov, out uint transferred, bool wait);
  [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError=true)]
  public static extern IntPtr CreateEventW(IntPtr sa, bool manual, bool initial, IntPtr name);
  [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool CloseHandle(IntPtr h);
  public const uint GENERIC_READ=0x80000000, GENERIC_WRITE=0x40000000, OPEN_EXISTING=3, FILE_FLAG_OVERLAPPED=0x40000000;
  public const int OVERLAPPED_SIZE=32, HEVENT_OFFSET=24, ERROR_IO_PENDING=997, ERROR_IO_INCOMPLETE=996;
}
"@

function Log($m) { [Console]::WriteLine([string]$m) }
$res = [ordered]@{ collectedAt = (Get-Date).ToString('o'); phase = 'throughput'; runs = @() }

$serial = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
$comName = $null
foreach ($p in $serial.PSObject.Properties) { if ($p.Value -match '^COM\d+$') { $comName = $p.Value; break } }
if (-not $comName) { Log 'FATAL: no COM port'; exit 2 }
$comNum = [int]($comName -replace 'COM','')
$wudfPid = $null; $modVer = $null; $modSha = $null
foreach ($w in @(Get-Process WUDFHost -ErrorAction SilentlyContinue)) { foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $wudfPid = $w.Id; $modVer = (Get-Item $m.FileName).VersionInfo.FileVersion; $modSha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash } } }
$res.dut = [ordered]@{ comPort=$comName; comNumber=$comNum; wudfHostPid=$wudfPid; moduleFileVersion=$modVer; moduleSha256=$modSha
  powerPlan = (((& powercfg.exe /getactivescheme) -join ' ').Trim()); packetSize=$PacketSize; chunkBytes=$ChunkBytes; reps=$Reps; sizesMB=$SizesMB
  sender = 'in-payload TCP writer (P0T.SendFile), FileTransfer.exe unavailable as peer -- see baseline-perf.json gaps' }
Log ("IDENTITY com=$comName wudfPid=$wudfPid module=$modVer sha256=$modSha")

$vsp = Join-Path $Root 'package\vspControl.exe'
$src = Join-Path $Root 'perf\src'
$null = New-Item -ItemType Directory -Path $src -Force
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
$listener.Start()
$h = [IntPtr]::Zero; $evt = [IntPtr]::Zero
try {
  $h = [P0T]::CreateFileW("\\.\$comName", ([P0T]::GENERIC_READ -bor [P0T]::GENERIC_WRITE), 0, [IntPtr]::Zero, [P0T]::OPEN_EXISTING, [P0T]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
  if ($h -eq [IntPtr](-1) -or $h -eq [IntPtr]::Zero) { throw ("CreateFile failed " + [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()) }
  $evt = [P0T]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero)
  $cfg = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  Log ("configure exit=$LASTEXITCODE :: " + ($cfg -replace "`r?`n", ' / '))

  foreach ($mb in $SizesMB) {
    $path = Join-Path $src ("src-{0}MB.bin" -f $mb)
    if (-not (Test-Path $path) -or (Get-Item $path).Length -ne ($mb * 1MB)) {
      $fs = [IO.File]::Create($path); $rnd = New-Object Random (7000 + $mb); $chunk = New-Object byte[] (1MB)
      for ($k = 0; $k -lt $mb; $k++) { $rnd.NextBytes($chunk); $fs.Write($chunk, 0, $chunk.Length) }
      $fs.Close()
    }
    $srcSha = (Get-FileHash $path -Algorithm SHA256).Hash
    $bytes = (Get-Item $path).Length
    for ($rep = 1; $rep -le $Reps; $rep++) {
      $buf = New-Object byte[] $bytes
      $got = 0; $readMs = New-Object System.Collections.ArrayList
      [P0T]::Start($listener, $path, $PacketSize)
      # the driver dials as soon as the first read is pending
      $ov = [System.Runtime.InteropServices.Marshal]::AllocHGlobal([P0T]::OVERLAPPED_SIZE)
      [System.Runtime.InteropServices.Marshal]::WriteIntPtr($ov, [P0T]::HEVENT_OFFSET, $evt)
      $sw = [Diagnostics.Stopwatch]::StartNew()
      try {
        while ($got -lt $bytes -and $sw.Elapsed.TotalSeconds -lt 300) {
          $n = [Math]::Min($ChunkBytes, $bytes - $got)
          $pin = [Runtime.InteropServices.GCHandle]::Alloc($buf, 'Pinned')
          try {
            $null = [System.Runtime.InteropServices.Marshal]::WriteIntPtr($ov, 0, [IntPtr]::Zero)
            $ok = [P0T]::ReadFileNative($h, $pin.AddrOfPinnedObject(), [uint32]$n, [IntPtr]::Zero, $ov)
            $err = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
            if (-not $ok -and $err -ne [P0T]::ERROR_IO_PENDING) { throw ("ReadFile error $err at offset $got") }
            $swR = [Diagnostics.Stopwatch]::StartNew()
            while ($true) {
              $done = [uint32]0
              if ([P0T]::GetOverlappedResultNative($h, $ov, [ref]$done, $false)) { break }
              $e2 = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
              if ($e2 -ne [P0T]::ERROR_IO_INCOMPLETE) { throw ("read completed with error $e2 at offset $got") }
              if ($swR.Elapsed.TotalSeconds -gt 120) { throw ("read stalled at offset $got") }
              Start-Sleep -Milliseconds 1
            }
            $null = $readMs.Add([math]::Round($swR.Elapsed.TotalMilliseconds, 4))
            if ($done -le 0) { throw "zero-length read at offset $got" }
            $got += $done
          } finally { $pin.Free() }
        }
        $sw.Stop()
        $sha = ([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($buf, 0, $got)) -replace '-','')
        $r = [ordered]@{ sizeMB=$mb; rep=$rep; bytesReceived=$got; bytesSent=[P0T]::Sent; ms=[math]::Round($sw.Elapsed.TotalMilliseconds,2)
          MBps=[math]::Round(($got/1MB)/($sw.Elapsed.TotalMilliseconds/1000.0),3); senderMs=[math]::Round([P0T]::SendMs,2)
          senderFailed=[P0T]::Failed; senderError=[P0T]::Error; sha256=$sha; sha256Source=$srcSha; sha256Ok=($sha -eq $srcSha)
          reads = @($readMs) }
        $res.runs += $r
        Log ("RUN " + $mb + "MB rep" + $rep + " bytes=" + $got + " ms=" + $r.ms + " MBps=" + $r.MBps + " sha256Ok=" + $r.sha256Ok + " senderErr=" + $r.senderError)
      } finally { [System.Runtime.InteropServices.Marshal]::FreeHGlobal($ov) }
      Start-Sleep -Milliseconds 500
    }
  }
} catch {
  Log ("FAILED: " + $_.Exception.Message)
  $res.error = $_.Exception.Message
} finally {
  if ($h -ne [IntPtr]::Zero -and $h -ne [IntPtr](-1)) { [void][P0T]::CloseHandle($h) }
  if ($evt -ne [IntPtr]::Zero) { [void][P0T]::CloseHandle($evt) }
  try { $listener.Stop() } catch {}
  try { $null = & $vsp --stop 2>&1 } catch {}
}
$res | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $Root "$Tag.json") -Encoding UTF8
Log ("WROTE: " + (Join-Path $Root "$Tag.json"))
if ($res.error) { exit 1 }
exit 0
