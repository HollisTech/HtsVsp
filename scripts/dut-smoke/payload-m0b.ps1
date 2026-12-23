<#
    M0b DUT payload (PLAN.md section 3, M0b).

    Staged into C:\ProgramData\hermes-lc\m0b\ and started as NT AUTHORITY\SYSTEM by
    scripts/dut-smoke/run-lc.sh. It answers the M0b install gate with the package the
    framework built (build.ps1 -buildSystem cargo), using the shipped INF and the
    shipped hardware id UMDF\HtsVsp - not a renamed test INF:

      1. records the guest facts (OS, testsigning, the package's hashes),
      2. trusts the WDRLocalTestCert that cargo-wdk signs with,
      3. records the pre-state: which package the device is bound to,
      4. removes the existing device instance, so the Rust package is the one that
         gets installed rather than "already installed, nothing to do",
      5. installs with pnputil /add-driver <rust inf> /install,
      6. proves: pnputil shows the device Started, WUDFHost maps the DLL,
         vspControl --listDevices finds it,
      7. uninstalls (delete-driver /uninstall /force) and proves nothing is left,
      8. restores the C++ baseline package and proves the device is Started again,
         so the DUT is left exactly as it was found.

    Every step prints to stdout; run-lc.sh copies the console back as the transcript.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m0b'
$rust = Join-Path $base 'rust'
$cpp = Join-Path $base 'cpp'
$hwid = 'UMDF\HtsVsp'

function Step([string]$name) {
    Write-Output ''
    Write-Output ('=== ' + $name + ' ===')
}

function Show-Device {
    param([string]$label)
    Write-Output ('--- device state: ' + $label)
    & pnputil.exe /enum-devices /deviceid $hwid 2>&1 | Write-Output
}

function Find-HtsvspDriverPackage {
    # pnputil /enum-drivers blocks: "Published Name: oemNN.inf" ... "Original Name: htsvsp.inf"
    $text = & pnputil.exe /enum-drivers 2>&1 | Out-String
    $packages = @()
    foreach ($block in ($text -split "`r?`n`r?`n")) {
        if ($block -match 'htsvsp\.inf') {
            $published = [regex]::Match($block, '(?im)^\s*Published Name:\s*(\S+)').Groups[1].Value
            $version = [regex]::Match($block, '(?im)^\s*Driver Version:\s*(.+?)\s*$').Groups[1].Value
            $provider = [regex]::Match($block, '(?im)^\s*Provider Name:\s*(.+?)\s*$').Groups[1].Value
            if ($published) {
                $packages += [pscustomobject]@{ Published = $published; Version = $version; Provider = $provider }
            }
        }
    }
    $packages
}

Step 'environment'
Write-Output ('time=' + (Get-Date -Format o))
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('os=' + $os.Caption + ' build ' + $os.BuildNumber)
Write-Output ('identity=' + [System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
& bcdedit /enum '{current}' 2>&1 | Select-String -Pattern 'testsigning|nointegritychecks' | Write-Output

Step 'package under test (rust - built by build.ps1 -buildSystem cargo)'
Get-ChildItem $rust -File | Sort-Object Name | ForEach-Object {
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
    Write-Output ('{0,-24} {1,9} bytes  sha256={2}' -f $_.Name, $_.Length, $hash.Substring(0, 32))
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

Step 'pre-state'
Show-Device 'before'
Write-Output '--- driver packages in the store that carry htsvsp.inf:'
Find-HtsvspDriverPackage | ForEach-Object { Write-Output ("  {0}  {1}  {2}" -f $_.Published, $_.Version, $_.Provider) }

Step 'remove the existing device instance so the rust package is what gets installed'
$existing = @(Get-PnpDevice -HardwareId $hwid -ErrorAction SilentlyContinue)
if ($existing.Count -eq 0) {
    Write-Output 'no existing UMDF\HtsVsp device instance'
} else {
    foreach ($dev in $existing) {
        Write-Output ('removing ' + $dev.InstanceId + ' (' + $dev.Status + ')')
        & pnputil.exe /remove-device $dev.InstanceId 2>&1 | Write-Output
    }
}
Start-Sleep -Seconds 2
Show-Device 'after remove-device'

Step 'install the rust package'
$rustInf = Join-Path $rust 'htsvsp.inf'
$addOut = & pnputil.exe /add-driver $rustInf /install 2>&1 | Out-String
$addRc = $LASTEXITCODE
Write-Output $addOut
Write-Output ('pnputil /add-driver ... /install exit=' + $addRc)

Step 'verify: installed, Started, discovered'
$installOk = $false
if ($addRc -eq 0 -or $addRc -eq 259) { $installOk = $true }
Write-Output ('M0B-INSTALL ' + $(if ($installOk) { 'PASS' } else { 'FAIL' }) + ' pnputil exit=' + $addRc)

$after = & pnputil.exe /enum-devices /deviceid $hwid 2>&1 | Out-String
Write-Output $after
$started = $after -match '(?i)Status:\s*Started'
Write-Output ('M0B-STARTED ' + $(if ($started) { 'PASS' } else { 'FAIL' }) + ' device status Started=' + $started)

$hosts = @(Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)
Write-Output ('WUDFHost count=' + $hosts.Count)
$mapped = $false
foreach ($host_ in $hosts) {
    try {
        foreach ($m in $host_.Modules) {
            if ($m.ModuleName -match '(?i)^htsvsp\.dll$') {
                $mapped = $true
                Write-Output ('WUDFHost pid ' + $host_.Id + ' maps ' + $m.FileName)
            }
        }
    } catch { }
}
Write-Output ('M0B-HOSTLOAD ' + $(if ($mapped) { 'PASS' } else { 'FAIL' }) + ' WUDFHost maps htsvsp.dll=' + $mapped)

$vspControl = Join-Path $rust 'vspControl.exe'
if (Test-Path $vspControl) {
    Write-Output '--- vspControl --listDevices'
    $listOut = & $vspControl --listDevices 2>&1 | Out-String
    Write-Output $listOut
    Write-Output ('M0B-LISTDEVICES ' + $(if ($listOut -match '(?i)htsvsp|com\d+') { 'PASS' } else { 'FAIL' }))
} else {
    Write-Output 'M0B-LISTDEVICES SKIP vspControl.exe not staged'
}

Step 'uninstall the rust package'
# Delete exactly the package this run added - pnputil reports it as
# "Published Name: oemNN.inf". Falling back to "any Hollis package" would risk
# deleting the C++ baseline's package, which carries the same original name.
$published = [regex]::Match($addOut, '(?im)Published Name:\s*(\S+\.inf)').Groups[1].Value
if (-not $published) {
    $published = (@(Find-HtsvspDriverPackage | Where-Object { $_.Provider -match 'Hollis' }) | Select-Object -First 1).Published
}
if ($published) {
    Write-Output ('deleting driver package ' + $published)
    & pnputil.exe /delete-driver $published /uninstall /force 2>&1 | Write-Output
    Write-Output ('pnputil /delete-driver exit=' + $LASTEXITCODE)
} else {
    Write-Output 'no htsvsp.inf package found to delete'
}
Start-Sleep -Seconds 2
$post = & pnputil.exe /enum-devices /deviceid $hwid 2>&1 | Out-String
Write-Output $post
$stillInStore = @(Find-HtsvspDriverPackage | Where-Object { $_.Published -eq $published }).Count
$gone = (-not ($post -match '(?i)UMDF\\HtsVsp')) -and ($stillInStore -eq 0)
Write-Output ('M0B-UNINSTALL ' + $(if ($gone) { 'PASS' } else { 'FAIL' }) + ' device gone=' + (-not ($post -match '(?i)UMDF\\HtsVsp')) + ' package gone=' + ($stillInStore -eq 0))

Step 'restore the C++ baseline package'
$cppInf = Join-Path $cpp 'htsvsp.inf'
if (Test-Path $cppInf) {
    $restoreOut = & pnputil.exe /add-driver $cppInf /install 2>&1 | Out-String
    Write-Output $restoreOut
    Write-Output ('pnputil /add-driver (cpp) exit=' + $LASTEXITCODE)
    Start-Sleep -Seconds 2
    $restored = & pnputil.exe /enum-devices /deviceid $hwid 2>&1 | Out-String
    Write-Output $restored
    Write-Output ('M0B-RESTORE ' + $(if ($restored -match '(?i)Status:\s*Started') { 'PASS' } else { 'FAIL' }))
} else {
    Write-Output ('M0B-RESTORE FAIL baseline package not staged at ' + $cppInf)
}

Write-Output ''
Write-Output '=== done ==='
