# p0-readprobe.ps1 -- is the TCP->COM read path alive on the CURRENT device instance?
# One CONFIGURE, one connection, one 4 KB pending read, one direct socket write.
# Reports elapsed time from the socket write to read completion (= device-only TTFB).
param([int]$Port = 7402, [int]$Bytes = 4096, [string]$Tag = 'p0-readprobe', [switch]$Reset, [int]$ResetWaitSec = 25)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class SerialIo2 {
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
  public const int  OVERLAPPED_SIZE = 32;
  public const int  HEVENT_OFFSET   = 24;
  public static int LastError() { return Marshal.GetLastWin32Error(); }
}
"@

function Log($m) { [Console]::WriteLine([string]$m) }

$serial = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
$comName = $null
foreach ($p in $serial.PSObject.Properties) {
  if ($p.Value -match '^COM\d+$') { $comName = $p.Value; break }
}
if (-not $comName) { Log 'FATAL: no COM port in SERIALCOMM'; exit 2 }
$comNum = [int]($comName -replace 'COM','')
$inst = (Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -like "*$comName*" }).InstanceId
$wudf = @(Get-Process WUDFHost -ErrorAction SilentlyContinue)
$hostPid = ($wudf | Select-Object -First 1).Id
$modPath = $null; $fv = $null; $sha = $null
foreach ($w in $wudf) { foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $modPath = $m.FileName; $fv = (Get-Item $m.FileName).VersionInfo.FileVersion; $sha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash; $hostPid = $w.Id } } }
Log ("COM=$comName instance=$inst wudfPid=$hostPid moduleVersion=$fv moduleSha256=$sha")
Log ("modulePath=$modPath")

if ($Reset) {
  Log '--- device reset phase (F10: is an in-place restart possible without a reboot?) ---'
  $rd = (& pnputil.exe /restart-device "$inst" 2>&1 | Out-String).Trim()
  Log ('pnputil /restart-device: ' + ($rd -replace "`r?`n", ' / '))
  $st = (Get-PnpDevice -InstanceId $inst -ErrorAction SilentlyContinue)
  Log ("state after restart-device attempt: status=$($st.Status) problem=$($st.Problem)")
  if ($st.Status -ne 'OK' -or $rd -match 'not supported|failed|reboot') {
    Log 'trying Disable-PnpDevice / Enable-PnpDevice'
    $d = (& Disable-PnpDevice -InstanceId $inst -Confirm:$false 2>&1 | Out-String).Trim()
    Log ('disable: ' + ($d -replace "`r?`n", ' / '))
    Start-Sleep -Seconds 3
    $e = (& Enable-PnpDevice -InstanceId $inst -Confirm:$false 2>&1 | Out-String).Trim()
    Log ('enable: ' + ($e -replace "`r?`n", ' / '))
    $deadline = (Get-Date).AddSeconds($ResetWaitSec)
    while ((Get-Date) -lt $deadline) {
      $st = (Get-PnpDevice -InstanceId $inst -ErrorAction SilentlyContinue)
      if ($st.Status -eq 'OK') { break }
      Start-Sleep -Milliseconds 500
    }
  }
  Log ("state after reset: status=$($st.Status) problem=$($st.Problem)")
  # re-read everything that a restart can change: COM assignment, hosting process, module
  $serial2 = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue)
  foreach ($p in $serial2.PSObject.Properties) { if ($p.Value -match '^COM\d+$') { $comName = $p.Value; break } }
  $comNum = [int]($comName -replace 'COM','')
  foreach ($w in @(Get-Process WUDFHost -ErrorAction SilentlyContinue)) {
    foreach ($m in $w.Modules) { if ($m.ModuleName -ieq 'htsvsp.dll') { $modPath = $m.FileName; $fv = (Get-Item $m.FileName).VersionInfo.FileVersion; $sha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash; $hostPid = $w.Id } }
  }
  Log ("after reset: COM=$comName wudfPid=$hostPid moduleVersion=$fv moduleSha256=$sha")
}

$vsp = 'C:\ProgramData\hermes-smoke\package\vspControl.exe'
if (-not (Test-Path $vsp)) { Log "FATAL: vspControl not staged at $vsp"; exit 2 }
Log ('REPORT before: ' + ((& $vsp --report 2>&1 | Out-String).Trim() -replace "`r?`n", ' | '))

