# p0-state.ps1 -- full DUT identity + quiet-state capture, runs as SYSTEM in session 0.
# Emits a JSON blob to C:\ProgramData\hermes-smoke\<TAG>.json and a flat KEY: value stream on stdout.
param([string]$Tag = 'p0-state', [switch]$NoJson, [switch]$ApplyQuiet)
$ErrorActionPreference = 'Continue'
$out = [ordered]@{}
function P($k,$v){ $script:out[$k] = $v; Write-Output ("{0}: {1}" -f $k, ($v | ConvertTo-Json -Compress -Depth 5)) }

$os = Get-CimInstance Win32_OperatingSystem
$cs = Get-CimInstance Win32_ComputerSystem
$csp = Get-CimInstance Win32_ComputerSystemProduct
$bios = Get-CimInstance Win32_BIOS
$ubr = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
$disp = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').DisplayVersion

P 'collectedAt'      (Get-Date).ToString('o')
P 'computerName'     $env:COMPUTERNAME
P 'userName'         "$env:USERDOMAIN\$env:USERNAME"
P 'domain'           $cs.Domain
P 'partOfDomain'     $cs.PartOfDomain
P 'osCaption'        $os.Caption
P 'osVersion'        $os.Version
P 'osBuild'          $os.BuildNumber
P 'osUBR'            $ubr
P 'osDisplayVersion' $disp
P 'osArch'           $os.OSArchitecture
P 'vmUuid'           $csp.UUID
P 'manufacturer'     $cs.Manufacturer
P 'model'            $cs.Model
P 'biosVersion'      ($bios.SMBIOSBIOSVersion)
P 'vcpu'             $cs.NumberOfLogicalProcessors
P 'ramTotalMB'       ([math]::Round($cs.TotalPhysicalMemory/1MB))
P 'lastBootUpTime'   ($os.LastBootUpTime).ToString('o')
$p4 = Get-Process -Id 4 -ErrorAction SilentlyContinue
if ($p4) { P 'bootFromSystemProcess' $p4.StartTime.ToString('o') }

