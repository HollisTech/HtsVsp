
<#
  DUT smoke test -- runs on w11test as NT AUTHORITY\SYSTEM (session 0).
  Installs the staged HtsVsp package, proves the device loads, exercises it with
  a real IOCTL round-trip and a byte-level data path, captures event-log
  evidence, and emits a PASS/FAIL table. Exit code = number of failed checks.
#>
param(
  [string]$PkgDir = 'C:\ProgramData\hermes-smoke\package',
  [string]$OutDir = 'C:\ProgramData\hermes-smoke',
  [int]$Port      = 7401
)

$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

# Raw overlapped serial I/O. .NET's SerialPort and FileStream both refuse device
# paths, and the driver completes reads only for requests it can forward to its
# manual read queue, so the test issues ReadFile/WriteFile itself.
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class SerialIo {
  [StructLayout(LayoutKind.Sequential)]
  public struct OVERLAPPED {
    public IntPtr Internal;
    public IntPtr InternalHigh;
    public uint   Offset;
    public uint   OffsetHigh;
    public IntPtr hEvent;
  }
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateFileW(string name, uint access, uint share,
      IntPtr sa, uint disp, uint flags, IntPtr tmpl);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool ReadFile(IntPtr h, byte[] buf, uint n, IntPtr read, ref OVERLAPPED ov);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool WriteFile(IntPtr h, byte[] buf, uint n, IntPtr written, ref OVERLAPPED ov);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool GetOverlappedResult(IntPtr h, ref OVERLAPPED ov, out uint transferred, bool wait);

  // Native-memory variants: for an asynchronous request the kernel writes the
  // completion status into the OVERLAPPED it was handed, and keeps writing into
  // the data buffer, until the IRP completes. A by-ref OVERLAPPED argument is
  // marshalled into a temporary copy that is released when ReadFile returns, so
  // GetOverlappedResult then polls a stale copy and reports ERROR_IO_INCOMPLETE
  // forever. The probe therefore allocates both the OVERLAPPED and the buffer as
  // native memory and passes only pointers.
  public const int OVERLAPPED_SIZE = 32;           // x64: iPtr,iPtr,u32,u32,iPtr
  public const int HEVENT_OFFSET   = 24;
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="ReadFile")]
  public static extern bool ReadFileNative(IntPtr h, IntPtr buf, uint n, IntPtr read, IntPtr ov);
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="WriteFile")]
  public static extern bool WriteFileNative(IntPtr h, IntPtr buf, uint n, IntPtr written, IntPtr ov);
  [DllImport("kernel32.dll", SetLastError=true, EntryPoint="GetOverlappedResult")]
  public static extern bool GetOverlappedResultNative(IntPtr h, IntPtr ov, out uint transferred, bool wait);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern IntPtr CreateEventW(IntPtr sa, bool manual, bool initial, IntPtr name);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern uint WaitForSingleObject(IntPtr h, uint ms);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool CloseHandle(IntPtr h);
  public const uint GENERIC_READ  = 0x80000000;
  public const uint GENERIC_WRITE = 0x40000000;
  public const uint OPEN_EXISTING = 3;
  public const uint FILE_FLAG_OVERLAPPED = 0x40000000;
  public const int  ERROR_IO_PENDING = 997;
  public const uint WAIT_OBJECT_0 = 0;
  public static int LastError() { return Marshal.GetLastWin32Error(); }
}
"@

$global:Checks = New-Object System.Collections.ArrayList
$runStart = Get-Date
$stageSw  = [Diagnostics.Stopwatch]::StartNew()

function Log($m) { [Console]::WriteLine([string]$m) }