$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
$listener.Start()
$h = [IntPtr]::Zero; $evt = [IntPtr]::Zero; $client = $null; $stream = $null
$result = [ordered]@{}
try {
  $h = [SerialIo2]::CreateFileW("\\.\$comName", ([SerialIo2]::GENERIC_READ -bor [SerialIo2]::GENERIC_WRITE), 0, [IntPtr]::Zero, [SerialIo2]::OPEN_EXISTING, [SerialIo2]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
  if ($h -eq [IntPtr](-1) -or $h -eq [IntPtr]::Zero) { throw ("CreateFile failed, error " + [SerialIo2]::LastError()) }
  $evt = [SerialIo2]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero)
  $cfg = (& $vsp --client --port "$Port" --ipaddress 127.0.0.1 --selectPort "$comNum" 2>&1 | Out-String).Trim()
  Log ("configure exit=$LASTEXITCODE :: " + ($cfg -replace "`r?`n", ' / '))
  $deadline = (Get-Date).AddSeconds(20)
  while (-not $listener.Pending() -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
  if (-not $listener.Pending()) { throw 'driver never connected' }
  $client = $listener.AcceptTcpClient(); $client.ReceiveTimeout = 8000; $stream = $client.GetStream()
  Log ("accepted driver connection from " + $client.Client.RemoteEndPoint.ToString())

  $payload = New-Object byte[] $Bytes
  (New-Object Random 42).NextBytes($payload)
  $buf  = New-Object byte[] $Bytes
  $ovR  = [Runtime.InteropServices.Marshal]::AllocHGlobal([SerialIo2]::OVERLAPPED_SIZE)
  $pinB = [Runtime.InteropServices.GCHandle]::Alloc($buf, 'Pinned')
  try {
    [Runtime.InteropServices.Marshal]::WriteIntPtr($ovR, [SerialIo2]::HEVENT_OFFSET, $evt)
    $rd = [SerialIo2]::ReadFileNative($h, $pinB.AddrOfPinnedObject(), [uint32]$Bytes, [IntPtr]::Zero, $ovR)
    $re = [SerialIo2]::LastError()
    Log ("ReadFile issued for $Bytes bytes returned=$rd err=$re (997=pending)")
    Start-Sleep -Milliseconds 300
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $stream.Write($payload, 0, $payload.Length); $stream.Flush()
    $tSent = $sw.Elapsed.TotalMilliseconds
    $m = 0; $ttfb = -1
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
      $done = [uint32]0
      if ([SerialIo2]::GetOverlappedResultNative($h, $ovR, [ref]$done, $false)) { $m = [int]$done; $ttfb = $sw.Elapsed.TotalMilliseconds; break }
      $ge = [SerialIo2]::LastError()
      if ($ge -ne 996) { throw "ReadFile completed with error $ge" }
      Start-Sleep -Milliseconds 1
    }
    $same = $false
    if ($m -eq $Bytes) { $same = ([Convert]::ToBase64String($buf) -eq [Convert]::ToBase64String($payload)) }
    Log ("RESULT: socketWrite=${tSent}ms readComplete=${ttfb}ms bytes=$m of $Bytes identical=$same")
    $result = [ordered]@{ comPort=$comName; instance=$inst; bytesRequested=$Bytes; bytesCompleted=$m; socketWriteMs=[math]::Round($tSent,3); readCompleteMs=[math]::Round($ttfb,3); identical=$same; wudfHostPid=$hostPid; moduleVersion=$fv; moduleSha256=$sha }
  } finally { $pinB.Free(); [Runtime.InteropServices.Marshal]::FreeHGlobal($ovR) }
} catch {
  Log ("FAIL: " + $_.Exception.Message)
  $result = [ordered]@{ comPort=$comName; instance=$inst; error=$_.Exception.Message; wudfHostPid=$hostPid; moduleVersion=$fv; moduleSha256=$sha }
} finally {
  if ($h -ne [IntPtr]::Zero -and $h -ne [IntPtr](-1)) { [void][SerialIo2]::CloseHandle($h) }
  if ($evt -ne [IntPtr]::Zero) { [void][SerialIo2]::CloseHandle($evt) }
  if ($stream) { try { $stream.Close() } catch {} }
  if ($client) { try { $client.Close() } catch {} }
  try { $listener.Stop() } catch {}
}
Log ('REPORT after:  ' + ((& $vsp --report 2>&1 | Out-String).Trim() -replace "`r?`n", ' | '))
$result | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath ("C:\ProgramData\hermes-smoke\$Tag.json") -Encoding UTF8
Log ("WROTE: C:\ProgramData\hermes-smoke\$Tag.json")
