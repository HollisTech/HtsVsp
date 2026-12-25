# M6 DUT payload (PLAN.md section 3, M6 - server mode, shutdown and teardown).
#
# Staged into the card's private guest namespace and started as NT AUTHORITY\SYSTEM by
# scripts/dut-smoke/invoke-guest.sh.
#
# Two phases on the same workload, so "handled as today" is a measurement rather than a claim:
#
#   1. the **C++ baseline** package is installed and the whole M6 workload runs on it:
#      server-mode flow (peer -> port read, port write -> peer, a second peer queued, hand-over
#      after the first peer leaves), then a held pending read plus a connected peer while the
#      devnode is removed underneath it, timed.
#   2. the **Rust package** (the framework's 1.0.0.91 build) is installed and the identical flow
#      and uninstall run, followed by the DoD's ten install/uninstall cycles in one session, with
#      WUDFHost handle counts, a \KernelObjects count and a debug-output capture so
#      "WSACleanup proven by a trace line" is evidence rather than a claim.
#
# Every check prints "M6-<check> PASS|FAIL ..."; the payload exits with the number of failures.
#
# It leaves the DUT as it found it: the Rust devnode and package are removed and the C++
# baseline package is reinstalled.
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m6'
$rust = Join-Path $base 'rust'
$cpp = Join-Path $base 'cpp'
$devcon = Join-Path $base 'devcon.exe'
$peer = Join-Path $base 'service-peer.exe'
$dbgcap = Join-Path $base 'dbgcap.exe'
$kobj = Join-Path $base 'kobjcount.exe'
$vspControl = Join-Path $rust 'vspControl.exe'
$instance = 'ROOT\PORTS\0000'
$hwid = 'UMDF\HtsVsp'
$com = 3
$tcpPort = 19201
$failures = 0
$checks = 0

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function Check([string]$name, [bool]$ok, [string]$detail) {
    $script:checks++
    if (-not $ok) { $script:failures++ }
    $verdict = if ($ok) { 'PASS' } else { 'FAIL' }
    Write-Output ("M6-$name $verdict $detail")
}

function Run([string]$exe, [string]$arguments) {
    $out = & $exe $arguments 2>&1 | Out-String
    Write-Output $out.Trim()
    return $out
}

function DevnodeState {
    return (& pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String).Trim()
}

function Is-Started {
    return (DevnodeState) -match 'Started'
}

function WudfHosts {
    return @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)
}

function Wait-DeviceGone([int]$timeoutMs) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        if (-not (Is-Started) -and (WudfHosts).Count -eq 0) { return $sw.ElapsedMilliseconds }
        Start-Sleep -Milliseconds 100
    }
    return -1
}

function Clear-Packages {
    Get-HtsvspOemInf | ForEach-Object {
        & pnputil.exe /delete-driver $_ /uninstall /force 2>&1 | Out-Null
    }
}

function Install-Package([string]$dir) {
    # `pnputil /add-driver /install` only attaches to a device that already exists; on a clean
    # devnode it answers "up-to-date on device" and starts nothing (measured as m6run1's
    # started=False). `devcon install` creates the root-enumerated devnode from this INF, which is
    # the call M3/M5 used. Both packages are swept first so the phase's DLL is the one bound.
    Clear-Packages
    $inf = Join-Path $dir 'htsvsp.inf'
    $out = & $devcon install $inf $hwid 2>&1 | Out-String
    Write-Output $out.Trim()
    Write-Output ('devcon install exit=' + $LASTEXITCODE)
}

function Get-HtsvspOemInf {
    $text = & pnputil.exe /enum-drivers 2>&1 | Out-String
    $found = @()
    foreach ($block in ($text -split "`r?`n`r?`n")) {
        if ($block -match '(?im)^\s*Provider Name:\s*HollisTech' -and $block -match '(?im)^\s*Class Name:\s*Ports') {
            $m = [regex]::Match($block, '(?im)^\s*Published Name:\s*(\S+)')
            if ($m.Success) { $found += $m.Groups[1].Value }
        }
    }
    return $found
}

function Remove-Port {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $out = & $devcon remove $hwid 2>&1 | Out-String
    $gone = Wait-DeviceGone 20000
    $sw.Stop()
    Write-Output $out.Trim()
    return @{ RemoveMs = $sw.ElapsedMilliseconds; GoneMs = $gone }
}