function Check {
  param([string]$Id, [string]$What, [scriptblock]$Body)
  $sw  = [Diagnostics.Stopwatch]::StartNew()
  $out = ''
  $ok  = $true
  try {
    $out = (& $Body 2>&1 | Out-String).Trim()
  } catch {
    $out = ($out + "`nEXCEPTION: " + $_.Exception.Message +
            " @ line " + $_.InvocationInfo.ScriptLineNumber).Trim()
    $ok = $false
  }
  $sw.Stop()
  $null = $global:Checks.Add([pscustomobject]@{
    id = $Id; what = $What; pass = [bool]$ok; seconds = [math]::Round($sw.Elapsed.TotalSeconds,2); detail = $out
  })
  $flag = if ($ok) { 'PASS' } else { 'FAIL' }
  Log ("[$flag] $Id  $What")
  if ($out) { Log (($out -split "`r?`n" | ForEach-Object { '       ' + $_ }) -join "`n") }
}

function Stage($n) {
  $s = [math]::Round($stageSw.Elapsed.TotalSeconds, 1)
  $stageSw.Restart()
  Log ""
  Log ("===== STAGE $n  (" + $s + " s since previous stage) =====")
}

function Get-HtsVspDevices {
  $found = @()
  foreach ($d in @(Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue)) {
    $hw = $null
    try { $hw = (Get-PnpDeviceProperty -InstanceId $d.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction Stop).Data } catch {}
    if ($hw -contains 'UMDF\HtsVsp') { $found += $d }
  }
  return $found
}

Log ("SMOKE START " + $runStart.ToString('o') + "  host=" + $env:COMPUTERNAME + "  user=" + [Security.Principal.WindowsIdentity]::GetCurrent().Name)
Log ("PkgDir=" + $PkgDir + "  Port=" + $Port)

# ---------------------------------------------------------------- stage 0: pre
Stage '0-pre-state'
$preStore   = & pnputil.exe /enum-drivers 2>&1 | Out-String
$preDevices = @(Get-HtsVspDevices)
$preSerial  = ((Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue) |
                 Select-Object * -ExcludeProperty PS* | Format-List | Out-String).Trim()
$preHosts   = @(& Get-Process WUDFHost -ErrorAction SilentlyContinue)

Log ("--- pre: store blocks mentioning htsvsp / this provider ---")
Log ((($preStore -split "`r?`n") | Select-String -Pattern 'oem\d+\.inf|htsvsp\.inf|Hollis' | ForEach-Object { $_.Line }) -join "`n")
Log "--- pre: HtsVsp devices ---"
Log (($preDevices | Format-Table -AutoSize InstanceId,Status,Problem,Class,FriendlyName | Out-String).Trim())
Log "--- pre: SERIALCOMM ---"
Log $preSerial
Log ("--- pre: WUDFHost pids: " + (($preHosts | ForEach-Object { $_.Id }) -join ',') + " ---")
Log ("--- pre: store entries total: " +
     (($preStore -split "`r?`n" | Select-String -Pattern 'Driver Version' | Measure-Object).Count) + " ---")

Check 'DUT-01' 'host runs as SYSTEM in session 0 with an unfiltered admin token' {
  $id = [Security.Principal.WindowsIdentity]::GetCurrent()
  $pr = [Security.Principal.WindowsPrincipal]::new($id)
  $sess = [Diagnostics.Process]::GetCurrentProcess().SessionId
  "whoami=$($id.Name) session=$sess admin=$($pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))"
  if (-not $id.IsSystem) { throw 'not SYSTEM' }
  if ($sess -ne 0) { throw "not in session 0 (session $sess)" }
}

Check 'DUT-02' 'staged package present and hashable on the DUT' {
  foreach ($f in @('HtsVsp.dll','htsvsp.inf','htsvsp.cat','vspControl.exe')) {
    $p = Join-Path $PkgDir $f
    if (-not (Test-Path $p)) { throw "missing $p" }
    "{0,-16} {1,8} bytes  sha256={2}" -f $f, (Get-Item $p).Length, (Get-FileHash $p -Algorithm SHA256).Hash.ToLower()
  }
}

