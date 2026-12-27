<#
    M8 DUT payload (PLAN.md section 3, M8 - parity sign-off and retirement of the C++
    driver).

    Staged into C:\ProgramData\hermes-lc\m8\ by scripts/dut-smoke/stage-m8.sh and started
    as NT AUTHORITY\SYSTEM by scripts/dut-smoke/run-lc.sh.

    What this run has to prove, and nothing else:

      * **M8-CLEAN** - the guest starts from no htsvsp package and no htsvsp devnode at
        all. M8's first definition of done is the parity matrix "on a clean install of the
        Rust package (not an upgrade over the C++ one)", so the purge is a gate, not
        housekeeping: if a package survives the purge the install is not clean and the
        run fails.
      * **M8-PROBE1 / M8-PROBE2 / M8-DETERMINISM** - the 44-record matrix, twice, from
        the Rust driver alone. There is no C++ package staged: the fixture
        (`docs/rust-conversion/parity/baseline-ioctl.json`) is the baseline, which is what
        retiring the C++ driver means. The per-case diff runs on the host with
        `scripts/parity/compare_run.py`.
      * **M8-HOSTLOAD** - the module answering requests is the DLL that was staged, by
        sha256, not by the version the devnode advertises.
      * **M8-CLEANUP** - uninstall leaves no devnode and no store package behind. Nothing
        is restored afterwards: the C++ package is retired, so "as it found it" is now
        "nothing installed".

    Traps this payload inherits from the M3-M7 runs: the packages carry the same DriverVer
    for the same hardware id, so a surviving package makes `pnputil /add-driver /install`
    answer "up-to-date on device" and bind nothing; and a stale WUDFHost keeps the previous
    build's DLL mapped, so hosts are killed before install and before the identity check.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m8'
$rust = Join-Path $base 'rust'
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
Write-Output ('staged rust dll sha256=' + $stagedSha)
Select-String -Path (Join-Path $rust 'htsvsp.inf') -Pattern '^\s*DriverVer' | ForEach-Object { Write-Output ('staged inf ' + $_.Line.Trim()) }
Write-Output ('C++ package staged alongside: ' + (Test-Path (Join-Path $base 'cpp')))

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
$loadedSha = LoadedModuleSha
$isRust = $loadedSha -eq $stagedSha
Write-Output ('M8-HOSTLOAD ' + $(if ($isRust) { 'PASS' } else { 'FAIL' }) + ' loaded is the staged rust dll=' + $isRust +
    ' (staged ' + $stagedSha.Substring(0, 12) + ' loaded ' + $(if ($loadedSha) { $loadedSha.Substring(0, 12) } else { 'none' }) + ')')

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
$ok = $clean -and ($addRc -eq 0) -and $started -and $isRust -and ($exit1 -eq 0) -and ($exit2 -eq 0) -and ($h1 -eq $h2) -and $cleanup
if ($ok) { Write-Output 'VERDICT=PASS' } else { Write-Output 'VERDICT=FAIL' }
Step 'done'
