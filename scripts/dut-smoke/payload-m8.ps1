<#
    M8 DUT payload (PLAN.md section 3, M8 - parity sign-off and retirement of the C++
    driver).

    Staged into C:\ProgramData\hermes-lc\m8\ by scripts/dut-smoke/stage-m8.sh and started
    as NT AUTHORITY\SYSTEM by scripts/dut-smoke/run-lc.sh.

    Two definition-of-done items are measured here, in one boot, on one clean install:

      * **DoD 1** - **M8-CLEAN** the guest starts from no htsvsp package and no htsvsp
        devnode at all (the purge is a gate: if a package survives it the install is not
        clean and the run fails); **M8-PROBE1 / M8-PROBE2 / M8-DETERMINISM** the 44-record
        matrix twice from the Rust driver alone (the per-case diff runs on the host with
        scripts/parity/compare_run.py); **M8-HOSTLOAD** the module answering requests is the
        DLL that was staged, by sha256 - exactly one mapping, named by pid and version.
      * **DoD 2** - **M8-KD** a WinDbg session (kd.exe, the WinDbg engine) over a Xen/XCP-ng
        pty works end to end: the guest's virtual COM port is configured as a TCP client of
        the hypervisor's serial pty (`xe vm-param-get ... platform:hvm_serial=tcp::<port>,
        server,nodelay,nowait`), and kd attaches to that COM port as a kernel debugger and
        receives the target's kernel version. **M8-KD-REACH** separates "the pty is not
        reachable" from "the target is not configured for serial kernel debugging".
      * **M8-CLEANUP** - uninstall leaves no devnode and no store package behind. Nothing
        is restored afterwards: the C++ package is retired, so "as it found it" is now
        "nothing installed".

    Traps this payload inherits from the M3-M7 runs: the packages carry the same DriverVer
    for the same hardware id, so a surviving package makes `pnputil /add-driver /install`
    answer "up-to-date on device" and bind nothing; and a stale WUDFHost keeps the previous
    build's DLL mapped, so hosts are killed before install and before the identity check.
    A second trap this payload owns: `Get-Process ... | ForEach-Object { $p.Modules }` also
    emits diagnostic strings, so the mapping collector below returns objects only - a hash
    read back through the pipeline cannot be mistaken for a mapping.
#>
param(
    # The hypervisor that holds the target VM and its serial pty, and the pty's TCP port
    # (`xe vm-param-get uuid=<vm> param-name=platform param-key=hvm_serial`).
    [string]$PtyHost = '192.168.1.4',
    [int]$PtyPort = 7002,
    [int]$Baud = 115200,
    # How long kd may sit on the COM port before the session is declared dead.
    [int]$KdTimeoutSec = 120
)
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m8'
$rust = Join-Path $base 'rust'
$devcon = Join-Path $base 'devcon.exe'
$probe = Join-Path $base 'htsvsp-probe.exe'
$vsp = Join-Path $rust 'vspControl.exe'
$instance = 'ROOT\PORTS\0000'
$hwid = 'UMDF\HtsVsp'
$commKey = 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM'

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function Find-HtsvspPackage {
    $text = & pnputil.exe /enum-drivers 2>&1 | Out-String
    foreach ($block in ($text -split "`r?`n`r?`n")) {
        if ($block -match 'htsvsp\.inf') {
            $published = [regex]::Match($block, '(?im)^\s*Published Name:\s*(\S+)').Groups[1].Value
            $version = [regex]::Match($block, '(?im)^\s*Driver Version:\s*(.+?)\s*$').Groups[1].Value
            if ($published) { [pscustomobject]@{ Published = $published; Version = $version } }
        }
    }
}

function CommValues {
    if (-not (Test-Path $commKey)) { return @() }
    @((Get-ItemProperty $commKey).PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' })
}

function Get-LoadedModuleMappings {
    # Objects only - no Write-Output inside this function, or the caller's array would mix
    # diagnostics with mappings and any hash would compare true against it.
    foreach ($p in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
        $mods = $null
        try { $mods = @($p.Modules) } catch { continue }   # other session / access denied
        foreach ($m in $mods) {
            if ($m.ModuleName -match '(?i)^htsvsp\.dll$') {
                [pscustomobject]@{
                    Pid     = $p.Id
                    Path    = $m.FileName
                    Version = $m.FileVersionInfo.FileVersion
                    Sha256  = (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower()
                }
            }
        }
    }
}

function Dump-Report([string]$tag) {
    Write-Output ('--- vspControl --report (' + $tag + ') ---')
    Write-Output ((& $vsp '--report' 2>&1 | Out-String).Trim())
}

Step 'environment'
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('time=' + (Get-Date -Format o))
Write-Output ('host=' + $env:COMPUTERNAME + ' identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
Write-Output ('os=' + $os.Caption + ' build=' + $os.BuildNumber)
Write-Output ('target pty=' + $PtyHost + ':' + $PtyPort + ' baud=' + $Baud + ' kd timeout=' + $KdTimeoutSec + 's')

Step 'inputs under test'
foreach ($dir in @($rust, $base)) {
    Get-ChildItem $dir -File | Sort-Object Name | ForEach-Object {
        Write-Output ('{0,-24} {1,9} bytes  sha256={2}' -f $_.Name, $_.Length, (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())
    }
}
$stagedSha = (Get-FileHash (Join-Path $rust 'htsvsp.dll') -Algorithm SHA256).Hash.ToLower()
Write-Output ('staged rust dll sha256=' + $stagedSha)
Select-String -Path (Join-Path $rust 'htsvsp.inf') -Pattern '^\s*DriverVer' | ForEach-Object { Write-Output ('staged inf ' + $_.Line.Trim()) }
Write-Output ('C++ package staged alongside: ' + (Test-Path (Join-Path $base 'cpp')))
$kdExe = Join-Path (Join-Path $base 'kd') 'kd.exe'
if (Test-Path $kdExe) {
    $kdVer = (Get-Item $kdExe).VersionInfo
    Write-Output ('kd.exe ' + $kdVer.FileVersion + ' sha256=' + (Get-FileHash $kdExe -Algorithm SHA256).Hash.ToLower())
} else {
    Write-Output ('kd.exe MISSING at ' + $kdExe + ': the WinDbg half cannot be measured')
}

Step 'pre-state (what the purge has to remove)'
$preDevices = & pnputil.exe /enum-devices /class Ports 2>&1 | Out-String
$preText = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $preText
$prePackages = @(Find-HtsvspPackage)
Write-Output ('store packages before: ' + (($prePackages | ForEach-Object { $_.Published + ' (' + $_.Version + ')' }) -join '; '))
Write-Output ('SERIALCOMM values before: ' + ((CommValues | ForEach-Object { $_.Name + '=' + $_.Value }) -join '; '))

Step 'purge: devnode, every htsvsp store package, stale WUDFHost'
& pnputil.exe /remove-device $instance 2>&1 | Write-Output
Write-Output ('pnputil /remove-device exit=' + $LASTEXITCODE)
Start-Sleep -Seconds 2
foreach ($pkg in $prePackages) {
    Write-Output ('deleting store package ' + $pkg.Published + ' (' + $pkg.Version + ')')
    & pnputil.exe /delete-driver $pkg.Published /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver exit=' + $LASTEXITCODE)
}
Start-Sleep -Seconds 2
foreach ($stale in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
    try {
        $stale | Stop-Process -Force -ErrorAction Stop
        Write-Output ('stopped stale WUDFHost pid ' + $stale.Id)
    } catch {
        Write-Output ('could not stop WUDFHost pid ' + $stale.Id + ': ' + $_.Exception.Message)
    }
}
Start-Sleep -Seconds 3

Step 'clean-state gate (M8 DoD 1: a clean install, not an upgrade)'
$leftPackages = @(Find-HtsvspPackage)
$leftText = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
$devnodeGone = $leftText -match '(?i)No devices|not found|cannot find'
$clean = ($leftPackages.Count -eq 0) -and ($devnodeGone -or ($leftText -notmatch '(?i)Status:'))
Write-Output ('remaining store packages: ' + $leftPackages.Count)
Write-Output ('devnode gone: ' + $devnodeGone)
Write-Output ('M8-CLEAN ' + $(if ($clean) { 'PASS' } else { 'FAIL' }) + ' packages=' + $leftPackages.Count + ' devnode_gone=' + $devnodeGone)
if (-not $clean) {
    Write-Output 'M8-VERDICT=ABORT the guest is not clean; an install now would be an upgrade'
    exit 7
}

Step 'trust WDRLocalTestCert'
foreach ($store in @('Root', 'TrustedPublisher')) {
    $cer = Join-Path $rust 'WDRLocalTestCert.cer'
    if (Test-Path $cer) {
        try {
            Import-Certificate -FilePath $cer -CertStoreLocation ('Cert:\LocalMachine\' + $store) | Out-Null
            Write-Output ('imported into LocalMachine\' + $store)
        } catch {
            Write-Output ('import into ' + $store + ' failed: ' + $_.Exception.Message)
        }
    }
}

Step 'install the rust package (the only driver package on this guest)'
$rustInf = Join-Path $rust 'htsvsp.inf'
$addOut = & $devcon install $rustInf $hwid 2>&1 | Out-String
$addRc = $LASTEXITCODE
Write-Output $addOut
Write-Output ('devcon install exit=' + $addRc)
$published = [regex]::Match($addOut, '(?im)(oem\d+\.inf)').Groups[1].Value
if (-not $published) { $published = (@(Find-HtsvspPackage) | Select-Object -First 1).Published }
Write-Output ('published name: ' + $published)
Write-Output ('M8-INSTALL ' + $(if ($addRc -eq 0) { 'PASS' } else { 'FAIL' }) + ' devcon exit=' + $addRc)

Step 'verify: Started, and the module that answers is the staged DLL'
Start-Sleep -Seconds 3
$after = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $after
$started = $after -match '(?i)Status:\s*Started'
Write-Output ('M8-STARTED ' + $(if ($started) { 'PASS' } else { 'FAIL' }) + ' status Started=' + $started)
$maps = @(Get-LoadedModuleMappings)
foreach ($m in $maps) {
    Write-Output ('  mapping: WUDFHost pid=' + $m.Pid + ' version=' + $m.Version + ' sha256=' + $m.Sha256 + ' file=' + $m.Path)
}
$loadedShas = @($maps | ForEach-Object { $_.Sha256 })
# Exactly one mapping, and its hash is the staged DLL's: a stale host still mapping the
# previous build, or two hosts answering, is not "the staged DLL is loaded".
$isRust = ($maps.Count -eq 1) -and ($maps[0].Sha256 -eq $stagedSha)
Write-Output ('M8-HOSTLOAD ' + $(if ($isRust) { 'PASS' } else { 'FAIL' }) +
    ' mappings=' + $maps.Count +
    ' loaded_version=' + $(if ($maps.Count -ge 1) { $maps[0].Version } else { 'none' }) +
    ' staged=' + $stagedSha +
    ' loaded=' + $(if ($maps.Count -ge 1) { ($loadedShas -join ',') } else { 'none' }))

Step 'parity matrix, run 1 (44 records against the committed fixture)'
$port = (CommValues | Select-Object -First 1)
if (-not $port) {
    Write-Output 'M8-PROBE1 FAIL SERIALCOMM has no entry: the port has no COM name'
    exit 5
}
Write-Output ('probe port=' + $port.Value + ' (value name ' + $port.Name + ')')
$run1 = Join-Path $base 'm8-ioctl.run1.json'
$meta1 = Join-Path $base 'm8-ioctl.run1.meta.json'
& $probe --port $port.Value --out $run1 --meta-out $meta1
$exit1 = $LASTEXITCODE
Write-Output ('probe exit=' + $exit1)
Write-Output ('probe transcript sha256=' + (Get-FileHash $run1 -Algorithm SHA256).Hash.ToLower())
Write-Output ('M8-PROBE1 ' + $(if ($exit1 -eq 0) { 'PASS' } else { 'FAIL' }) + ' exit=' + $exit1)

Step 'parity matrix, run 2 (determinism)'
$run2 = Join-Path $base 'm8-ioctl.run2.json'
$meta2 = Join-Path $base 'm8-ioctl.run2.meta.json'
& $probe --port $port.Value --out $run2 --meta-out $meta2
$exit2 = $LASTEXITCODE
$h1 = (Get-FileHash $run1 -Algorithm SHA256).Hash
$h2 = (Get-FileHash $run2 -Algorithm SHA256).Hash
Write-Output ('probe exit=' + $exit2)
Write-Output ('run1=' + $h1)
Write-Output ('run2=' + $h2)
Write-Output ('M8-PROBE2 ' + $(if ($exit2 -eq 0) { 'PASS' } else { 'FAIL' }) + ' exit=' + $exit2)
Write-Output ('M8-DETERMINISM ' + $(if ($h1 -eq $h2) { 'PASS' } else { 'FAIL' }) + ' byte-identical=' + ($h1 -eq $h2))

Step 'transcript head (the host diffs the whole file against the fixture)'
Get-Content $run1 -TotalCount 6 | ForEach-Object { Write-Output $_ }

Step 'DoD 2 - reach the Xen pty from this guest'
$reach = $false
try {
    $reach = Test-NetConnection -ComputerName $PtyHost -Port $PtyPort -InformationLevel Quiet -WarningAction SilentlyContinue
} catch {
    Write-Output ('reachability probe threw: ' + $_.Exception.Message)
}
Write-Output ('M8-KD-REACH ' + $(if ($reach) { 'PASS' } else { 'FAIL' }) + ' tcp=' + $PtyHost + ':' + $PtyPort + ' reachable=' + $reach)

Step 'DoD 2 - point the virtual COM port at the pty (client mode)'
$comNumber = [int]($port.Value -replace '(?i)^COM', '')
Write-Output ('configuring htsvsp at ' + $port.Value + ' as client of ' + $PtyHost + ':' + $PtyPort)
$cfgOut = & $vsp '--client' '--port' $PtyPort '--ipaddress' $PtyHost '--selectPort' $comNumber 2>&1 | Out-String
$cfgRc = $LASTEXITCODE
Write-Output $cfgOut.Trim()
Write-Output ('vspControl configure exit=' + $cfgRc)
Start-Sleep -Seconds 3
Dump-Report 'after configure, before kd'

Step 'DoD 2 - WinDbg (kd.exe) on that COM port'
$kdLog = Join-Path $base 'm8-kd.log'
$kdStd = Join-Path $base 'm8-kd.stdout.log'
$kdErr = Join-Path $base 'm8-kd.stderr.log'
$symPath = Join-Path $base 'sym'
Remove-Item $kdLog, $kdStd, $kdErr -ErrorAction SilentlyContinue
# One argument line, quoted where it needs to be: Start-Process does not quote an
# -ArgumentList array, and an unquoted `-c vertarget; ...` makes kd print usage and exit.
$kdArgLine = '-k com:port=' + $port.Value + ',baud=' + [string]$Baud +
    ' -y "' + $symPath + '" -logo "' + $kdLog + '"' +
    ' -c "vertarget; .echo M8-KD-SESSION; q"'
Write-Output ('kd ' + $kdArgLine)
$kdDone = $false
$kdExit = $null
if (Test-Path $kdExe) {
    $kp = Start-Process -FilePath $kdExe -ArgumentList $kdArgLine -WorkingDirectory (Join-Path $base 'kd') `
        -RedirectStandardOutput $kdStd -RedirectStandardError $kdErr -PassThru -NoNewWindow
    if (-not $kp.WaitForExit($KdTimeoutSec * 1000)) {
        Write-Output ('kd did not exit within ' + $KdTimeoutSec + 's: stopping it (no target answered)')
        try { Stop-Process -Id $kp.Id -Force -ErrorAction Stop } catch { Write-Output ('stop failed: ' + $_.Exception.Message) }
        Start-Sleep -Seconds 2
    } else {
        $kdDone = $true
        $kdExit = $kp.ExitCode
        Write-Output ('kd exit=' + $kdExit)
    }
}
foreach ($f in @($kdStd, $kdLog, $kdErr)) {
    if (Test-Path $f) {
        Write-Output ('--- ' + (Split-Path $f -Leaf) + ' ---')
        Get-Content $f | ForEach-Object { Write-Output $_ }
    }
}
$kdText = ''
foreach ($f in @($kdStd, $kdLog)) { if (Test-Path $f) { $kdText += (Get-Content $f -Raw) } }
$kdConnected = $kdText -match '(?i)Kernel Debugger connection established'
$kdTargetLine = [regex]::Match($kdText, '(?im)^Connected to .+$').Value
$sessionEcho = $kdText -match 'M8-KD-SESSION'
Write-Output ('M8-KD ' + $(if ($kdConnected) { 'PASS' } else { 'FAIL' }) + ' connection_established=' + $kdConnected +
    ' commands_ran=' + $sessionEcho + ' kd_exited=' + $kdDone)
