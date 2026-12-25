<#
    M4 DUT payload (PLAN.md section 3, M4 - the IOCTL surface).

    Staged into C:\ProgramData\hermes-lc\m4\ and started as NT AUTHORITY\SYSTEM by
    scripts/dut-smoke/run-lc.sh, against the package the framework built
    (build.ps1 -buildSystem cargo, Release x64, -buildNumber 86) in rust\, and the
    parity probe staged beside it.

    The gate this run has to satisfy is G5: `htsvsp-probe`'s transcript from the
    **Rust** driver, diffed against `docs/rust-conversion/parity/baseline-ioctl.json`
    (the C++ transcript), with zero deltas over all 44 records. The payload captures
    the transcript, twice, and proves determinism; the diff itself runs on the host,
    because that is where the fixture lives.

    The install does what the M3 payload had to learn the hard way:

      * the Rust and C++ packages carry the same DriverVer for the same hardware id,
        so a store holding both is a tie and `pnputil /add-driver /install` answers
        "up-to-date on device" without binding anything - the C++ package is removed
        first and any leftover htsvsp.inf package purged;
      * a stale WUDFHost keeps the previous build's DLL mapped, which makes the
        module-identity check report the wrong file - stale hosts are killed first.

    It leaves the DUT as it found it: the Rust devnode and package are removed and the
    C++ baseline package is reinstalled.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m4'
$rust = Join-Path $base 'rust'
$cpp = Join-Path $base 'cpp'
$devcon = Join-Path $base 'devcon.exe'
$probe = Join-Path $base 'htsvsp-probe.exe'
$instance = 'ROOT\PORTS\0000'
$hwid = 'UMDF\HtsVsp'
$commKey = 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM'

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
                    Write-Output ('WUDFHost pid ' + $p.Id + ' maps ' + $m.FileName)
                    Write-Output ('  version=' + $m.FileVersionInfo.FileVersion + ' sha256=' + $sha)
                }
            }
        } catch { }
    }
    return $sha
}

Step 'environment'
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('time=' + (Get-Date -Format o))
Write-Output ('host=' + $env:COMPUTERNAME + ' identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
Write-Output ('os=' + $os.Caption + ' build=' + $os.BuildNumber)

Step 'inputs under test'
foreach ($dir in @($rust, $base)) {
    Get-ChildItem $dir -File | Sort-Object Name | ForEach-Object {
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

Step 'pre-state'
$preText = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $preText
$preDriver = BoundDriver $preText
Write-Output ('bound driver before: ' + $preDriver)
Write-Output ('SERIALCOMM values before: ' + ((CommValues | ForEach-Object { $_.Name + '=' + $_.Value }) -join '; '))

Step 'remove the pre-existing devnode and package (the versions tie, so one must go)'
& pnputil.exe /remove-device $instance 2>&1 | Write-Output
Write-Output ('pnputil /remove-device exit=' + $LASTEXITCODE)
Start-Sleep -Seconds 2
if ($preDriver) {
    & pnputil.exe /delete-driver $preDriver /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver ' + $preDriver + ' exit=' + $LASTEXITCODE)
}
Start-Sleep -Seconds 2

Step 'purge stale packages and stale WUDFHost processes'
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
Write-Output ('M4-INSTALL ' + $(if ($addRc -eq 0) { 'PASS' } else { 'FAIL' }) + ' devcon exit=' + $addRc)

Step 'verify: Started, and the module that answers is the staged DLL'
Start-Sleep -Seconds 2
$after = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
Write-Output $after
$started = $after -match '(?i)Status:\s*Started'
Write-Output ('M4-STARTED ' + $(if ($started) { 'PASS' } else { 'FAIL' }) + ' status Started=' + $started)
$loadedSha = LoadedModuleSha
$isRust = $loadedSha -eq $stagedSha
Write-Output ('M4-HOSTLOAD ' + $(if ($isRust) { 'PASS' } else { 'FAIL' }) + ' loaded is the staged rust dll=' + $isRust +
    ' (staged ' + $stagedSha.Substring(0, 12) + ' loaded ' + $(if ($loadedSha) { $loadedSha.Substring(0, 12) } else { 'none' }) + ')')

Step 'parity probe, run 1'
$port = (CommValues | Select-Object -First 1)
if (-not $port) {
    Write-Output 'M4-PROBE1 FAIL SERIALCOMM has no entry: the port has no COM name'
    exit 5
}
Write-Output ('probe port=' + $port.Value + ' (value name ' + $port.Name + ')')
$run1 = Join-Path $base 'm4-ioctl.run1.json'
$meta1 = Join-Path $base 'm4-ioctl.run1.meta.json'
& $probe --port $port.Value --out $run1 --meta-out $meta1
$exit1 = $LASTEXITCODE
Write-Output ('probe exit=' + $exit1)
Write-Output ('probe transcript sha256=' + (Get-FileHash $run1 -Algorithm SHA256).Hash.ToLower())
Write-Output ('M4-PROBE1 ' + $(if ($exit1 -eq 0) { 'PASS' } else { 'FAIL' }) + ' exit=' + $exit1)

Step 'parity probe, run 2 (determinism)'
$run2 = Join-Path $base 'm4-ioctl.run2.json'
$meta2 = Join-Path $base 'm4-ioctl.run2.meta.json'
& $probe --port $port.Value --out $run2 --meta-out $meta2
$exit2 = $LASTEXITCODE
$h1 = (Get-FileHash $run1 -Algorithm SHA256).Hash
$h2 = (Get-FileHash $run2 -Algorithm SHA256).Hash
Write-Output ('probe exit=' + $exit2)
Write-Output ('run1=' + $h1)
Write-Output ('run2=' + $h2)
Write-Output ('M4-PROBE2 ' + $(if ($exit2 -eq 0) { 'PASS' } else { 'FAIL' }) + ' exit=' + $exit2)
Write-Output ('M4-DETERMINISM ' + $(if ($h1 -eq $h2) { 'PASS' } else { 'FAIL' }) + ' byte-identical=' + ($h1 -eq $h2))

Step 'transcript head (the record the host diffs against the fixture)'
Get-Content $run1 -TotalCount 6 | ForEach-Object { Write-Output $_ }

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
if (Test-Path $cppInf) {
    $restoreOut = & $devcon install $cppInf $hwid 2>&1 | Out-String
    Write-Output $restoreOut
    Write-Output ('devcon install (cpp) exit=' + $LASTEXITCODE)
    Start-Sleep -Seconds 3
    $restored = & pnputil.exe /enum-devices /instanceid $instance 2>&1 | Out-String
    Write-Output $restored
    $restoredSha = LoadedModuleSha
    $restoredOk = ($restored -match '(?i)Status:\s*Started') -and ($restoredSha -eq $cppSha)
    Write-Output ('M4-RESTORE ' + $(if ($restoredOk) { 'PASS' } else { 'FAIL' }) + ' started=' + ($restored -match '(?i)Status:\s*Started') + ' cpp module restored=' + ($restoredSha -eq $cppSha))
} else {
    Write-Output ('M4-RESTORE SKIP baseline package not staged at ' + $cppInf)
}

Step 'verdict'
$ok = ($addRc -eq 0) -and $started -and $isRust -and ($exit1 -eq 0) -and ($exit2 -eq 0) -and ($h1 -eq $h2) -and $restoredOk
if ($ok) { Write-Output 'VERDICT=PASS' } else { Write-Output 'VERDICT=FAIL' }
Step 'done'
