<#
    M1 risk-spike DUT payload (PLAN.md section 3, M1).

    Staged into C:\ProgramData\hermes-lc\m1spike\ and started as NT AUTHORITY\SYSTEM
    by scripts/dut-smoke/run-lc.sh. It

      1. records the guest facts that decide whether an unsigned/test package can load,
      2. trusts the WDRLocalTestCert that cargo-wdk signs with,
      3. purges EVERY previously published umdf_probe.inf package and instance, so the
         DLL that loads is the DLL that was just staged (the first run left several
         "Outranked" oem*.inf packages behind, any of which Windows may prefer),
      4. installs umdf_probe.inf with devcon (root-enumerated device, HWID UMDF\UmdfProbeSpike),
      5. proves the loaded module's hash equals the staged one before measuring anything,
      6. runs spike-client.exe (the five M1 demonstrations),
      7. captures the post-conditions: device gone, host gone, no WerFault, driver log.

    Everything is printed to the console, which run-lc.sh copies back as the evidence
    transcript. Nothing here touches the shipping UMDF\HtsVsp device or COM3.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m1spike'
$devcon = Join-Path $base 'devcon.exe'
# The client is staged under a content-hashed name: a previous run can leave a
# stuck image behind (a thread blocked in CreateFile outlives process::exit) and
# a rename would fail with "device or resource busy" over the SMB share.
$client = (Get-ChildItem $base -Filter 'spike-client*.exe' |
    Sort-Object LastWriteTime |
    Select-Object -Last 1).FullName
$resultPath = Join-Path $base 'spike-result.json'
$stagedDll = Join-Path $base 'umdf_probe.dll'
$driverLog = 'C:\ProgramData\umdf-probe-spike\driver.log'
$hwid = 'UMDF\UmdfProbeSpike'

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function HostIds {
    @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
}

