[CmdletBinding()]
param(
    [string] $LogDir = 'C:\ProgramData\hermes-dut',
    [string] $ProofInf = ''
)
$ErrorActionPreference = 'SilentlyContinue'
$outFile = Join-Path $LogDir 'uac-proof.txt'
$doneFile = Join-Path $LogDir 'uac-proof.done'
# The test user's own TEMP is unconditionally writable; the shared log directory is not (it is
# created by SYSTEM under ProgramData). Write both, so a permission problem cannot hide progress.
$tempOut = Join-Path $env:TEMP 'uac-proof.txt'
$tempDone = Join-Path $env:TEMP 'uac-proof.done'
foreach ($p in $outFile, $doneFile, $tempOut, $tempDone) {
    if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue }
}

function Add-Line {
    param([string] $Text)
    $stamp = '+{0,3}s ' -f [int] $script:ProofClock.Elapsed.TotalSeconds
    $line = $stamp + $Text
    Add-Content -LiteralPath $tempOut -Value $line -Encoding ASCII -ErrorAction SilentlyContinue
    Add-Content -LiteralPath $outFile -Value $line -Encoding ASCII -ErrorAction SilentlyContinue
}
function Invoke-Privileged {
    param([string] $Name, [string] $Exe, [string[]] $Va)
    $text = (& $Exe @Va 2>&1) -join "`n"
    $rc = $LASTEXITCODE
    Add-Line ('OP ' + $Name + ' exit=' + $rc)
    foreach ($line in ($text -split "`n")) {
        if ($line.Trim().Length -gt 0) { Add-Line ('    ' + $line.TrimEnd()) }
    }
    Add-Line ''
    return $rc
}

$script:ProofClock = [Diagnostics.Stopwatch]::StartNew()
Add-Line ('PROOF_START ' + (Get-Date).ToString('o'))
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($id)
Add-Line ('USER=' + $id.Name)
Add-Line ('SESSION_ID=' + (Get-Process -Id $PID).SessionId)
Add-Line ('IS_ADMIN=' + $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))
# Token evidence without whoami.exe /groups: that call resolves every group SID against the domain
# and stalled for ~8 minutes on this guest (NAT-isolated). The Administrators SID is in the token
# even when the token is filtered; IsInRole (above) is what distinguishes a filtered token, because
# UAC marks the group deny-only.
$adminSid = 'S-1-5-32-544'
$sidList = (@($id.Groups | ForEach-Object { $_.Value }) -join ',')
Add-Line ('TOKEN has-Administrators-SID=' + ($sidList -match [regex]::Escape($adminSid)))
Add-Line ('TOKEN group-count=' + (@($id.Groups).Count))
Add-Line ('UAC ' + ((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System') | ForEach-Object { 'EnableLUA=' + $_.EnableLUA + ' ConsentPromptBehaviorAdmin=' + $_.ConsentPromptBehaviorAdmin + ' PromptOnSecureDesktop=' + $_.PromptOnSecureDesktop }))
Add-Line ('CONSENT_PROC_AT_START=' + (@(Get-Process consent -ErrorAction SilentlyContinue).Count))
Add-Line ''

$failures = 0
# 1. HKLM write
if ((Invoke-Privileged 'registry-write' 'reg.exe' @('add', 'HKLM\SOFTWARE\HermesDut\Proof', '/v', 'Marker', '/t', 'REG_SZ', '/d', (Get-Date).ToString('o'), '/f')) -ne 0) { $failures++ }
Start-Sleep -Milliseconds 400
# 2. service create/delete (SCM write)
if ((Invoke-Privileged 'service-create' 'sc.exe' @('create', 'HermesUacProof', 'binPath=', 'C:\Windows\System32\cmd.exe', 'start=', 'demand')) -ne 0) { $failures++ }
Start-Sleep -Milliseconds 400
if ((Invoke-Privileged 'service-delete' 'sc.exe' @('delete', 'HermesUacProof')) -ne 0) { $failures++ }
Start-Sleep -Milliseconds 400
# 3. the operation the card names: driver package install
$storeBefore = @([regex]::Matches(((& pnputil.exe /enum-drivers) -join "`n"), 'Published Name:\s+(\S+)') | ForEach-Object { $_.Groups[1].Value })
Add-Line ('STORE_BEFORE count=' + $storeBefore.Count)
$installRc = Invoke-Privileged 'add-driver-install' 'pnputil.exe' @('/add-driver', $ProofInf, '/install')
if ($installRc -ne 0) { $failures++ }
$storeAfter = @([regex]::Matches(((& pnputil.exe /enum-drivers) -join "`n"), 'Published Name:\s+(\S+)') | ForEach-Object { $_.Groups[1].Value })
$added = @($storeAfter | Where-Object { $storeBefore -notcontains $_ })
Add-Line ('STORE_AFTER count=' + $storeAfter.Count + ' added=' + ($added -join ','))
if ($added.Count -lt 1) {
    Add-Line 'CHECK driver package was not added to the store'
    $failures++
} else {
    Add-Line 'CHECK driver package added to the store'
}
Add-Line ''
# 4. device must be untouched by the proof install
$dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000'
Add-Line ('DEVICE ROOT\PORTS\0000 status=' + $dev.Status + ' problem=' + $dev.Problem)
Add-Line ('DEVICE serialcomm=' + (@((Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM').PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' } | ForEach-Object { $_.Name + '=' + $_.Value }) -join ','))
Add-Line ''
# 5. remove what we added so the DUT is left exactly as found (privileged delete too)
foreach ($name in $added) {
    if ((Invoke-Privileged ('delete-driver ' + $name) 'pnputil.exe' @('/delete-driver', $name, '/force')) -ne 0) { $failures++ }
}
$storeFinal = @([regex]::Matches(((& pnputil.exe /enum-drivers) -join "`n"), 'Published Name:\s+(\S+)') | ForEach-Object { $_.Groups[1].Value })
Add-Line ('STORE_FINAL count=' + $storeFinal.Count + ' :: ' + ($storeFinal -join ','))
Add-Line ('CONSENT_PROC_AT_END=' + (@(Get-Process consent -ErrorAction SilentlyContinue).Count))
Add-Line ('RESULT failures=' + $failures)
Add-Line ('PROOF_END ' + (Get-Date).ToString('o'))
Set-Content -LiteralPath $tempDone -Value ('failures=' + $failures) -Encoding ASCII -ErrorAction SilentlyContinue
Set-Content -LiteralPath $doneFile -Value ('failures=' + $failures) -Encoding ASCII -ErrorAction SilentlyContinue