# ------------------------------------------------------------- stage 1: install
Stage '1-install'
$infPath = Join-Path $PkgDir 'htsvsp.inf'

# expected version comes from the INF itself, so the payload never hard-codes a
# build number (rebuilding with a new -buildNumber must not require an edit here)
$expectVer = '?'
try {
  $infText = Get-Content -LiteralPath $infPath -Raw -Encoding Unicode
  if ($infText -match 'DriverVer\s*=\s*\S+\s*,\s*(\S+)') { $expectVer = $Matches[1] }
} catch { Log ("could not read DriverVer from the INF: " + $_.Exception.Message) }
Log ("expected driver version from the staged INF: " + $expectVer)

$addOut = & pnputil.exe /add-driver $infPath /install 2>&1 | Out-String
$addRc  = $LASTEXITCODE
Log ("pnputil /add-driver ... /install  exit=" + $addRc)
Log $addOut.Trim()

Check 'DUT-03' 'pnputil /add-driver htsvsp.inf /install succeeds (259 = same package already staged)' {
  $addOut.Trim()
  if ($addRc -ne 0 -and $addRc -ne 259) { throw "pnputil exit $addRc" }
  if ($addRc -eq 259) { "note: exit 259 -- this exact package is already in the store (re-run is idempotent)" }
}

$store  = & pnputil.exe /enum-drivers 2>&1 | Out-String
$ourOem = @()
foreach ($b in ($store -split "`r?`n`r?`n")) {
  if ($b -match 'htsvsp\.inf' -and $b -match 'Hollis Technology Solutions') {
    $name = if ($b -match 'Published Name:\s*(\S+)') { $Matches[1] } else { '?' }
    # pnputil prints "Driver Version:     MM/DD/YYYY M.m.p.build" on one line
    $ver  = if ($b -match 'Driver Version:\s*(\S+)\s+(\S+)') { $Matches[2] } else { '?' }
    $dat  = if ($b -match 'Driver Version:\s*(\S+)\s+(\S+)') { $Matches[1] } else { '?' }
    $ourOem += [pscustomobject]@{ Published=$name; Version=$ver; Date=$dat }
  }
}
Log "--- store entries for htsvsp.inf ---"
Log (($ourOem | Format-Table -AutoSize | Out-String).Trim())

Check 'DUT-04' 'the package is in the driver store under an oemNN.inf at the staged version' {
  ($ourOem | Format-Table -AutoSize | Out-String).Trim()
  if (-not $ourOem) { throw 'no htsvsp.inf store entry' }
  if (-not ($ourOem | Where-Object { $_.Version -eq $expectVer })) { throw "no store entry at version $expectVer" }
}

# ------------------------------------------------------------ stage 2: load/verify
Stage '2-load-verify'
$devices = @(Get-HtsVspDevices)
Log "--- devices (hardware id UMDF\HtsVsp) ---"
Log (($devices | Format-Table -AutoSize InstanceId,Status,Problem,Class,FriendlyName | Out-String).Trim())

$inst = ($devices | Select-Object -First 1).InstanceId
Log ("picked instance: " + $inst)

Check 'DUT-05' 'a HtsVsp device is present, Started, problem code 0' {
  if (-not $devices) { throw 'no device with hardware id UMDF\HtsVsp' }
  ($devices | Format-Table -AutoSize InstanceId,Status,Problem,FriendlyName | Out-String).Trim()
  $bad = $devices | Where-Object { $_.Status -ne 'OK' }
  if ($bad) { throw ('unhealthy: ' + (($bad | ForEach-Object { $_.InstanceId + '/' + $_.Status }) -join ',')) }
}

$drvVer = $null; $drvDate = $null; $drvInf = $null
if ($inst) {
  try {
    $drvVer  = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction Stop).Data
    $drvDate = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverDate' -ErrorAction Stop).Data
    $drvInf  = (Get-PnpDeviceProperty -InstanceId $inst -KeyName 'DEVPKEY_Device_DriverInfPath' -ErrorAction Stop).Data
  } catch { Log ("devprop error: " + $_.Exception.Message) }
}
Log ("active driver: inf=$drvInf version=$drvVer date=$drvDate")