function LoadedSpikeModules {
    $found = @()
    foreach ($process in (Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
        try {
            foreach ($module in $process.Modules) {
                if ($module.ModuleName -eq 'umdf_probe.dll') {
                    $found += [pscustomobject]@{ Pid = $process.Id; Path = $module.FileName }
                }
            }
        } catch {
            Write-Output ('pid ' + $process.Id + ' modules unreadable: ' + $_.Exception.Message)
        }
    }
    $found
}

Step 'environment'
Write-Output ('time=' + (Get-Date -Format o))
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('os=' + $os.Caption + ' build ' + $os.BuildNumber)
Write-Output ('identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
& bcdedit /enum '{current}' 2>&1 | Select-String -Pattern 'testsigning|nointegritychecks|hypervisorlaunchtype'
Write-Output '--- package under test ---'
Get-ChildItem $base -File | Sort-Object Name | ForEach-Object {
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.Substring(0, 16)
    Write-Output ('{0,-26} {1,9} bytes  sha256={2}' -f $_.Name, $_.Length, $hash)
}

Step 'trust WDRLocalTestCert'
foreach ($store in @('Root', 'TrustedPublisher')) {
    try {
        Import-Certificate -FilePath (Join-Path $base 'WDRLocalTestCert.cer') `
            -CertStoreLocation ('Cert:\LocalMachine\' + $store) | Out-Null
        Write-Output ('imported into LocalMachine\' + $store)
    } catch {
        Write-Output ('import into ' + $store + ' failed: ' + $_.Exception.Message)
    }
}

Step 'pre-clean previous spike instance'
# Force-remove every instance, not just the current one: a client thread stuck in
# an IRP keeps a devnode alive, and devcon remove alone refuses to touch it.
$instances = @()
foreach ($line in (& pnputil /enum-devices /deviceid $hwid 2>&1)) {
    if ($line -match 'Instance ID:\s*(\S+)') { $instances += $Matches[1] }
}
Write-Output ('instances: ' + $(if ($instances.Count) { $instances -join ',' } else { '(none)' }))
foreach ($instance in $instances) {
    & pnputil /remove-device $instance /force 2>&1 | Select-Object -First 3 | Write-Output
    Write-Output ('remove-device ' + $instance + ' exit=' + $LASTEXITCODE)
}
& $devcon remove $hwid 2>&1 | Write-Output
Get-Process -Name 'spike-client*' -ErrorAction SilentlyContinue | ForEach-Object {
    Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
    Write-Output ('stop spike-client pid ' + $_.Id)
}
Start-Sleep -Seconds 2
$hostsBefore = HostIds
Write-Output ('WUDFHost ids before: ' + ($hostsBefore -join ','))

Step 'purge every published umdf_probe.inf package'
# Any package whose Original Name is umdf_probe.inf competes for the same HWID.
# Without this purge the install can bind an older driver-store copy, and the
# spike would then measure a DLL it did not just build.
$published = @()
$current = $null
foreach ($line in (& pnputil /enum-drivers 2>&1)) {
    if ($line -match '^\s*Published Name:\s*(\S+)') {
        $current = $Matches[1]
    } elseif ($line -match '^\s*Original Name:\s*(\S+)' -and $Matches[1] -eq 'umdf_probe.inf' -and $current) {
        $published += $current
    }
}
Write-Output ('published umdf_probe packages: ' + $(if ($published.Count) { $published -join ',' } else { '(none)' }))
foreach ($name in $published) {
    $out = & pnputil /delete-driver $name /uninstall /force 2>&1
    Write-Output ('delete-driver ' + $name + ' exit=' + $LASTEXITCODE)
    $out | Select-Object -First 4 | Write-Output
}

Step 'clear driver log'
Remove-Item $driverLog -Force -ErrorAction SilentlyContinue

Step 'install (devcon install umdf_probe.inf ' + $hwid + ')'
$install = & $devcon install (Join-Path $base 'umdf_probe.inf') $hwid 2>&1
$install | Write-Output
Write-Output ('devcon install exit=' + $LASTEXITCODE)

Step 'wait for the device to start'
$deadline = (Get-Date).AddSeconds(90)
$started = $false
while ((Get-Date) -lt $deadline) {
    $devices = & pnputil /enum-devices /deviceid $hwid 2>&1
    if (($devices -join "`n") -match 'Started') { $started = $true; break }
    Start-Sleep -Seconds 3
}
$devices = & pnputil /enum-devices /deviceid $hwid /drivers 2>&1
$devices | Write-Output
Write-Output ('device started=' + $started)

Step 'wudfhost mapping umdf_probe.dll'
$modules = LoadedSpikeModules
foreach ($module in $modules) {
    Write-Output ('pid ' + $module.Pid + ' maps ' + $module.Path)
}

Step 'loaded module identity (must equal the staged dll)'
$want = (Get-FileHash $stagedDll -Algorithm SHA256).Hash
Write-Output ('staged  ' + $want)
foreach ($module in $modules) {
    $got = (Get-FileHash $module.Path -Algorithm SHA256).Hash
    Write-Output ('loaded  ' + $got + '  ' + $module.Path)
    Write-Output ('loaded_matches_staged=' + ($got -eq $want))
}

Step 'umdf framework trace start'
# If requests are never presented to a queue, the framework is the only thing
# that knows why. Start the UMDF ETW provider before the client runs.
$etl = Join-Path $base 'umdf.etl'
$csv = Join-Path $base 'umdf.csv'
Remove-Item $etl, $csv -Force -ErrorAction SilentlyContinue
& logman start umdfspike -p 'Microsoft-Windows-DriverFrameworks-UserMode' 0xffffffffffffffff 5 -o $etl -ets 2>&1 | Write-Output
Write-Output ('logman_start_exit=' + $LASTEXITCODE)

Step 'spike-client (five M1 demonstrations)'
$clientStart = Get-Date
& $client $resultPath $devcon 2>&1 | Write-Output
$clientExit = $LASTEXITCODE
$clientSeconds = [math]::Round(((Get-Date) - $clientStart).TotalSeconds, 1)
Write-Output ('spike-client exit=' + $clientExit + ' wall=' + $clientSeconds + 's')

Step 'umdf framework trace stop + decode'
& logman stop umdfspike -ets 2>&1 | Write-Output
Write-Output ('logman_stop_exit=' + $LASTEXITCODE)
if (Test-Path $etl) {
    & tracerpt $etl -of CSV -o $csv -y 2>&1 | Select-Object -Last 2 | Write-Output
    if (Test-Path $csv) {
        $rows = Get-Content $csv
        Write-Output ('umdf_csv_lines=' + $rows.Count)
        ($rows | Where-Object { $_ -match 'rror|arn|equest|ueue|ispatch|ail|IOCTL' } |
            Select-Object -First 120) | Write-Output
    } else {
        Write-Output '(tracerpt produced no csv)'
    }
} else {
    Write-Output '(no etl: tracing did not start)'
}

Step 'post-conditions'
Write-Output '--- device after the unload scenario (expect no output / not found) ---'
& pnputil /enum-devices /deviceid $hwid 2>&1 | Write-Output
Start-Sleep -Seconds 3
$hostsAfter = HostIds
Write-Output ('WUDFHost ids before: ' + ($hostsBefore -join ','))
Write-Output ('WUDFHost ids after : ' + ($hostsAfter -join ','))
$survivors = @($hostsAfter | Where-Object { $hostsBefore -notcontains $_ })
Write-Output ('WUDFHost ids created by this run and still alive: ' + ($survivors -join ','))

Write-Output '--- WerFault / Windows Error Reporting in the last 15 minutes ---'
try {
    $wer = Get-WinEvent -FilterHashtable @{
        LogName = 'Application'; ProviderName = 'Windows Error Reporting'; StartTime = (Get-Date).AddMinutes(-15)
    } -ErrorAction Stop
    $wer | Select-Object TimeCreated, Id, Message | Format-List | Out-String | Write-Output
    Write-Output ('wer_events=' + @($wer).Count)
} catch {
    Write-Output ('wer_events=0 (' + $_.Exception.Message + ')')
}

Write-Output '--- System log: driver load / host failures in the last 15 minutes ---'
try {
    Get-WinEvent -FilterHashtable @{
        LogName = 'System'; StartTime = (Get-Date).AddMinutes(-15)
    } -ErrorAction Stop |
        Where-Object { $_.Message -match 'umdf_probe|WUDF|UserModeDriver' } |
        Select-Object TimeCreated, Id, ProviderName, Message | Format-List | Out-String | Write-Output
} catch {
    Write-Output ('system log unreadable: ' + $_.Exception.Message)
}

Write-Output '--- driver log ---'
if (Test-Path $driverLog) {
    Get-Content $driverLog | Write-Output
} else {
    Write-Output '(no driver log: the driver never ran)'
}

Step 'spike-client result json'
if (Test-Path $resultPath) {
    Get-Content $resultPath | Write-Output
} else {
    Write-Output '(no result json)'
}

Step 'verdict'
$checks = @()
if (Test-Path $resultPath) {
    try { $checks = (Get-Content $resultPath -Raw | ConvertFrom-Json).checks } catch { $checks = @() }
}
$passed = @($checks | Where-Object { $_.passed }).Count
$failed = @($checks | Where-Object { -not $_.passed }).Count
$verdict = if ($failed -eq 0 -and $passed -gt 0 -and $clientExit -eq 0) { 'PASS' } else { 'FAIL' }
Write-Output ('VERDICT=' + $verdict + ' passed=' + $passed + ' failed=' + $failed + ' clientExit=' + $clientExit)
Write-Output ('install_lines=' + $install.Length + ' started=' + $started)
Write-Output '--- end ---'
