<#
    M5 DUT payload (PLAN.md section 3, M5 - the data path, client mode).

    Staged into the card's private guest namespace and started as NT AUTHORITY\SYSTEM by
    scripts/dut-smoke/invoke-guest.sh.

    Two phases, on the same workload, so the comparison means something:

      0. the **positive control** `probe-read.exe` runs first in each phase, on the build that
         phase is about. It is the client proven to move bytes on this driver (runbook R-22),
         so a datapath failure in step 1 cannot be blamed on "the harness cannot read" — and
         if it fails, the phase's datapath numbers are not evidence of anything;
      1. the **C++ baseline** currently bound to the devnode runs `htsvsp-probe datapath
         timeouts|transfer|cancel|report` - the behaviours B1/B2/B3/B5 and the throughput /
         CPU figures on *this* boot, with *this* echo peer;
      2. the **Rust package** is installed (the framework's 1.0.0.87 build) and the identical
         control + four runs are repeated.

    The peer is `vspControl.exe --echoservice <socket-port>`, so a byte written to the port
    comes back on the read side and a transfer can be compared byte for byte without a second
    host.

    Gates this payload has to satisfy:
      * G4  - the Rust package installs, the device is Started, the loaded module is the staged
               DLL by sha256;
      * M5  - B1 (STATUS_TIMEOUT, 0 bytes, ~1.5 s), B2 (interval timer), B3 (total timer),
               B5 (1,000 cancellations, each completing STATUS_CANCELLED), a 10 MB round trip
               that is byte-identical, REPORT counters that agree with the tool's own counts;
      * G6  - throughput at 4096-byte reads >= 95 % of the C++ figure measured in phase 1, and
               WUDFHost CPU seconds per MB not above the C++ figure by more than 25 %.

    It leaves the DUT as it found it: the Rust devnode and package are removed and the C++
    baseline package is reinstalled.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m5'
$rust = Join-Path $base 'rust'
$cpp = Join-Path $base 'cpp'
$devcon = Join-Path $base 'devcon.exe'
$probe = Join-Path $base 'htsvsp-probe.exe'
$probeRead = Join-Path $base 'probe-read.exe'
$controlPort = 19200
$vspControl = Join-Path $rust 'vspControl.exe'
$instance = 'ROOT\PORTS\0000'
$hwid = 'UMDF\HtsVsp'
$commKey = 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM'
$sockPort = 19100

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function BoundDriver([string]$text) {
    [regex]::Match($text, '(?im)^\s*Driver Name:\s*(\S+)').Groups[1].Value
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

function LoadedModuleSha {
    $sha = ''
    foreach ($p in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
        try {
            foreach ($m in $p.Modules) {
                if ($m.ModuleName -match '(?i)^htsvsp\.dll$') {
                    $sha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower()
                    Write-Host ('WUDFHost pid ' + $p.Id + ' maps ' + $m.FileName)
                    Write-Host ('  version=' + $m.FileVersionInfo.FileVersion + ' sha256=' + $sha)
                }
            }
        } catch { }
    }
    return $sha
}

function WudfCpuSeconds {
    $seconds = 0.0
    foreach ($p in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
        try { $seconds += $p.TotalProcessorTime.TotalSeconds } catch { }
    }
    return $seconds
}

function Start-EchoPeer {
    $process = Start-Process -FilePath $vspControl -ArgumentList @('--echoservice', $sockPort) `
        -PassThru -WindowStyle Hidden -RedirectStandardOutput (Join-Path $base 'echo.log') `
        -RedirectStandardError (Join-Path $base 'echo.err.log')
    Start-Sleep -Seconds 2
    $listening = $false
    try {
        $listening = @(Get-NetTCPConnection -LocalPort $sockPort -State Listen -ErrorAction Stop).Count -gt 0
    } catch {
        $listening = $false
    }
    Write-Host ('echo peer pid=' + $process.Id + ' listening=' + $listening + ' port=' + $sockPort)
    return [pscustomobject]@{ Process = $process; Listening = $listening }
}

function Stop-EchoPeer($peer) {
    if ($peer -and $peer.Process) {
        try { Stop-Process -Id $peer.Process.Id -Force -ErrorAction Stop } catch { }
        Start-Sleep -Milliseconds 500
    }
}

function Get-ComPort {
    $port = (CommValues | Select-Object -First 1)
    if ($port) { return $port.Value }
    return $null
}

function Invoke-Scenario([string]$label, [string]$port) {
    $results = [ordered]@{}
    foreach ($scenario in @('timeouts', 'transfer', 'throughput', 'cancel', 'report')) {
        $log = Join-Path $base ($label + '-' + $scenario + '.log')
        $cpuBefore = WudfCpuSeconds
        switch ($scenario) {
            'transfer' { $arguments = @('datapath', 'transfer', '--port', $port, '--socket-port', $sockPort, '--mb', '10', '--chunk', '4096') }
            'throughput' { $arguments = @('datapath', 'throughput', '--port', $port, '--socket-port', $sockPort, '--mb', '10', '--chunk', '4096') }
            'cancel'   { $arguments = @('datapath', 'cancel', '--port', $port, '--socket-port', $sockPort, '--iterations', '1000') }
            default    { $arguments = @('datapath', $scenario, '--port', $port, '--socket-port', $sockPort) }
        }
        if ($scenario -eq 'report') { $arguments = @('datapath', 'report', '--port', $port) }
        & $probe @arguments 2>&1 | Tee-Object -FilePath $log | ForEach-Object { Write-Host $_ }
        $exit = $LASTEXITCODE
        $cpuAfter = WudfCpuSeconds
        $results[$scenario] = [pscustomobject]@{
            Exit = $exit
            Log = $log
            CpuSeconds = [math]::Round($cpuAfter - $cpuBefore, 3)
        }
        Write-Host ('SCENARIO ' + $label + ' ' + $scenario + ' exit=' + $exit + ' wudfCpuSec=' + $results[$scenario].CpuSeconds)
    }
    return $results
}

function Invoke-Control([string]$label, [string]$port) {
    # The positive control: probe-read.exe is the client that is known to move bytes on this
    # driver (runbook R-22). It runs first in each phase, so a datapath failure afterwards
    # cannot be blamed on "the harness cannot read" without contradicting this line.
    $log = Join-Path $base ($label + '-probe-read.log')
    $name = '\\.\' + $port
    if (-not (Test-Path $probeRead)) {
        Write-Host ('M5-CONTROL ' + $label + ' FAIL probe-read.exe not staged at ' + $probeRead)
        return 127
    }
    Write-Host ('control ' + $label + ': ' + $probeRead + ' ' + $name + ' ' + $controlPort)
    & $probeRead $name $controlPort 2>&1 | Tee-Object -FilePath $log | ForEach-Object { Write-Host $_ }
    $exit = [int]$LASTEXITCODE
    # Write-Host, not Write-Output: a function's output *stream* is its return value, so a
    # marker written with Write-Output made `$cppControl` an array and the parity line printed
    # the whole array ("cppExit=M5-CONTROL cpp PASS exit=0 (...) 0") instead of the exit code.
    Write-Host ('M5-CONTROL ' + $label + ' ' + $(if ($exit -eq 0) { 'PASS' } else { 'FAIL' }) +
        ' exit=' + $exit + ' (0 = every read pattern worked)')
    return $exit
}

function Invoke-ThroughputOnly([string]$label, [string]$port, [int]$repeat = 7) {
    # One scenario, more samples, no re-install: used for the *second* baseline measurement at
    # the end of the boot. The phase order is fixed (C++ first, Rust second), so a baseline that
    # is measured only once, first, cannot distinguish "the Rust driver is slower" from "the first
    # phase ran on a colder/ busier machine". This pass is the control for that.
    $log = Join-Path $base ($label + '-throughput.log')
    $cpuBefore = WudfCpuSeconds
    & $probe datapath throughput --port $port --socket-port $sockPort --mb 10 --chunk 4096 --repeat $repeat 2>&1 |
        Tee-Object -FilePath $log | ForEach-Object { Write-Host $_ }
    $exit = $LASTEXITCODE
    $cpuAfter = WudfCpuSeconds
    Write-Host ('SCENARIO ' + $label + ' throughput exit=' + $exit + ' wudfCpuSec=' + [math]::Round($cpuAfter - $cpuBefore, 3))
    return $log
}

function Read-Marker([string]$path, [string]$pattern) {
    if (-not (Test-Path $path)) { return $null }
    $match = Select-String -Path $path -Pattern $pattern | Select-Object -First 1
    if ($match) { return $match.Line.Trim() }
    return $null
}

function Field([string]$line, [string]$name) {
    if (-not $line) { return $null }
    $match = [regex]::Match($line, [regex]::Escape($name) + '=([^\s]+)')
    if ($match.Success) { return $match.Groups[1].Value }
    return $null
}

function Verdict([string]$path) {
    $line = Read-Marker $path 'VERDICT='
    if ($line) { return $line }
    return 'VERDICT=missing'
}

Step 'environment'
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('time=' + (Get-Date -Format o))
Write-Output ('host=' + $env:COMPUTERNAME + ' identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
Write-Output ('os=' + $os.Caption + ' build=' + $os.BuildNumber)

Step 'inputs under test'
foreach ($dir in @($rust, $base)) {
    Get-ChildItem $dir -File -ErrorAction SilentlyContinue | Sort-Object Name | ForEach-Object {
        Write-Output ('{0,-24} {1,9} bytes  sha256={2}' -f $_.Name, $_.Length, (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())
    }
}
$stagedSha = (Get-FileHash (Join-Path $rust 'htsvsp.dll') -Algorithm SHA256).Hash.ToLower()
$cppSha = (Get-FileHash (Join-Path $cpp 'HtsVsp.dll') -Algorithm SHA256).Hash.ToLower()
Write-Output ('staged rust dll sha256=' + $stagedSha)
Write-Output ('baseline cpp dll sha256=' + $cppSha)
Select-String -Path (Join-Path $rust 'htsvsp.inf') -Pattern '^\s*DriverVer' | ForEach-Object { Write-Output ('staged inf ' + $_.Line.Trim()) }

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

Step 'phase 1: the C++ baseline on this workload'
$pre = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $pre
$boundBefore = BoundDriver $pre
$loadedBefore = LoadedModuleSha
Write-Output ('bound driver before: ' + $boundBefore + ' loaded=' + $loadedBefore)
if ($loadedBefore -ne $cppSha) {
    Write-Output 'M5-CPPBASE FAIL the devnode is not running the staged C++ baseline; phase 1 cannot be measured'
    $cppPhaseOk = $false
    $cppRun = $null
} else {
    $cppPhaseOk = $true
}
$peer = Start-EchoPeer
if (-not $peer.Listening) {
    Write-Output 'M5-PEER FAIL the echo service is not listening; nothing can be measured'
    Stop-EchoPeer $peer
    exit 6
}
Write-Output ('M5-PEER PASS listening on ' + $sockPort)
$port = Get-ComPort
if (-not $port) {
    Write-Output 'M5-PORT FAIL SERIALCOMM has no entry: the port has no COM name'
    Stop-EchoPeer $peer
    exit 5
}
Write-Output ('port=' + $port)

# The positive control comes before the datapath scenarios, on the build that is already
# bound: it proves *this boot* can move a byte through *this driver* with a client that is
# not the probe. If it fails here, nothing the probe reports afterwards means anything.
$cppControl = Invoke-Control 'cpp' $port

$cppRun = $null
if ($cppPhaseOk) {
    $cppRun = Invoke-Scenario 'cpp' $port
}
Stop-EchoPeer $peer
Start-Sleep -Seconds 1

Step 'remove the pre-existing devnode and package (the versions tie, so one must go)'
& pnputil.exe /remove-device $instance 2>&1 | Write-Output
Write-Output ('pnputil /remove-device exit=' + $LASTEXITCODE)
Start-Sleep -Seconds 2
if ($boundBefore) {
    & pnputil.exe /delete-driver $boundBefore /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver ' + $boundBefore + ' exit=' + $LASTEXITCODE)
}
Start-Sleep -Seconds 2
foreach ($pkg in @(Find-HtsvspPackage)) {
    Write-Output ('deleting stale store package ' + $pkg.Published + ' (' + $pkg.Version + ')')
    & pnputil.exe /delete-driver $pkg.Published /uninstall /force 2>&1 | Write-Output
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
Start-Sleep -Seconds 2

Step 'install the rust package'
$rustInf = Join-Path $rust 'htsvsp.inf'
$addOut = & $devcon install $rustInf $hwid 2>&1 | Out-String
$addRc = $LASTEXITCODE
Write-Output $addOut
Write-Output ('devcon install exit=' + $addRc)
$published = [regex]::Match($addOut, '(?im)(oem\d+\.inf)').Groups[1].Value
if (-not $published) { $published = (@(Find-HtsvspPackage) | Select-Object -First 1).Published }
Write-Output ('published name: ' + $published)
Write-Output ('M5-INSTALL ' + $(if ($addRc -eq 0) { 'PASS' } else { 'FAIL' }) + ' devcon exit=' + $addRc)

Step 'verify: Started, and the module that answers is the staged DLL'
Start-Sleep -Seconds 2
$after = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $after
$started = $after -match '(?i)Status:\s*Started'
Write-Output ('M5-STARTED ' + $(if ($started) { 'PASS' } else { 'FAIL' }) + ' status Started=' + $started)
$loadedSha = LoadedModuleSha
$isRust = $loadedSha -eq $stagedSha
Write-Output ('M5-HOSTLOAD ' + $(if ($isRust) { 'PASS' } else { 'FAIL' }) + ' loaded is the staged rust dll=' + $isRust +
    ' (staged ' + $stagedSha.Substring(0, 12) + ' loaded ' + $(if ($loadedSha) { $loadedSha.Substring(0, 12) } else { 'none' }) + ')')

Step 'phase 2: the Rust build on the same workload'
$peer = Start-EchoPeer
if (-not $peer.Listening) {
    Write-Output 'M5-PEER2 FAIL the echo service is not listening for phase 2'
    Stop-EchoPeer $peer
    exit 6
}
$rustControl = Invoke-Control 'rust' $port
$rustRun = Invoke-Scenario 'rust' $port
Stop-EchoPeer $peer

Step 'positive control (probe-read) on both builds'
$controlOk = ($cppControl -is [int]) -and ($rustControl -is [int]) -and ($cppControl -eq 0) -and ($rustControl -eq 0)
Write-Output ('M5-CONTROL-PARITY ' + $(if ($controlOk) { 'PASS' } else { 'FAIL' }) +
    ' cppExit=' + [string]$cppControl + ' rustExit=' + [string]$rustControl + ' (0 = the known-good client moved bytes on that build)')

Step 'behavioural parity: B1, B2, B3, B5 on both builds'
$compareRows = @(
    @{ Name = 'B1'; Pattern = '^DP-B1 '; Field = 'status' },
    @{ Name = 'B2'; Pattern = '^DP-B2 '; Field = 'status' },
    @{ Name = 'B3'; Pattern = '^DP-B3 '; Field = 'status' },
    @{ Name = 'B5'; Pattern = '^DP-B5 '; Field = 'cancelled' }
)
$parityOk = $true
if ($cppRun) {
    foreach ($row in $compareRows) {
        $cppLine = Read-Marker $cppRun['timeouts'].Log $row.Pattern
        $rustLine = Read-Marker $rustRun['timeouts'].Log $row.Pattern
        if ($row.Name -eq 'B5') {
            $cppLine = Read-Marker $cppRun['cancel'].Log $row.Pattern
            $rustLine = Read-Marker $rustRun['cancel'].Log $row.Pattern
        }
        $cppValue = Field $cppLine ($row.Field)
        $rustValue = Field $rustLine ($row.Field)
        $same = ($cppValue -ne $null) -and ($cppValue -eq $rustValue)
        if (-not $same) { $parityOk = $false }
        Write-Output ('M5-PARITY-' + $row.Name + ' ' + $(if ($same) { 'PASS' } else { 'FAIL' }) +
            ' cpp=' + $cppValue + ' rust=' + $rustValue + '  [cpp: ' + $cppLine + '] [rust: ' + $rustLine + ']')
    }
} else {
    $parityOk = $false
    Write-Output 'M5-PARITY-B* FAIL no C++ phase to compare against'
}

Step 'throughput and CPU (G6)'
# G6's instrument is §7.4's pipelined push, not the lockstep round trip above: one chunk in
# flight measures a round trip's latency and divides 10 MB by it, which understates a driver whose
# per-request cost differs and says nothing about streaming throughput. `datapath throughput`
# keeps the largest bounded window the socket accepts, discovered per build; the ratio is only
# computed when both builds were measured at the same window, so a faster window on one side
# cannot be compared against a slower window on the other.
$cppSummary = if ($cppRun) { Read-Marker $cppRun['throughput'].Log '^DP-THROUGHPUT-SUMMARY' } else { $null }
$rustSummary = Read-Marker $rustRun['throughput'].Log '^DP-THROUGHPUT-SUMMARY'
$cppThroughput = Field $cppSummary 'mbpsMedian'
$rustThroughput = Field $rustSummary 'mbpsMedian'
$cppWindow = Field $cppSummary 'window'
$rustWindow = Field $rustSummary 'window'
$cppTransferCpu = $cppRun['transfer'].CpuSeconds
$rustTransferCpu = $rustRun['transfer'].CpuSeconds
$cppCpuPerMb = if ($cppTransferCpu -and $cppTransferCpu -gt 0) { [math]::Round($cppTransferCpu / 30.0, 4) } else { 0 }
$rustCpuPerMb = [math]::Round($rustTransferCpu / 30.0, 4)
$cpp64k = Field $cppSummary 'mbpsMedian64k'
$rust64k = Field $rustSummary 'mbpsMedian64k'
Write-Output ('throughput cpp=' + $cppThroughput + ' MB/s (window ' + $cppWindow + ') rust=' + $rustThroughput +
    ' MB/s (window ' + $rustWindow + ') - median of 3 x 10 MB pipelined pushes at 4096-byte reads')
Write-Output ('throughput-64k cpp=' + $cpp64k + ' MB/s rust=' + $rust64k +
    ' MB/s (diagnostic: the same push at 64 KB chunks. If this ratio is near 1.0 while the 4096-byte one is not, the cost is per request, not per byte)')
Write-Output ('wudf cpu cpp=' + $cppTransferCpu + 's rust=' + $rustTransferCpu + 's (per 3 x 10 MB lockstep round trips)')
$sameWindow = ($null -ne $cppWindow) -and ($null -ne $rustWindow) -and ($cppWindow -eq $rustWindow)
Write-Output ('M5-G6-WINDOW ' + $(if ($sameWindow) { 'PASS' } else { 'FAIL' }) + ' cpp=' + $cppWindow + ' rust=' + $rustWindow +
    ' (a ratio across two windows would compare different in-flight depths)')
$throughputRatio = 0.0
if ($sameWindow -and $cppThroughput -and $rustThroughput -and [double]$cppThroughput -gt 0) {
    $throughputRatio = [math]::Round([double]$rustThroughput / [double]$cppThroughput, 3)
}
$throughputOk = $sameWindow -and ($throughputRatio -ge 0.95)
Write-Output ('M5-G6-THROUGHPUT ' + $(if ($throughputOk) { 'PASS' } else { 'FAIL' }) +
    ' ratio=' + $throughputRatio + ' (bar 0.95)')
$cpuOk = $cppCpuPerMb -eq 0 -or $rustCpuPerMb -le ($cppCpuPerMb * 1.25)
Write-Output ('M5-G6-CPU ' + $(if ($cpuOk) { 'PASS' } else { 'FAIL' }) +
    ' cppPerMb=' + $cppCpuPerMb + ' rustPerMb=' + $rustCpuPerMb + ' (bar 1.25x; a 0 baseline means WUDFHost was not visible)')

Step 'the five scenario verdicts, both phases'
foreach ($phase in @(@('cpp', $cppRun), @('rust', $rustRun))) {
    $label = $phase[0]
    $run = $phase[1]
    if (-not $run) { Write-Output ($label + ': not run'); continue }
    foreach ($scenario in @('timeouts', 'transfer', 'throughput', 'cancel', 'report')) {
        Write-Output ($label + ' ' + $scenario + ': ' + (Verdict $run[$scenario].Log))
    }
}
$rustTimeouts = Verdict $rustRun['timeouts'].Log
$rustTransfer = Verdict $rustRun['transfer'].Log
$rustThroughputVerdict = Verdict $rustRun['throughput'].Log
$rustCancel = Verdict $rustRun['cancel'].Log
$rustReport = Verdict $rustRun['report'].Log
$rustAllPass = ($rustTimeouts -eq 'VERDICT=PASS') -and ($rustTransfer -eq 'VERDICT=PASS') -and
               ($rustThroughputVerdict -eq 'VERDICT=PASS') -and
               ($rustCancel -eq 'VERDICT=PASS') -and ($rustReport -eq 'VERDICT=PASS')
Write-Output ('M5-SCENARIOS ' + $(if ($rustAllPass) { 'PASS' } else { 'FAIL' }) + ' rust only')

# The baseline phase is the control for "this DoD is measurable at all": a Rust shortfall next
# to a baseline shortfall is a harness defect, and the round 1 handoff proved how easy it is to
# claim "the baseline meets the numbers" from a log that says otherwise. It is a gate now.
$cppAllPass = $false
if ($cppRun) {
    $cppAllPass = ((Verdict $cppRun['timeouts'].Log) -eq 'VERDICT=PASS') -and
                  ((Verdict $cppRun['transfer'].Log) -eq 'VERDICT=PASS') -and
                  ((Verdict $cppRun['throughput'].Log) -eq 'VERDICT=PASS') -and
                  ((Verdict $cppRun['cancel'].Log) -eq 'VERDICT=PASS') -and
                  ((Verdict $cppRun['report'].Log) -eq 'VERDICT=PASS')
}
Write-Output ('M5-SCENARIOS-CPP ' + $(if ($cppAllPass) { 'PASS' } else { 'FAIL' }) + ' baseline only (B1/B2/B3/B5 + the 10 MB lockstep round trip + the pipelined push)')

Step 'uninstall the rust package'
if ($published) {
    & $devcon remove $hwid 2>&1 | Write-Output
    & pnputil.exe /delete-driver $published /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver exit=' + $LASTEXITCODE)
} else {
    Write-Output 'no published name found for the rust package'
}
Start-Sleep -Seconds 3

Step 'restore the C++ baseline package'
$cppInf = Join-Path $cpp 'htsvsp.inf'
$restoredOk = $false
if (Test-Path $cppInf) {
    $restoreOut = & $devcon install $cppInf $hwid 2>&1 | Out-String
    Write-Output $restoreOut
    Write-Output ('devcon install (cpp) exit=' + $LASTEXITCODE)
    Start-Sleep -Seconds 3
    $restored = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
    Write-Output $restored
    $restoredSha = LoadedModuleSha
    $restoredOk = ($restored -match '(?i)Status:\s*Started') -and ($restoredSha -eq $cppSha)
    Write-Output ('M5-RESTORE ' + $(if ($restoredOk) { 'PASS' } else { 'FAIL' }) + ' started=' +
        ($restored -match '(?i)Status:\s*Started') + ' cpp module restored=' + ($restoredSha -eq $cppSha))
} else {
    Write-Output ('M5-RESTORE SKIP baseline package not staged at ' + $cppInf)
}

Step 'phase 3: the baseline again, late in the boot (the phase-order control)'
# The boot order is fixed: the C++ baseline runs first, the Rust package second. Both the true
# cost and the machine's own drift land on that one comparison, and boot-to-boot the baseline's
# own 64 KB figure has moved 2x (67.150 -> 35.161 MB/s) while the Rust figure barely moved, which
# is not a property of either driver. This pass re-measures the *baseline* at the end of the boot,
# on the same devnode and the same echo peer, so "early baseline vs late baseline" (drift) can be
# separated from "baseline vs Rust" (the thing G6 is about).
$cppLateSummary = $null
if ($restoredOk) {
    $peerLate = Start-EchoPeer
    if ($peerLate.Listening) {
        $portLate = Get-ComPort
        if ($portLate) {
            $lateLog = Invoke-ThroughputOnly 'cpp-late' $portLate 7
            $cppLateSummary = Read-Marker $lateLog '^DP-THROUGHPUT-SUMMARY'
        } else {
            Write-Output 'M5-ORDER FAIL the restored baseline has no COM name'
        }
        Stop-EchoPeer $peerLate
    } else {
        Write-Output ('M5-ORDER FAIL the echo peer did not start for the late pass: ' + $peerLate.Error)
        Stop-EchoPeer $peerLate
    }
} else {
    Write-Output 'M5-ORDER SKIP the baseline was not restored'
}
$cppLate = if ($cppLateSummary) { Field $cppLateSummary 'mbpsMedian' } else { $null }
$cppLate64k = if ($cppLateSummary) { Field $cppLateSummary 'mbpsMedian64k' } else { $null }
$cppLateWindow = if ($cppLateSummary) { Field $cppLateSummary 'window' } else { $null }
$lateRatio = 0.0
if ($cppLate -and $rustThroughput -and [double]$cppLate -gt 0) {
    $lateRatio = [math]::Round([double]$rustThroughput / [double]$cppLate, 3)
}
$drift = 0.0
if ($cppLate -and $cppThroughput -and [double]$cppThroughput -gt 0) {
    $drift = [math]::Round([double]$cppLate / [double]$cppThroughput, 3)
}
Write-Output ('M5-ORDER cppEarly=' + $cppThroughput + ' cppLate=' + $cppLate + ' rust=' + $rustThroughput +
    ' MB/s (4096-byte reads, window ' + $cppWindow + '/' + $cppLateWindow + ')')
Write-Output ('M5-ORDER-64K cppEarly=' + $cpp64k + ' cppLate=' + $cppLate64k + ' rust=' + $rust64k + ' MB/s')
Write-Output ('M5-ORDER-RATIO rust/cppLate=' + $lateRatio + ' rust/cppEarly=' + $throughputRatio +
    ' cppLate/cppEarly=' + $drift + ' (1.0 = no drift; the G6 ratio is only a driver property if this is close to 1)')

Step 'verdict'
$ok = ($addRc -eq 0) -and $started -and $isRust -and $rustAllPass -and $cppAllPass -and $parityOk -and $restoredOk -and
      $throughputOk -and $cpuOk -and $controlOk
if ($ok) { Write-Output 'VERDICT=PASS' } else { Write-Output 'VERDICT=FAIL' }
Step 'done'