function Run-Phase([string]$label, [string]$dir) {
    Step "$label - install and server-mode flow"
    Install-Package $dir
    Start-Sleep -Seconds 2
    $state = DevnodeState
    Write-Output $state
    Check "$label-INSTALL" (Is-Started) ("devnode: " + (($state -split "`n") | Select-Object -First 3) -join ' / ')

    $cfg = Run $vspControl ("--port $tcpPort --selectPort $com")
    Check "$label-CONFIGURE" ($LASTEXITCODE -eq 0 -and $cfg -match 'configured') ("exit=$LASTEXITCODE")

    $flow = Run $peer ("flow $com $tcpPort")
    Check "$label-FLOW" ($flow -match 'M6-FLOW VERDICT=PASS') ("verdict line: " + (($flow -split "`n" | Where-Object { $_ -match 'VERDICT' }) -join ''))

    Step "$label - uninstall with a pending read and a connected peer"
    $holdLog = Join-Path $base "hold-$label.log"
    Remove-Item $holdLog -ErrorAction SilentlyContinue
    $hold = Start-Process -FilePath $peer -ArgumentList @('hold', $com, $tcpPort, '20000') `
        -RedirectStandardOutput $holdLog -NoNewWindow -PassThru
    $parked = $false
    for ($i = 0; $i -lt 100; $i++) {
        if ((Test-Path $holdLog) -and ((Get-Content $holdLog -Raw) -match 'M6-HOLD-PARKED')) { $parked = $true; break }
        Start-Sleep -Milliseconds 200
        if ($hold.HasExited) { break }
    }
    Check "$label-HOLD" $parked "pending read + peer in place"

    $phaseStart = Get-Date
    $timing = Remove-Port
    Check "$label-UNLOAD" ($timing.GoneMs -ge 0 -and $timing.GoneMs -lt 5000) `
        ("devnode removed in $($timing.RemoveMs) ms, device+WUDFHost gone in $($timing.GoneMs) ms (DoD < 5000)")

    if (-not $hold.HasExited) {
        Start-Sleep -Seconds 3
        if (-not $hold.HasExited) { Stop-Process -Id $hold.Id -Force -ErrorAction SilentlyContinue }
    }
    if (Test-Path $holdLog) {
        Write-Output '--- hold log ---'
        Write-Output ((Get-Content $holdLog -Raw) -replace "`r", '')
    }

    $wer = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $phaseStart } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -match 'WUDFHost' -or $_.ProviderName -match 'Error Reporting' })
    Check "$label-NO-CRASH" ($wer.Count -eq 0) ("WerFault/Application-Error events naming WUDFHost: " + $wer.Count)
}

# ---------------------------------------------------------------------------
# Phase 1 - the C++ baseline
# ---------------------------------------------------------------------------
Step 'environment'
Write-Output ("host: " + (Get-ComputerInfo -Property WindowsProductName, OsVersion | Out-String).Trim())
Write-Output ("peer/exe: " + $peer)
Get-ChildItem $base -Filter *.exe | ForEach-Object {
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.Substring(0, 16)
    Write-Output ("tool: " + $_.Name + " sha256=" + $hash)
}
$kobjBefore = (& $kobj | Out-String).Trim()
Write-Output $kobjBefore

Run-Phase 'CPP' $cpp

# ---------------------------------------------------------------------------
# Phase 2 - the Rust build
# ---------------------------------------------------------------------------
Run-Phase 'RUST' $rust

Step 'RUST - ten install/uninstall cycles in one session'
$dbgLog = Join-Path $base 'dbgcap.log'
Remove-Item $dbgLog -ErrorAction SilentlyContinue
$capture = Start-Process -FilePath $dbgcap -ArgumentList @('300', $dbgLog) -NoNewWindow -PassThru
Start-Sleep -Seconds 1

$kobjStart = (& $kobj | Out-String).Trim()
Write-Output $kobjStart
$handles = @()
$cycleFailures = 0
for ($cycle = 1; $cycle -le 10; $cycle++) {
    Install-Package $rust
    Start-Sleep -Seconds 2
    $started = Is-Started
    $hosts = WudfHosts
    $handleCount = ($hosts | Measure-Object -Property HandleCount -Sum).Sum
    if (-not $started) { $cycleFailures++ }
    Write-Output ("M6-CYCLE-$cycle install started=$started wudfHosts=" + $hosts.Count + " handles=" + $handleCount)
    $handles += [int]$handleCount

    $timing = Remove-Port
    Write-Output ("M6-CYCLE-$cycle remove devnodeIn=$($timing.RemoveMs)ms goneIn=$($timing.GoneMs)ms wudfHostsLeft=" + (WudfHosts).Count)
    if ($timing.GoneMs -lt 0 -or $timing.GoneMs -ge 5000) { $cycleFailures++ }
    Start-Sleep -Milliseconds 500
}

$kobjEnd = (& $kobj | Out-String).Trim()
Write-Output $kobjEnd
Check 'CYCLES' ($cycleFailures -eq 0) "$cycleFailures failed cycle(s) out of 10"
Check 'KERNELOBJECTS' ($kobjStart -eq $kobjEnd) ("before='" + $kobjStart + "' after='" + $kobjEnd + "'")
$spread = ($handles | Measure-Object -Maximum).Maximum - ($handles | Measure-Object -Minimum).Minimum
Check 'HANDLES' ($spread -le 8) ("WUDFHost handle counts: " + ($handles -join ',') + " spread=$spread")
Check 'NO-WUDFHOST' ((WudfHosts).Count -eq 0) ("WUDFHost processes after the last uninstall: " + (WudfHosts).Count)

Stop-Process -Id $capture.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
$cleanupLine = 0
if (Test-Path $dbgLog) {
    $lines = Get-Content $dbgLog
    $cleanupLine = @($lines | Where-Object { $_ -match 'WSACleanup completed status 0' }).Count
    Write-Output '--- debug output (WSACleanup lines and their context) ---'
    $lines | Where-Object { $_ -match 'WSACleanup|shutdown:|service thread is ready|accepted a connection|client read thread finished' } |
        ForEach-Object { Write-Output $_ }
}
Check 'WSACLEANUP' ($cleanupLine -ge 10) ("WSACleanup trace lines captured: " + $cleanupLine + " (>= 10 expected: one per unload)")

# ---------------------------------------------------------------------------
# Leave the DUT as it was: C++ baseline installed, Rust package removed
# ---------------------------------------------------------------------------
Step 'restore the C++ baseline'
Clear-Packages
Install-Package $cpp
Start-Sleep -Seconds 2
Check 'RESTORE' (Is-Started) ("devnode: " + ((DevnodeState -split "`n") | Select-Object -First 2) -join ' / ')

Write-Output ''
Write-Output ("M6-PAYLOAD VERDICT=" + $(if ($failures -eq 0) { 'PASS' } else { 'FAIL' }) + " checks=$checks failures=$failures")
exit $failures
