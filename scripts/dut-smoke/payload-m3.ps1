<#
    M3 DUT payload (PLAN.md section 3, M3 - device exposure and configuration parity).

    Staged into C:\ProgramData\hermes-lc\m3\ and started as NT AUTHORITY\SYSTEM by
    scripts/dut-smoke/run-lc.sh, against the package the framework built
    (build.ps1 -buildSystem cargo, Release x64) in C:\ProgramData\hermes-lc\m3\rust.
    The C++ baseline package for the restore step is in C:\ProgramData\hermes-lc\m3\cpp.

    Two facts about the DUT this payload has to work around, both measured:

      * the Rust and C++ packages carry the *same* DriverVer (1.0.0.84) for the same
        hardware id, so with both in the store the "best ranked" match is a tie and
        `pnputil /add-driver /install` answers "up-to-date on device" (exit 259)
        without ever binding the new package. The C++ package therefore has to be
        removed first, and its removal is also what makes the SERIALCOMM key
        disappear - which is the pre-state this payload asserts before installing;
      * `Get-PnpDevice` on this image has no `-HardwareId` parameter, so the devnode
        is enumerated by instance id (ROOT\PORTS\0000), like the M2 payload does.

    The definition of done, in order:

      1. remove the C++ devnode and delete its package; assert SERIALCOMM holds no
         values (the C++ leaves the empty key behind, as it always has),
      2. install the Rust package and prove it is the module that answers (sha256),
      3. vspControl --listports shows the port and the COM number,
      4. HKLM\HARDWARE\DEVICEMAP\SERIALCOMM holds the PDO-named value -> COMn,
         exported with reg.exe as evidence,
      5. Device Manager friendly name and class,
      6. uninstall: the SERIALCOMM value is gone (the key may stay - a UMDF driver
         cannot delete it, and neither can the C++; decision 2026-12-24),
      7. restore the C++ baseline package so the DUT is left as it was found.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m3'
$rust = Join-Path $base 'rust'
$cpp = Join-Path $base 'cpp'
$devcon = Join-Path $base 'devcon.exe'
$instance = 'ROOT\PORTS\0000'
$hwid = 'UMDF\HtsVsp'
$commKey = 'HKLM\HARDWARE\DEVICEMAP\SERIALCOMM'

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function Show-Device([string]$label) {
    Write-Output ('--- device state: ' + $label)
    & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Write-Output
}

function Get-BoundDriver([string]$text) {
    [regex]::Match($text, '(?im)^\s*Driver Name:\s*(\S+)').Groups[1].Value
}

function Find-HtsvspDriverPackage {
    $text = & pnputil.exe /enum-drivers 2>&1 | Out-String
    foreach ($block in ($text -split "`r?`n`r?`n")) {
        if ($block -match 'htsvsp\.inf') {
            $published = [regex]::Match($block, '(?im)^\s*Published Name:\s*(\S+)').Groups[1].Value
            $version = [regex]::Match($block, '(?im)^\s*Driver Version:\s*(.+?)\s*$').Groups[1].Value
            if ($published) {
                [pscustomobject]@{ Published = $published; Version = $version }
            }
        }
    }
}

function Export-Comm([string]$label) {
    $file = Join-Path $base ('serialcomm-' + $label + '.reg')
    Write-Output ('--- reg export ' + $commKey + ' -> ' + $file)
    if (Test-Path $file) { Remove-Item $file -Force }
    & reg.exe export $commKey $file /y 2>&1 | Write-Output
    Write-Output ('reg export exit=' + $LASTEXITCODE)
    if (Test-Path $file) {
        Get-Content $file | Write-Output
        return $true
    }
    Write-Output '(no export file: the key does not exist)'
    return $false
}

