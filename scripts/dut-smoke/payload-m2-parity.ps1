<#
    M2 parity-baseline payload (PLAN.md section 3, M2).

    Staged into C:\ProgramData\hermes-lc\m2\ and started as NT AUTHORITY\SYSTEM by
    scripts/dut-smoke/run-lc.sh. Stage the probe first:

        cargo build --release -p htsvsp-probe      # from rust/
        mkdir -p '\\192.168.1.33\C$\ProgramData\hermes-lc\m2'
        cp rust/target/release/htsvsp-probe.exe \
           '\\192.168.1.33\C$\ProgramData\hermes-lc\m2\'

    It is read-only with respect to the driver package (no install, no remove, no
    reboot). It sends the parity matrix's IOCTL cases twice and prints:

      * the environment and the identity of the driver module that answers,
        so the transcript can be attributed (docs/rust-conversion/parity/README.md),
      * both transcript hashes and whether they are identical,
      * the first lines of the transcript, and a final verdict.

    The transcript itself is written next to this script on the guest and copied
    back with the run log.
#>
$ErrorActionPreference = 'Continue'
$base = 'C:\ProgramData\hermes-lc\m2'
$exe = Join-Path $base 'htsvsp-probe.exe'
function Step([string]$name) { Write-Output ''; Write-Output ('=== ' + $name + ' ===') }

Step 'environment'
$os = Get-CimInstance Win32_OperatingSystem
Write-Output ('time=' + (Get-Date -Format o))
Write-Output ('host=' + $env:COMPUTERNAME + ' user=' + $env:USERNAME)
Write-Output ('os=' + $os.Caption + ' build=' + $os.BuildNumber)
Write-Output ('probe=' + $exe + ' sha256=' + (Get-FileHash $exe -Algorithm SHA256).Hash)

Step 'device'
$dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
if ($dev) { Write-Output ('devnode=' + $dev.Status + '/' + $dev.Problem + ' friendly=' + $dev.FriendlyName) }
else { Write-Output 'ROOT\PORTS\0000 MISSING'; exit 2 }
$port = (Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue).
    PSObject.Properties | Where-Object { $_.Name -notlike 'PS*' } | Select-Object -First 1
if (-not $port) { Write-Output 'SERIALCOMM has no entry'; exit 3 }
Write-Output ('serialcomm=' + $port.Name + ' -> ' + $port.Value)

Step 'loaded driver module'
$found = $false
foreach ($p in (Get-Process -Name WUDFHost -ErrorAction SilentlyContinue)) {
    try {
        foreach ($m in $p.Modules) {
            if ($m.ModuleName -eq 'htsvsp.dll') {
                $found = $true
                Write-Output ('pid=' + $p.Id + ' path=' + $m.FileName)
                Write-Output ('version=' + $m.FileVersionInfo.FileVersion + ' sha256=' + (Get-FileHash $m.FileName -Algorithm SHA256).Hash)
            }
        }
    } catch { Write-Output ('pid ' + $p.Id + ' modules unreadable: ' + $_.Exception.Message) }
}
if (-not $found) { Write-Output 'htsvsp.dll is not loaded in any WUDFHost'; exit 4 }

Step 'run 1'
$run1 = Join-Path $base 'baseline-ioctl.run1.json'
$meta1 = Join-Path $base 'baseline-ioctl.run1.meta.json'
& $exe --port $port.Value --out $run1 --meta-out $meta1
$exit1 = $LASTEXITCODE
Write-Output ('exit=' + $exit1)

Step 'run 2'
$run2 = Join-Path $base 'baseline-ioctl.run2.json'
$meta2 = Join-Path $base 'baseline-ioctl.run2.meta.json'
& $exe --port $port.Value --out $run2 --meta-out $meta2
$exit2 = $LASTEXITCODE
Write-Output ('exit=' + $exit2)

Step 'determinism'
$h1 = (Get-FileHash $run1 -Algorithm SHA256).Hash
$h2 = (Get-FileHash $run2 -Algorithm SHA256).Hash
Write-Output ('run1 sha256=' + $h1)
Write-Output ('run2 sha256=' + $h2)
if ($h1 -eq $h2) { Write-Output 'BYTE-IDENTICAL=PASS' } else { Write-Output 'BYTE-IDENTICAL=FAIL' }

Step 'transcript head'
Get-Content $run1 -TotalCount 12 | ForEach-Object { Write-Output $_ }

Step 'verdict'
$ok = ($exit1 -eq 0) -and ($exit2 -eq 0) -and ($h1 -eq $h2)
if ($ok) { Write-Output 'VERDICT=PASS' } else { Write-Output 'VERDICT=FAIL' }
Step 'done'