if ($kdTargetLine) { Write-Output ('M8-KD-TARGET ' + $kdTargetLine.Trim()) }
if (-not $kdConnected) { Write-Output ('M8-KD-DIAG no debugger connection: the pty answered nothing, or the target is not configured for serial kernel debugging (bcdedit /debug on, /dbgsettings serial debugport:1 baudrate=' + $Baud + ')') }
Start-Sleep -Seconds 2
$kdReport = (& $vsp '--report' 2>&1 | Out-String)
Write-Output '--- vspControl --report (after kd) ---'
Write-Output $kdReport.Trim()
function Report-Value([string]$text, [string]$label) {
    $m = [regex]::Match($text, '(?im)^' + $label + ':\s*(\d+)')
    if ($m.Success) { return [int64]$m.Groups[1].Value }
    return [int64]0
}
$bytesWritten = Report-Value $kdReport 'bytes written'
$bytesRead = Report-Value $kdReport 'bytes read'
$transport = Report-Value $kdReport 'transport state'
Write-Output ('M8-KD-BYTES transport_state=' + $transport + ' bytes_written=' + $bytesWritten + ' bytes_read=' + $bytesRead)

Step 'uninstall, and prove nothing is left (the C++ package is retired)'
if ($published) {
    & $devcon remove $hwid 2>&1 | Write-Output
    & pnputil.exe /delete-driver $published /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver exit=' + $LASTEXITCODE)
} else {
    Write-Output 'no published name found for the rust package'
}
Start-Sleep -Seconds 3
$endPackages = @(Find-HtsvspPackage)
$endText = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
$endDevnodeGone = $endText -match '(?i)No devices|not found|cannot find'
$cleanup = ($endPackages.Count -eq 0) -and ($endDevnodeGone -or ($endText -notmatch '(?i)Status:'))
Write-Output ('M8-CLEANUP ' + $(if ($cleanup) { 'PASS' } else { 'FAIL' }) + ' packages=' + $endPackages.Count + ' devnode_gone=' + $endDevnodeGone)
Write-Output ('SERIALCOMM values after: ' + ((CommValues | ForEach-Object { $_.Name + '=' + $_.Value }) -join '; '))
Write-Output ('WUDFHost after: ' + ((@(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue) | ForEach-Object { $_.Id }) -join ','))

Step 'verdict'
$dod1 = $clean -and ($addRc -eq 0) -and $started -and $isRust -and ($exit1 -eq 0) -and ($exit2 -eq 0) -and ($h1 -eq $h2)
$dod2 = $reach -and ($cfgRc -eq 0) -and $kdConnected -and ($bytesWritten -gt 0)
Write-Output ('M8-DOD1 ' + $(if ($dod1) { 'PASS' } else { 'FAIL' }) + ' (clean install, staged module loaded, 44-record matrix byte-identical)')
Write-Output ('M8-DOD2 ' + $(if ($dod2) { 'PASS' } else { 'FAIL' }) + ' (kd.exe over the Xen pty: reach=' + $reach + ' configure=' + ($cfgRc -eq 0) + ' connection=' + $kdConnected + ' bytes_written=' + $bytesWritten + ')')
$ok = $dod1 -and $dod2 -and $cleanup
if ($ok) { Write-Output 'VERDICT=PASS' } else { Write-Output 'VERDICT=FAIL' }
Step 'done'