Check 'DUT-06' 'the device is running the package just installed' {
  "inf=$drvInf version=$drvVer date=$drvDate (expected $expectVer)"
  if ($drvVer -ne $expectVer) { throw "active driver version is '$drvVer', expected $expectVer" }
}

$serial = ((Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue) |
             Select-Object * -ExcludeProperty PS* | Format-List | Out-String).Trim()
Log "--- SERIALCOMM after install ---"
Log $serial

$comName = $null; $comNum = $null
foreach ($line in ($serial -split "`r?`n")) {
  if ($line -match ':\s*(COM\d+)') { $comName = $Matches[1]; break }
}
if ($comName) { $comNum = [int]($comName -replace 'COM','') }
Log ("COM port assigned: " + $comName + " (number " + $comNum + ")")

Check 'DUT-07' 'a COM port is assigned and registered in HARDWARE\DEVICEMAP\SERIALCOMM' {
  $serial
  if (-not $comName) { throw 'no COM port in SERIALCOMM' }
}

$mods  = @()
$hosts = @(& Get-Process WUDFHost -ErrorAction SilentlyContinue)
foreach ($h in $hosts) {
  foreach ($m in $h.Modules) {
    if ($m.ModuleName -ieq 'HtsVsp.dll') {
      $fv = '?'
      try { $fv = (Get-Item $m.FileName).VersionInfo.FileVersion } catch {}
      $mods += [pscustomobject]@{ Pid=$h.Id; Module=$m.ModuleName; Path=$m.FileName; FileVersion=$fv }
    }
  }
}
Log "--- WUDFHost processes ---"
Log (($hosts | Format-Table -AutoSize Id,ProcessName,HandleCount | Out-String).Trim())
Log "--- HtsVsp.dll loaded in ---"
Log (($mods | Format-Table -AutoSize | Out-String).Trim())

Check 'DUT-08' 'HtsVsp.dll is loaded inside a WUDFHost.exe at the staged version' {
  ($mods | Format-Table -AutoSize | Out-String).Trim()
  if ($mods.Count -lt 1) { throw 'HtsVsp.dll is not loaded in any WUDFHost' }
  if ($mods[0].FileVersion -notlike "$expectVer*") { throw "loaded module version '$($mods[0].FileVersion)', expected $expectVer" }
}

# ------------------------------------------------------------- stage 3: exercise
Stage '3-exercise'
$vsp = Join-Path $PkgDir 'vspControl.exe'

$listDev   = & $vsp --listDevices 2>&1 | Out-String
$listDevRc = $LASTEXITCODE
Log ("vspControl --listDevices (exit=" + $listDevRc + ")")
Log $listDev.Trim()
Check 'DUT-09' 'device enumeration through vspControl works' {
  $listDev.Trim()
  if ($listDevRc -ne 0) { throw "exit $listDevRc" }
  if ($listDev -notmatch 'COM\d+') { throw 'no COM port listed' }
}

$rep1   = & $vsp --report 2>&1 | Out-String
$rep1Rc = $LASTEXITCODE
Log ("vspControl --report #1 (exit=" + $rep1Rc + ")")
Log $rep1.Trim()
Check 'DUT-10' 'IOCTL_HTSVSP_REPORT round-trip returns the driver''s counters' {
  $rep1.Trim()
  if ($rep1Rc -ne 0) { throw "exit $rep1Rc" }
  if ($rep1 -notmatch 'trace level') { throw 'report did not return the expected structure' }
}