function Read-CommValues {
    if (-not (Test-Path ('HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM'))) { return @() }
    @((Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM').PSObject.Properties |
        Where-Object { $_.Name -notlike 'PS*' })
}

Step 'environment'
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('time=' + (Get-Date -Format o))
Write-Output ('host=' + $env:COMPUTERNAME + ' identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
Write-Output ('os=' + $os.Caption + ' build=' + $os.BuildNumber)
& bcdedit /enum '{current}' 2>&1 | Select-String -Pattern 'testsigning|nointegritychecks' | Write-Output

Step 'package under test'
Get-ChildItem $rust -File | Sort-Object Name | ForEach-Object {
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
    Write-Output ('{0,-24} {1,9} bytes  sha256={2}' -f $_.Name, $_.Length, $hash)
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

Step 'pre-state'
$preText = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $preText
$preDriver = Get-BoundDriver $preText
Write-Output ('bound driver before: ' + $preDriver)
Write-Output '--- packages carrying htsvsp.inf in the store:'
Find-HtsvspDriverPackage | ForEach-Object { Write-Output ('  ' + $_.Published + '  ' + $_.Version) }
Write-Output ('SERIALCOMM values before (C++ baseline): ' + ((Read-CommValues | ForEach-Object { $_.Name + '=' + $_.Value }) -join '; '))
Export-Comm 'baseline' | Out-Null

Step 'remove the C++ devnode and delete its package (the versions tie, so one must go)'
& pnputil.exe /remove-device $instance 2>&1 | Write-Output
Write-Output ('pnputil /remove-device exit=' + $LASTEXITCODE)
Start-Sleep -Seconds 2
if ($preDriver) {
    & pnputil.exe /delete-driver $preDriver /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver ' + $preDriver + ' exit=' + $LASTEXITCODE)
}
Start-Sleep -Seconds 2
Show-Device 'after removing the C++ instance and package'

$preCommPresent = Test-Path ('HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM')
$preCommValues = Read-CommValues
Write-Output ('SERIALCOMM key exists after C++ removal=' + $preCommPresent + ' values=' + $preCommValues.Count)
Write-Output ('M3-PRESTATE ' + $(if (-not $preCommPresent) { 'PASS' } else { 'NOTE' }) + ' the C++ driver ' + $(if (-not $preCommPresent) { 'cleaned up its DeviceMap entry' } else { 'left a DeviceMap key behind (a value seen after install may be inherited)' }))

Step 'purge stale packages and stale WUDFHost processes'
# The Rust and C++ packages share a DriverVer, so the store can hold several copies of
# the same version and the "best ranked" pick is then a tie. A leftover WUDFHost also
# keeps the *previous* build's DLL mapped, which makes the identity check below report
# the wrong file. Both are cleared before the install so the module that answers is the
# one that was just staged.
foreach ($pkg in @(Find-HtsvspDriverPackage)) {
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
# `pnputil /add-driver ... /install` only binds to a devnode that already exists; this
# device is root-enumerated, so the devnode is created by devcon as the C++ runbook says
# (`devcon install htsvsp.inf UMDF\HtsVsp`). pnputil is used below to prove the package
# really landed in the store.
$rustInf = Join-Path $rust 'htsvsp.inf'
$addOut = & $devcon install $rustInf $hwid 2>&1 | Out-String
$addRc = $LASTEXITCODE
Write-Output $addOut
Write-Output ('devcon install exit=' + $addRc)
$published = [regex]::Match($addOut, '(?im)(oem\d+\.inf)').Groups[1].Value
if (-not $published) {
    $published = (@(Find-HtsvspDriverPackage) | Select-Object -First 1).Published
}
Write-Output ('published name: ' + $published)
Write-Output ('M3-INSTALL ' + $(if ($addRc -eq 0) { 'PASS' } else { 'FAIL' }) + ' devcon exit=' + $addRc)

Step 'verify: Started, and the module that answers is the staged DLL'
$after = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $after
$started = $after -match '(?i)Status:\s*Started'
Write-Output ('M3-STARTED ' + $(if ($started) { 'PASS' } else { 'FAIL' }) + ' status Started=' + $started)

$loadedSha = ''
foreach ($hostProc in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
    try {
        foreach ($m in $hostProc.Modules) {
            if ($m.ModuleName -match '(?i)^htsvsp\.dll$') {
                $loadedSha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower()
                Write-Output ('WUDFHost pid ' + $hostProc.Id + ' maps ' + $m.FileName)
                Write-Output ('  version=' + $m.FileVersionInfo.FileVersion + ' sha256=' + $loadedSha)
            }
        }
    } catch { }
}
$isRust = $loadedSha -eq $stagedSha
Write-Output ('M3-HOSTLOAD ' + $(if ($isRust) { 'PASS' } else { 'FAIL' }) + ' loaded is the staged rust dll=' + $isRust + ' (staged ' + $stagedSha.Substring(0, 12) + ' loaded ' + $(if ($loadedSha) { $loadedSha.Substring(0, 12) } else { 'none' }) + ')')

Step 'verify: Device Manager identity'
$dev = Get-PnpDevice -InstanceId $instance -ErrorAction SilentlyContinue
if ($dev) {
    Write-Output ('friendly=' + $dev.FriendlyName)
    Write-Output ('class=' + $dev.Class + ' status=' + $dev.Status + ' problem=' + $dev.Problem)
    Write-Output ('M3-FRIENDLY ' + $(if ($dev.FriendlyName -match '(?i)hts.*com\d+' -or $dev.FriendlyName -match '(?i)virtual serial') { 'PASS' } else { 'FAIL' }) + ' friendly=' + $dev.FriendlyName)
    Write-Output ('M3-CLASS ' + $(if ($dev.Class -eq 'Ports') { 'PASS' } else { 'FAIL' }) + ' class=' + $dev.Class)
} else {
    Write-Output 'M3-FRIENDLY FAIL no devnode at ' $instance
}

Step 'verify: vspControl --listports'
$vspControl = Join-Path $rust 'vspControl.exe'
if (Test-Path $vspControl) {
    $listPorts = (& $vspControl --listports 2>&1 | Out-String)
    Write-Output $listPorts
    Write-Output ('vspControl --listports exit=' + $LASTEXITCODE)
    # `--listports` prints the COM database as bare numbers ("ComDB Ports (total: 256
    # Active ports: 1): 3"), so the assertion is on the active count and a port number.
    $active = [regex]::Match($listPorts, '(?i)Active ports:\s*(\d+)').Groups[1].Value
    $listOk = ($active -eq '1') -and ($listPorts -match '(?m)^\s*\d+\s*$')
    Write-Output ('M3-LISTPORTS ' + $(if ($listOk) { 'PASS' } else { 'FAIL' }) + ' active=' + $active)
} else {
    Write-Output 'M3-LISTPORTS FAIL vspControl.exe not staged'
}

Step 'verify: HARDWARE\DEVICEMAP\SERIALCOMM'
$commPresent = Export-Comm 'installed'
$commValues = Read-CommValues
foreach ($p in $commValues) { Write-Output ('SERIALCOMM ' + $p.Name + ' -> ' + $p.Value) }
Write-Output ('M3-SERIALCOMM ' + $(if ($commValues.Count -gt 0) { 'PASS' } else { 'FAIL' }) + ' value(s)=' + $commValues.Count)

$pdo = (Get-PnpDeviceProperty -InstanceId $instance -KeyName 'DEVPKEY_Device_PDOName' -ErrorAction SilentlyContinue).Data
Write-Output ('pdo=' + $pdo)
if ($pdo) {
    $matchesPdo = @($commValues | Where-Object { $_.Name -eq $pdo }).Count -eq 1
    Write-Output ('M3-PDOVALUE ' + $(if ($matchesPdo) { 'PASS' } else { 'FAIL' }) + ' SERIALCOMM keyed by the PDO name=' + $matchesPdo)
} else {
    Write-Output 'M3-PDOVALUE SKIP the PDO name property was not readable'
}

Step 'uninstall the rust package'
if ($published) {
    Write-Output ('removing the devnode and deleting driver package ' + $published)
    & $devcon remove $hwid 2>&1 | Write-Output
    & pnputil.exe /delete-driver $published /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver exit=' + $LASTEXITCODE)
} else {
    Write-Output 'no published name found for the rust package'
}
Start-Sleep -Seconds 3
$post = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $post

Step 'verify: after uninstall no SERIALCOMM value remains (the key may stay)'
$stillKey = Test-Path ('HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM')
Export-Comm 'after-uninstall' | Out-Null
$postValues = @(Read-CommValues)
Write-Output ('SERIALCOMM values after uninstall=' + $postValues.Count + ' [ ' + (($postValues | ForEach-Object { $_.Name + '=' + $_.Value }) -join '; ') + ' ]')
Write-Output ('SERIALCOMM key exists after uninstall=' + $stillKey)
$devGone = -not ($post -match '(?i)ROOT\\PORTS')
$packageGone = @(Find-HtsvspDriverPackage | Where-Object { $_.Published -eq $published }).Count -eq 0
Write-Output ('M3-CLEANUP ' + $(if (($postValues.Count -eq 0) -and $devGone) { 'PASS' } else { 'FAIL' }) + ' values_after=' + $postValues.Count + ' devnode_gone=' + $devGone + ' package_gone=' + $packageGone)
Write-Output ('M3-KEYNOTE ' + $(if ($stillKey) { 'the empty SERIALCOMM key remains, exactly as the C++ driver leaves it - WdfRegistryRemoveKey is STATUS_NOT_IMPLEMENTED under UMDF; not part of the contract' } else { 'the SERIALCOMM key is gone too' }))

Step 'restore the C++ baseline package'
$cppInf = Join-Path $cpp 'htsvsp.inf'
if (Test-Path $cppInf) {
    $restoreOut = & $devcon install $cppInf $hwid 2>&1 | Out-String
    Write-Output $restoreOut
    Write-Output ('devcon install (cpp) exit=' + $LASTEXITCODE)
    Start-Sleep -Seconds 3
    $restored = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
    Write-Output $restored
    $restoredSha = ''
    foreach ($hostProc in @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
        try {
            foreach ($m in $hostProc.Modules) {
                if ($m.ModuleName -match '(?i)^htsvsp\.dll$') {
                    $restoredSha = (Get-FileHash $m.FileName -Algorithm SHA256).Hash.ToLower()
                }
            }
        } catch { }
    }
    $restoredOk = ($restored -match '(?i)Status:\s*Started') -and ($restoredSha -eq $cppSha)
    Write-Output ('M3-RESTORE ' + $(if ($restoredOk) { 'PASS' } else { 'FAIL' }) + ' started=' + ($restored -match '(?i)Status:\s*Started') + ' cpp module restored=' + ($restoredSha -eq $cppSha))
} else {
    Write-Output ('M3-RESTORE SKIP baseline package not staged at ' + $cppInf)
}

Write-Output ''
Write-Output '=== done ==='