P 'ipv4'  ((Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' } | Select-Object -ExpandProperty IPAddress) -join ',')
P 'mac'   ((Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Select-Object -ExpandProperty MacAddress) -join ',')

# --- driver / device identity -------------------------------------------------
$dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
if ($dev) {
  P 'deviceInstance' $dev.InstanceId
  P 'deviceStatus'   $dev.Status
  P 'deviceProblem'  ($dev.Problem -as [string])
  P 'deviceFriendlyName' $dev.FriendlyName
  P 'deviceClass'    $dev.Class
} else { P 'deviceInstance' 'MISSING' }

$enum = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Enum\ROOT\PORTS\0000' -ErrorAction SilentlyContinue
P 'devnodeDriver'        $enum.Driver
P 'devnodeDriverVersion' $enum.DriverVersion
P 'devnodeInfPath'       $enum.InfPath
if ($dev) {
  foreach ($k in 'DEVPKEY_Device_DriverVersion','DEVPKEY_Device_DriverInfPath','DEVPKEY_Device_DriverDate','DEVPKEY_Device_DriverProvider','DEVPKEY_Device_HardwareIds') {
    try { P ("devprop_" + ($k -replace 'DEVPKEY_Device_','')) ((Get-PnpDeviceProperty -InstanceId $dev.InstanceId -KeyName $k -ErrorAction Stop).Data -join ';') } catch { P ("devprop_" + ($k -replace 'DEVPKEY_Device_','')) 'ERR' }
  }
}
if ($enum.Driver) {
  $dk = Get-ItemProperty ("HKLM:\SYSTEM\CurrentControlSet\Control\Class\" + $enum.Driver) -ErrorAction SilentlyContinue
  P 'installedInf'         $dk.InfPath
  P 'installedDriverVer'   $dk.DriverVersion
  P 'installedProvider'    $dk.ProviderName
  P 'installedMatchingDeviceId' $dk.MatchingDeviceId
}
P 'serialcomm' ((Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue).PSObject.Properties | Where-Object { $_.Name -ne 'PSPath' -and $_.Name -ne 'PSParentPath' -and $_.Name -ne 'PSChildName' -and $_.Name -ne 'PSDrive' -and $_.Name -ne 'PSProvider' } | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ';'

# --- WUDFHost hosting htsvsp.dll ---------------------------------------------
$hosts = @()
foreach ($proc in Get-Process WUDFHost -ErrorAction SilentlyContinue) {
  try {
    $m = $proc.Modules | Where-Object { $_.ModuleName -ieq 'htsvsp.dll' }
    if ($m) {
      $hosts += [ordered]@{
        pid         = $proc.Id
        modulePath  = $m.FileName
        fileVersion = $m.FileVersionInfo.FileVersion
        productVer  = $m.FileVersionInfo.ProductVersion
        sha256      = (Get-FileHash -LiteralPath $m.FileName -Algorithm SHA256).Hash
        started     = $proc.StartTime.ToString('o')
        cpuSec      = [math]::Round($proc.CPU, 3)
      }
    }
  } catch { }
}
P 'wudfHostsWithHtsvsp' $hosts
P 'wudfhostCount' (@(Get-Process WUDFHost -ErrorAction SilentlyContinue).Count)

# --- driver store copies of htsvsp -------------------------------------------
$store = @()
foreach ($d in Get-ChildItem 'C:\Windows\System32\DriverStore\FileRepository' -Directory -Filter 'htsvsp.inf_*' -ErrorAction SilentlyContinue) {
  $dll = Join-Path $d.FullName 'HtsVsp.dll'
  $inf = Join-Path $d.FullName 'htsvsp.inf'
  $ver = ''
  if (Test-Path $inf) { $ver = (Select-String -LiteralPath $inf -Pattern 'DriverVer' | Select-Object -First 1).Line.Trim() }
  $store += [ordered]@{ dir=$d.Name; dllSha256 = if (Test-Path $dll) { (Get-FileHash -LiteralPath $dll -Algorithm SHA256).Hash } else { 'MISSING' }; infDriverVer = $ver }
}
P 'driverStoreHtsvsp' $store

# --- pending reboot ----------------------------------------------------------
$pfr = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager' -Name PendingFileRenameOperations -ErrorAction SilentlyContinue).PendingFileRenameOperations
P 'pendingFileRenameOperations' (@($pfr) | Where-Object { $_ } | Measure-Object).Count
P 'pendingFileRenameSample' (@($pfr) | Where-Object { $_ } | Select-Object -First 4)
P 'cbsRebootPending' (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending')
P 'wuRebootRequired' (Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired')

# --- quiet state (R-24) ------------------------------------------------------
$po = & powercfg.exe /getactivescheme
P 'powerPlan' ($po -join ' ').Trim()
foreach ($s in 'wuauserv','BITS','TrustedInstaller','DoSvc','WinDefend','WSearch','SysMain') {
  $svc = Get-Service -Name $s -ErrorAction SilentlyContinue
  if ($svc) { P ("svc_" + $s) ("{0}/{1}" -f $svc.Status, $svc.StartType) }
}
try { $mp = Get-MpPreference; P 'defenderRealtimeDisabled' $mp.DisableRealtimeMonitoring; P 'defenderExclusions' (@($mp.ExclusionPath) -join ';') } catch { P 'defenderRealtimeDisabled' ('ERR: ' + $_) }
try { P 'defenderStatus' ((Get-MpComputerStatus | Select-Object RealTimeProtectionEnabled,AntivirusEnabled,BehaviorMonitorEnabled) | ConvertTo-Json -Compress) } catch { P 'defenderStatus' 'ERR' }

# --- running processes / load -------------------------------------------------
P 'processCount' (@(Get-Process).Count)
P 'uptimeMinutes' ([math]::Round(((Get-Date) - $os.LastBootUpTime).TotalMinutes,1))

# --- R-24 quiet state: change AND record -------------------------------------
if ($ApplyQuiet) {
  P 'powercfgList' ((& powercfg.exe /list) -join ' | ')
  $before = (& powercfg.exe /getactivescheme) -join ' '
  P 'powerPlanBefore' $before.Trim()
  # HIGH performance (SCHEME_MIN). A perf baseline on Balanced measures the plan, not the driver.
  $set = (& powercfg.exe /setactive SCHEME_MIN 2>&1) -join ' '
  P 'powercfgSetactiveResult' (($set.Trim()) + ' exit=' + $LASTEXITCODE)
  Start-Sleep -Seconds 2
  P 'powerPlanAfter' (((& powercfg.exe /getactivescheme) -join ' ').Trim())
  P 'activeOverlay' (((& powercfg.exe /getactiveschemeoverlay) -join ' ').Trim())
  # Windows Update / BITS / Delivery Optimization / TrustedInstaller: stop, and make them
  # not auto-start again during the measurement window
  foreach ($svcName in 'wuauserv','BITS','DoSvc','TrustedInstaller') {
    $s = Get-Service -Name $svcName -ErrorAction SilentlyContinue
    if (-not $s) { P ("quietService_" + $svcName) 'absent'; continue }
    $pre = "{0}/{1}" -f $s.Status, $s.StartType
    if ($s.StartType -eq 'Automatic') { try { Set-Service -Name $svcName -StartupType Manual -ErrorAction Stop } catch {} }
    if ($s.Status -eq 'Running') { try { Stop-Service -Name $svcName -Force -ErrorAction Stop } catch { } }
    Start-Sleep -Milliseconds 500
    $s2 = Get-Service -Name $svcName -ErrorAction SilentlyContinue
    P ("quietService_" + $svcName) ("before=$pre after=" + ("{0}/{1}" -f $s2.Status, $s2.StartType))
  }
  # Windows Update must not be mid-install either
  P 'wuLastInstallSuccess' ((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\Results\Install' -ErrorAction SilentlyContinue).LastSuccessTime)
  P 'defenderRealtimeAfterQuiet' ((Get-MpComputerStatus | Select-Object RealTimeProtectionEnabled,BehaviorMonitorEnabled) | ConvertTo-Json -Compress)
  P 'processCountAfterQuiet' (@(Get-Process).Count)
  P 'idleLoadAfterQuiet' ((Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -ErrorAction SilentlyContinue | Where-Object { $_.Name -eq '_Total' } | Select-Object -ExpandProperty PercentProcessorTime))
}

if (-not $NoJson) {
  $json = $out | ConvertTo-Json -Depth 6
  Set-Content -LiteralPath ("C:\ProgramData\hermes-smoke\$Tag.json") -Value $json -Encoding UTF8
  Write-Output ("WROTE: C:\ProgramData\hermes-smoke\$Tag.json")
}