Check 'DUT-11' 'bytes round-trip COM <-> TCP loopback through the driver' {
  Log ("  [11.1] binding loopback listener on 127.0.0.1:$Port")
  $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
  $listener.Start()
  $h = [IntPtr]::Zero; $evt = [IntPtr]::Zero; $client = $null; $stream = $null
  try {
    $h = [SerialIo]::CreateFileW("\\.\$comName",
           ([SerialIo]::GENERIC_READ -bor [SerialIo]::GENERIC_WRITE),
           0, [IntPtr]::Zero, [SerialIo]::OPEN_EXISTING, [SerialIo]::FILE_FLAG_OVERLAPPED, [IntPtr]::Zero)
    if ($h -eq [IntPtr](-1) -or $h -eq [IntPtr]::Zero) {
      throw ("CreateFile \\.\" + $comName + " failed, error " + [SerialIo]::LastError())
    }
    $evt = [SerialIo]::CreateEventW([IntPtr]::Zero, $true, $false, [IntPtr]::Zero)
    Log ("  [11.2] opened \\.\$comName overlapped (handle $h)")

    Log ("  [11.3] vspControl --client --port $Port --ipaddress 127.0.0.1 --selectPort $comNum")
    $cfgArgs = @('--client','--port',"$Port",'--ipaddress','127.0.0.1')
    if ($comNum) { $cfgArgs += @('--selectPort',"$comNum") }
    $cfg   = (& $vsp @cfgArgs 2>&1 | Out-String).Trim()
    $cfgRc = $LASTEXITCODE
    Log ("  [11.3] configure exit=$cfgRc :: " + ($cfg -replace "`r?`n",' / '))
    if ($cfgRc -ne 0) { throw "configure failed exit=$cfgRc :: $cfg" }

    $deadline = (Get-Date).AddSeconds(20)
    while (-not $listener.Pending() -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    if (-not $listener.Pending()) { throw 'the driver never connected to the loopback listener' }
    $client = $listener.AcceptTcpClient()
    $client.ReceiveTimeout = 8000
    $stream = $client.GetStream()
    Log ("  [11.4] accepted driver connection from " + $client.Client.RemoteEndPoint.ToString())

    # ---- COM -> TCP. Both directions use a native OVERLAPPED and a pinned
    # buffer: the completion status and payload are written by the kernel after
    # ReadFile/WriteFile have returned, so the struct and array must not move or
    # be released in the meantime (see the SerialIo comment).
    $upBytes = [Text.Encoding]::ASCII.GetBytes("SMOKE-UP-" + [Guid]::NewGuid().ToString('N').Substring(0,8))
    $upText  = [Text.Encoding]::ASCII.GetString($upBytes)
    $ovW   = [Runtime.InteropServices.Marshal]::AllocHGlobal([SerialIo]::OVERLAPPED_SIZE)
    $pinUp = [Runtime.InteropServices.GCHandle]::Alloc($upBytes, 'Pinned')
    try {
      [Runtime.InteropServices.Marshal]::WriteIntPtr($ovW, [SerialIo]::HEVENT_OFFSET, $evt)
      $wr = [SerialIo]::WriteFileNative($h, $pinUp.AddrOfPinnedObject(), [uint32]$upBytes.Length, [IntPtr]::Zero, $ovW)
      $we = [SerialIo]::LastError()
      Log ("  [11.5] WriteFile returned=$wr err=$we for $($upBytes.Length) bytes")
      if (-not $wr) {
        if ($we -ne [SerialIo]::ERROR_IO_PENDING) { throw "WriteFile failed, error $we" }
        $doneW = [uint32]0
        if (-not [SerialIo]::GetOverlappedResultNative($h, $ovW, [ref]$doneW, $true)) {
          throw ("WriteFile did not complete, error " + [SerialIo]::LastError())
        }
        Log ("  [11.5] WriteFile completed asynchronously, transferred=$doneW")
        if ($doneW -ne $upBytes.Length) { throw "WriteFile transferred $doneW of $($upBytes.Length) bytes" }
      }
    } finally {
      $pinUp.Free()
      [Runtime.InteropServices.Marshal]::FreeHGlobal($ovW)
    }
    $got = New-Object byte[] 128
    $n = 0
    $deadline = (Get-Date).AddSeconds(10)
    while ($n -lt $upBytes.Length -and (Get-Date) -lt $deadline) {
      if ($stream.DataAvailable) { $n += $stream.Read($got, $n, $got.Length - $n) } else { Start-Sleep -Milliseconds 50 }
    }
    $gotText = [Text.Encoding]::ASCII.GetString($got, 0, [Math]::Max($n,0))
    Log ("  [11.5] COM->TCP : sent '$upText' received '$gotText' (n=$n)")
    if ($gotText -ne $upText) { throw "COM->TCP payload mismatch ('$gotText' vs '$upText')" }

    # ---- TCP -> COM. This is the direction WinDbg uses, so it is now gated
    # rather than informational: with default (all-zero) timeouts the driver
    # completes a read only when the full requested length has arrived, so the
    # probe asks for exactly the number of bytes the peer sends.
    $global:ReadProbe = 'not attempted'
    try {
      $downBytes = [Text.Encoding]::ASCII.GetBytes("SMOKE-DOWN-" + [Guid]::NewGuid().ToString('N').Substring(0,8))
      $downText  = [Text.Encoding]::ASCII.GetString($downBytes)
      $back = New-Object byte[] $downBytes.Length
      $ovR   = [Runtime.InteropServices.Marshal]::AllocHGlobal([SerialIo]::OVERLAPPED_SIZE)
      $pinDn = [Runtime.InteropServices.GCHandle]::Alloc($back, 'Pinned')
      try {
        [Runtime.InteropServices.Marshal]::WriteIntPtr($ovR, [SerialIo]::HEVENT_OFFSET, $evt)
        $rd = [SerialIo]::ReadFileNative($h, $pinDn.AddrOfPinnedObject(), [uint32]$back.Length, [IntPtr]::Zero, $ovR)
        $re = [SerialIo]::LastError()
        Log ("  [11.6] ReadFile issued for $($back.Length) bytes (returned=$rd err=$re)")
        if (-not $rd -and $re -ne [SerialIo]::ERROR_IO_PENDING) { throw "ReadFile failed, error $re" }
        Start-Sleep -Milliseconds 200
        $stream.Write($downBytes, 0, $downBytes.Length)
        $stream.Flush()
        $m = 0
        $deadline = (Get-Date).AddSeconds(10)
        while ((Get-Date) -lt $deadline) {
          $doneR = [uint32]0
          if ([SerialIo]::GetOverlappedResultNative($h, $ovR, [ref]$doneR, $false)) { $m = [int]$doneR; break }
          $ge = [SerialIo]::LastError()
          if ($ge -ne 996) { throw "ReadFile completed with error $ge" }   # 996 = ERROR_IO_INCOMPLETE
          Start-Sleep -Milliseconds 50
        }
        $backText = [Text.Encoding]::ASCII.GetString($back, 0, [Math]::Max($m,0))
      } finally {
        $pinDn.Free()
        [Runtime.InteropServices.Marshal]::FreeHGlobal($ovR)
      }
      Log ("  [11.6] TCP->COM : sent '$downText' received '$backText' (m=$m)")
      if ($m -eq 0) { throw 'the pending ReadFile was never completed (driver never dequeued it)' }
      if ($backText -ne $downText) { throw "payload mismatch ('$backText' vs '$downText')" }
      $global:ReadProbe = "PASS: '$downText' round-tripped back through the COM side"
    } catch {
      $global:ReadProbe = 'FAIL: ' + $_.Exception.Message
    }
    Log ("  [11.7] TCP->COM read probe: " + $global:ReadProbe)
    if ($global:ReadProbe -notlike 'PASS*') { throw ("read path did not complete: " + $global:ReadProbe) }
  } finally {
    if ($h -ne [IntPtr](-1) -and $h -ne [IntPtr]::Zero) { [void][SerialIo]::CloseHandle($h) }
    if ($evt -ne [IntPtr]::Zero) { [void][SerialIo]::CloseHandle($evt) }
    if ($stream) { try { $stream.Close() } catch {} }
    if ($client) { try { $client.Close() } catch {} }
    try { $listener.Stop() } catch {}
  }
}

$rep2   = & $vsp --report 2>&1 | Out-String
$rep2Rc = $LASTEXITCODE
Log ("vspControl --report #2 (exit=" + $rep2Rc + ")")
Log $rep2.Trim()

Check 'DUT-12' 'driver counters show the traffic that went through the driver' {
  $rep2.Trim()
  $bw = if ($rep2 -match 'bytes written:\s+(\d+)') { [int]$Matches[1] } else { -1 }
  $br = if ($rep2 -match 'bytes read:\s+(\d+)')    { [int]$Matches[1] } else { -1 }
  "bytesWritten=$bw bytesRead=$br  (read probe: $global:ReadProbe)"
  if ($bw -le 0) { throw "no bytes were written through the driver (written=$bw)" }
}

$stopOut = & $vsp --stop 2>&1 | Out-String
Log ("vspControl --stop (exit=" + $LASTEXITCODE + ")")
Log $stopOut.Trim()

# ------------------------------------------------------------ stage 4: evidence
Stage '4-eventlog'
$since = $runStart.AddHours(-24)
$ev = @()
foreach ($logName in @('Microsoft-Windows-DriverFrameworks-UserMode/Operational','System')) {
  try {
    $ev += @(& Get-WinEvent -FilterHashtable @{ LogName = $logName; StartTime = $since } -ErrorAction Stop |
               Where-Object { $_.Message -match 'HtsVsp|htsvsp|UMDF' } |
               Select-Object -First 20 TimeCreated, Id, ProviderName, @{ n='Msg'; e={ (($_.Message -split "`r?`n")[0]) } })
  } catch { Log ("eventlog " + $logName + " : " + $_.Exception.Message) }
}
Log ("--- driver-related events since " + $since.ToString('HH:mm:ss') + " ---")
Log (($ev | Format-Table -AutoSize -Wrap | Out-String).Trim())

Check 'DUT-13' 'the event log records this driver load' {
  ($ev | Format-Table -AutoSize -Wrap | Out-String).Trim()
  if (-not $ev) { throw 'no HtsVsp/UMDF event in the window' }
}

# ------------------------------------------------------------------- summary
Stage '5-summary'
$failed  = @($global:Checks | Where-Object { -not $_.pass })
$summary = [pscustomobject]@{
  started        = $runStart.ToString('o')
  finished       = (Get-Date).ToString('o')
  totalSeconds   = [math]::Round(((Get-Date) - $runStart).TotalSeconds, 1)
  checks         = $global:Checks.Count
  passed         = ($global:Checks.Count - $failed.Count)
  failed         = $failed.Count
  verdict        = if ($failed.Count -eq 0) { 'PASS' } else { 'FAIL' }
  device         = $inst
  comPort        = $comName
  driverInf      = $drvInf
  driverVersion  = $drvVer
  storeEntries   = $ourOem
  preDeviceState = ($preDevices | Select-Object InstanceId,Status | ForEach-Object { "$($_.InstanceId)/$($_.Status)" })
  preSerialComm  = $preSerial
  readProbe      = $global:ReadProbe
  results        = $global:Checks
}
$jsonPath = Join-Path $OutDir 'smoke-result.json'
$summary | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $jsonPath -Encoding UTF8

Log ""
Log "================ SUMMARY ================"
Log (($global:Checks | Select-Object id, what, pass, seconds | Format-Table -AutoSize | Out-String).Trim())
Log ("VERDICT=" + $summary.verdict + "  passed=" + $summary.passed + "/" + $summary.checks + "  wallclock=" + $summary.totalSeconds + "s")
Log ("json=" + $jsonPath)
exit $failed.Count
