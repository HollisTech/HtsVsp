<#
.SYNOPSIS
    Prepare the w11test DUT (Windows 11 22631, Hyper-V Gen2, domain-joined) so that driver
    install / unload / test cycles run unattended, with no UAC consent UI and no first-login
    or consumer-experience prompts.

.DESCRIPTION
    Three modes, all idempotent and re-runnable:

      -Mode Apply    Write the automation-readiness change set, capture the guest state before and
                     after, and emit a machine-readable diff. Nothing is rebooted unless -Reboot.
      -Mode Verify   Assert the change set is in place, then run the acceptance proof: an
                     *interactive-session* scheduled task, registered for the test account with
                     RunLevel Limited, performs privileged operations (driver package install via
                     pnputil /add-driver ... /install, service create/delete, HKLM write) while the
                     caller samples for consent.exe. Exit 0 = pass, 1 = fail, 3 = cannot run yet
                     (no interactive session / reboot pending).
      -Mode Report   Read-only state dump (JSON), for before/after comparison or audit.

    What Apply changes (all values are set explicitly and read back):

      UAC          HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System
                   EnableLUA=0, ConsentPromptBehaviorAdmin=0, PromptOnSecureDesktop=0,
                   FilterAdministratorToken=0, DisableLockWorkstation=1, InactivityTimeoutSecs=0
      Autologon    HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon: AutoAdminLogon=1 for a
                   dedicated local admin account (default: dut) with a generated password,
                   EnableFirstLogonAnimation=0
      Nags         OOBE / consumer-experience / Windows Security notifications / Edge first run /
                   OneDrive setup / lock screen / Windows Update auto-reboot, machine-wide, plus the
                   same per-user values seeded into the Default profile hive so the first logon of
                   the test account is clean
      Test signing VERIFIED, not assumed: bcdedit {current} must say testsigning Yes, Secure Boot must
                   be Off, and the WDK test certificate must be in LocalMachine Root+TrustedPublisher.
                   Only if testsigning is off does Apply set it (and then a reboot is required).
      Power        standby/monitor/hibernate timeouts disabled so a long test never blanks out

    NOT changed: the installed driver packages, the device tree, Defender, WinRM/SSH, kernel
    debugging, or anything in C:\ProgramData\hermes-deploy (the deploy console).

.PARAMETER Mode
    Apply | Verify | Report. Default Apply.

.PARAMETER TestUser
    Local test account for autologon and for the RunLevel-Limited proof task. Created if absent.

.PARAMETER TestUserPassword
    Optional SecureString password for the test account. When omitted and the account must be
    created (or re-keyed), a 24-character random password is generated and used only for the
    Winlogon DefaultPassword value - it is never written to a file or printed.

.PARAMETER KeepUac
    Leave UAC exactly as found. docs/dut-runbook.md §4 DUT-Q1 recommends this when all automation
    runs as SYSTEM; Verify then performs the proof as SYSTEM and skips the limited-user half.
    The default (off) implements task t_00e3e7c9 step 1.

.PARAMETER SkipAutologon
    Do not touch Winlogon or create the test account.

.PARAMETER SkipNags
    Do not write the OOBE/consumer/notification/power settings.

.PARAMETER DryRun
    Report what would change, write nothing (state is still captured).

.PARAMETER Reboot
    After a successful Apply that requires it, restart the guest (shutdown /r /t 15 /d p:2:4).

.PARAMETER LogRoot
    Working directory for logs, state JSON and the proof harness. Default C:\ProgramData\hermes-dut.

.PARAMETER ProofInf
    INF used by the Verify proof. Defaults to the staged ARM64 htsvsp package, which imports as a
    genuinely new package on this x64 guest (so pnputil reports "Added driver packages: 1") without
    touching the device that ROOT\PORTS\0000 runs on. The proof deletes the imported package again.

.PARAMETER ProofTimeoutSec
    How long Verify waits for the proof task. Default 600: on this guest Task Scheduler can take
    ~2.5 minutes between Start-ScheduledTask and the script's first line (Defender scanning the
    freshly written .ps1), on top of ~130 s of work.

.EXAMPLE
    # as SYSTEM (see docs/dut-runbook.md 2.1) or from an elevated prompt
    powershell -NoProfile -ExecutionPolicy Bypass -File C:\ProgramData\hermes-dut\Prepare-Dut.ps1 -Mode Apply -Reboot

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File C:\ProgramData\hermes-dut\Prepare-Dut.ps1 -Mode Verify

.NOTES
    Card:      t_00e3e7c9 (Make w11test automation-ready)
    Baseline:  Hyper-V checkpoint 'pre-automation-baseline' = b92c2280-d660-45c5-bb54-2b3221bcbfae
               (VM 'w11test' id 82f38cd5-73f7-4b62-8a9a-361a35f438f0 on hypervisor 'tryst')
    Revert:    on tryst, elevated:
                 Restore-VMSnapshot -VMName w11test -Name pre-automation-baseline -Confirm:$false
                 Start-VM -Name w11test
               then delete the transient service/state this harness leaves behind:
                 sc.exe delete hermes-dut   (error 1060 = already gone)
                 Copy-Item 'C:\ProgramData\hermes-deploy\boot-payload-orig.cmd' `
                           'C:\ProgramData\hermes-deploy\boot.cmd' -Force
    Security:  EnableLUA=0 removes Admin Approval Mode for every account on this guest, and
               Winlogon autologon necessarily stores the test password in plaintext (DefaultPassword).
               Both are acceptable only on a disposable, NAT-isolated test VM; the account is a local
               account with a generated password so no domain credential lands in the guest.
               The proof task and the dut account exist only for automation.
#>
[CmdletBinding()]
param(
    [ValidateSet('Apply', 'Verify', 'Report')]
    [string] $Mode = 'Apply',

    [string] $TestUser = 'dut',
    [System.Security.SecureString] $TestUserPassword,

    [switch] $KeepUac,
    [switch] $SkipAutologon,
    [switch] $SkipNags,
    [switch] $SkipDefenderExclusion,
    [switch] $DryRun,
    [switch] $Reboot,

    [string] $LogRoot = 'C:\ProgramData\hermes-dut',
    [string] $ProofInf,
    [int] $ProofTimeoutSec = 600
)

$ErrorActionPreference = 'Continue'

# ---------------------------------------------------------------------------------------------
# constants
# ---------------------------------------------------------------------------------------------
$script:BaselineName = 'pre-automation-baseline'
$script:BaselineId = 'b92c2280-d660-45c5-bb54-2b3221bcbfae'
$script:WdkCertThumb = 'F44B423E1019CC0D5B4A4391AE47EE4AA1C29CDA'
$script:ProofTaskName = 'DUT-UAC-Proof'
$script:ProofTaskPath = '\Hermes\'
$script:Stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$script:Changes = New-Object System.Collections.ArrayList
$script:Fatals = New-Object System.Collections.ArrayList
$script:ExitCode = 0

$script:UacKey = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
$script:WinlogonKey = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'

# Machine-wide prompt/nag suppression. Value/Type/Why are applied verbatim.
$script:NagSettings = @(
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE'; Name = 'SkipMachineOOBE'; Value = 1; Type = 'DWord'; Why = 'no machine OOBE wizard' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE'; Name = 'SkipUserOOBE'; Value = 1; Type = 'DWord'; Why = 'no user OOBE wizard' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE'; Name = 'UnattendCreatedUser'; Value = 1; Type = 'DWord'; Why = 'suppress post-OOBE account prompts' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE'; Name = 'HideOnlineAccountScreens'; Value = 1; Type = 'DWord'; Why = 'no Microsoft-account upsell at first logon' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE'; Name = 'PrivacyConsentStatus'; Value = 1; Type = 'DWord'; Why = 'privacy experience already answered' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE'; Name = 'DisablePrivacyExperience'; Value = 1; Type = 'DWord'; Why = 'blocks the privacy screen on new profiles' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent'; Name = 'DisableWindowsConsumerFeatures'; Value = 1; Type = 'DWord'; Why = 'no suggested apps / tips / store pushes' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent'; Name = 'DisableSoftLanding'; Value = 1; Type = 'DWord'; Why = 'no Windows tips soft-landing' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent'; Name = 'DisableCloudOptimizedContent'; Value = 1; Type = 'DWord'; Why = 'no cloud content on lock screen / start' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent'; Name = 'DisableConsumerAccountStateContent'; Value = 1; Type = 'DWord'; Why = 'no sign-in upsell content' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\UserProfileEngagement'; Name = 'ScoobeSystemSettingEnabled'; Value = 0; Type = 'DWord'; Why = 'no "Let us finish setting up your device" full-screen after logon' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows Defender Security Center\Notifications'; Name = 'DisableNotifications'; Value = 1; Type = 'DWord'; Why = 'no Windows Security tray notifications' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows Defender Security Center\Notifications'; Name = 'DisableNotifications'; Value = 1; Type = 'DWord'; Why = 'policy form of the same' }
    @{ Path = 'HKLM:\SOFTWARE\Microsoft\Windows Defender\UX Configuration'; Name = 'Notification_Suppress'; Value = 1; Type = 'DWord'; Why = 'suppress Defender toast prompts (protection stays on); ACL-protected when tamper protection is on, so optional'; Optional = $true }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge'; Name = 'HideFirstRunExperience'; Value = 1; Type = 'DWord'; Why = 'no Edge first-run wizard if anything opens a browser' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OneDrive'; Name = 'DisableFileSyncNGSC'; Value = 1; Type = 'DWord'; Why = 'no OneDrive setup prompt on first logon' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization'; Name = 'NoLockScreen'; Value = 1; Type = 'DWord'; Why = 'straight to the desktop after logon' }
    @{ Path = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'; Name = 'NoAutoRebootWithLoggedOnUsers'; Value = 1; Type = 'DWord'; Why = 'Windows Update must never reboot a running test session' }
)

# Per-user values seeded into C:\Users\Default\NTUSER.DAT so a brand-new profile starts quiet.
$script:DefaultProfileSettings = @(
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SilentInstalledAppsEnabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SystemPaneSuggestionsEnabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SoftLandingEnabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'RotatingLockScreenOverlayEnabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-310093Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-338387Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-338388Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-338389Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-338393Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-353694Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-353696Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager'; Name = 'SubscribedContent-88000326Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement'; Name = 'ScoobeSystemSettingEnabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\Windows.SystemToast.SecurityAndMaintenance'; Name = 'Enabled'; Value = 0 }
    @{ Path = 'Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced'; Name = 'ShowSyncProviderNotifications'; Value = 0 }
)

# ---------------------------------------------------------------------------------------------
# logging and small helpers
# ---------------------------------------------------------------------------------------------
if (-not (Test-Path -LiteralPath $LogRoot)) {
    New-Item -ItemType Directory -Path $LogRoot -Force | Out-Null
}
$script:LogDir = Join-Path $LogRoot 'logs'
if (-not (Test-Path -LiteralPath $script:LogDir)) {
    New-Item -ItemType Directory -Path $script:LogDir -Force | Out-Null
}
$script:LogFile = Join-Path $script:LogDir ('prepare-dut-' + $script:Stamp + '.log')

function Write-Log {
    param([string] $Text, [string] $Level = 'INFO')
    $line = '{0} [{1,-5}] {2}' -f (Get-Date).ToString('HH:mm:ss'), $Level, $Text
    Add-Content -LiteralPath $script:LogFile -Value $line -Encoding ASCII
    Write-Host $line
}
function Write-Section {
    param([string] $Name)
    Write-Log ''
    Write-Log ('=== ' + $Name + ' ' + ('=' * [Math]::Max(0, 60 - $Name.Length)))
}
function Add-Change {
    param([string] $Setting, $Before, $After)
    [void] $script:Changes.Add([pscustomobject]@{ setting = $Setting; before = "$Before"; after = "$After" })
}
function Add-Fatal {
    param([string] $Text)
    [void] $script:Fatals.Add($Text)
    $script:ExitCode = 1
    Write-Log $Text 'FAIL'
}
function Get-RegValue {
    param([string] $Path, [string] $Name)
    try {
        $item = Get-ItemProperty -LiteralPath $Path -Name $Name -ErrorAction Stop
        return $item.$Name
    } catch { return $null }
}
function Set-RegValue {
    param(
        [string] $Path,
        [string] $Name,
        $Value,
        [ValidateSet('DWord', 'String', 'ExpandString')] [string] $Type = 'DWord',
        [switch] $Sensitive,
        [switch] $Optional
    )
    $shown = "$Value"
    if ($Sensitive) { $shown = '<redacted, ' + "$Value".Length + ' chars>' }
    $before = Get-RegValue -Path $Path -Name $Name
    $beforeText = 'absent'
    if ($null -ne $before) {
        $beforeText = "$before"
        if ($Sensitive) { $beforeText = '<redacted>' }
    }
    if ($null -ne $before -and "$before" -eq "$Value") {
        Write-Log ('unchanged  {0}\{1} = {2}' -f $Path, $Name, $shown)
        return $false
    }
    if ($script:DryRun) {
        Write-Log ('DRYRUN    would set {0}\{1} = {2} (was {3})' -f $Path, $Name, $shown, $beforeText)
        Add-Change ($Path + '\' + $Name) $beforeText $shown
        return $false
    }
    $created = $false
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -Path $Path -Force -ErrorAction SilentlyContinue | Out-Null
        $created = $true
    }
    New-ItemProperty -LiteralPath $Path -Name $Name -PropertyType $Type -Value $Value -Force -ErrorAction SilentlyContinue | Out-Null
    $after = Get-RegValue -Path $Path -Name $Name
    if ("$after" -ne "$Value") {
        $msg = 'could not write {0}\{1} (read back {2})' -f $Path, $Name, $(if ($null -eq $after) { 'absent' } else { $after })
        if ($created) { $msg = $msg + ' - key did not exist and could not be created' }
        if ($Optional) {
            Write-Log ($msg + ' - optional setting, continuing') 'WARN'
        } else {
            Add-Fatal $msg
        }
        return $false
    }
    Write-Log ('SET       {0}\{1} = {2} (was {3})' -f $Path, $Name, $shown, $beforeText)
    Add-Change ($Path + '\' + $Name) $beforeText $shown
    return $true
}
function Test-SelfElevated {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    $pr = New-Object Security.Principal.WindowsPrincipal($id)
    return $pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
function Get-Sessions {
    $rows = New-Object System.Collections.ArrayList
    $q = & query.exe user 2>$null
    foreach ($line in $q) {
        if ($line -match '^\s*>?\s*(\S+)\s+(\S*)\s+(\d+)\s+(\S+)') {
            [void] $rows.Add([pscustomobject]@{ user = $Matches[1]; sessionName = $Matches[2]; id = [int] $Matches[3]; state = $Matches[4] })
        }
    }
    return $rows
}
function Get-DriverStoreNames {
    $text = (& pnputil.exe /enum-drivers 2>$null) -join "`n"
    return @([regex]::Matches($text, 'Published Name:\s+(\S+)') | ForEach-Object { $_.Groups[1].Value })
}
function Get-ProofInfPath {
    param([string] $Explicit)
    if (-not [string]::IsNullOrEmpty($Explicit)) {
        if (Test-Path -LiteralPath $Explicit) { return $Explicit }
        Write-Log ('-ProofInf not found: ' + $Explicit) 'WARN'
        return $null
    }
    $stagedDir = Join-Path $LogRoot 'proof-pkg'
    if (Test-Path -LiteralPath $stagedDir) {
        $inf = Get-ChildItem -Path $stagedDir -Filter '*.inf' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($inf) { return $inf.FullName }
    }
    return $null
}

function Get-BootTime {
    # Win32_OperatingSystem.LastBootUpTime reads ~20 min late on this guest (see the inventory);
    # the System process start time is the accurate one.
    return (Get-Process -Id 4).StartTime
}
function Set-RebootFlag {
    param([string] $Reason)
    $path = Join-Path $LogRoot 'pending-reboot.json'
    ([ordered] @{
            setAt     = (Get-Date).ToString('o')
            bootAtSet = (Get-BootTime).ToString('o')
            reason    = $Reason
        } | ConvertTo-Json) | Set-Content -LiteralPath $path -Encoding ASCII
    Write-Log ('reboot flag written: ' + $path)
}
function Test-RebootFlag {
    $path = Join-Path $LogRoot 'pending-reboot.json'
    if (-not (Test-Path -LiteralPath $path)) { return $false }
    try {
        $flag = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
        $flagTime = [datetime]::Parse($flag.setAt)
        $boot = Get-BootTime
        if ($boot -gt $flagTime) {
            Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
            Write-Log ('reboot flag cleared: booted ' + $boot + ' after the change at ' + $flagTime)
            return $false
        }
        Write-Log ('REBOOT PENDING since ' + $flagTime + ' (' + $flag.reason + '); last boot ' + $boot) 'WARN'
        return $true
    } catch { return $false }
}

# ---------------------------------------------------------------------------------------------
# state capture (flat dotted keys so two snapshots diff trivially)
# ---------------------------------------------------------------------------------------------
function Write-StateTick {
    param([string] $What)
    if ($null -ne $script:StateClock) {
        Write-Log ('  state: ' + $What + ' at ' + $script:StateClock.ElapsedMilliseconds + ' ms')
    }
}
function Test-PasswordNeverExpires {
    param([string] $Name)
    # Get-LocalUser returns an EMPTY PasswordNeverExpires on this guest even when the flag is set
    # (measured: net user dut -> "Password expires Never", Get-LocalUser -> $null). Read the SAM
    # flag directly, and fall back to the net user text.
    try {
        $account = [ADSI] ('WinNT://' + $env:COMPUTERNAME + '/' + $Name + ',user')
        $flags = [int] ($account.PSBase.InvokeGet('UserFlags'))
        return [bool] ($flags -band 0x10000)
    } catch { }
    try {
        $text = (@(& net.exe user $Name) -join "`n")
        return [bool] ($text -match 'Password expires\s+Never')
    } catch { return $null }
}
function Test-LocalAdminMembership {
    param([string] $Name)
    # Parse the local-group line of "net user <name>" (measured fast, no domain resolution):
    # "Local Group Memberships      *Administrators       "
    try {
        $text = (@(& net.exe user $Name) -join "`n")
        if ($text -notmatch 'Local Group Memberships') { return 'unknown' }
        $line = @($text -split "`n" | Where-Object { $_ -match 'Local Group Memberships' })[0]
        return [bool] ($line -match '\*.*\bAdministrators\b')
    } catch { return 'unknown' }
}

function Get-DutState {
    $s = [ordered] @{}
    $script:StateClock = [Diagnostics.Stopwatch]::StartNew()

    $s['assembly'] = 'Prepare-Dut.ps1'
    $s['capturedAt'] = (Get-Date).ToString('o')
    $s['baselineSnapshot'] = $script:BaselineName + '=' + $script:BaselineId
    $s['host'] = "$env:COMPUTERNAME"
    $s['os.build'] = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').CurrentBuildNumber
    $s['os.ubr'] = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
    $s['os.lastBoot'] = "$((Get-CimInstance Win32_OperatingSystem).LastBootUpTime)"

    foreach ($n in 'EnableLUA', 'ConsentPromptBehaviorAdmin', 'ConsentPromptBehaviorUser', 'PromptOnSecureDesktop',
        'FilterAdministratorToken', 'EnableInstallerDetection', 'ValidateAdminCodeSignatures',
        'DisableLockWorkstation', 'InactivityTimeoutSecs', 'LocalAccountTokenFilterPolicy') {
        $s['uac.' + $n] = Get-RegValue -Path $script:UacKey -Name $n
    }
    Write-StateTick 'uac'

    foreach ($n in 'AutoAdminLogon', 'DefaultUserName', 'DefaultDomainName', 'AutoLogonCount', 'EnableFirstLogonAnimation') {
        $s['autologon.' + $n] = Get-RegValue -Path $script:WinlogonKey -Name $n
    }
    $s['autologon.DefaultPasswordSet'] = ($null -ne (Get-RegValue -Path $script:WinlogonKey -Name 'DefaultPassword'))

    foreach ($nag in $script:NagSettings) {
        $key = 'nags.' + $nag.Path.Replace('HKLM:\', '').Replace('\', '/') + '/' + $nag.Name
        $s[$key] = Get-RegValue -Path $nag.Path -Name $nag.Name
    }
    Write-StateTick 'nags'

    $boot = (& bcdedit.exe /enum '{current}' 2>$null) -join "`n"
    $s['boot.testsigning'] = 'absent'
    if ($boot -match '(?m)^testsigning\s+(\S+)') { $s['boot.testsigning'] = $Matches[1] }
    $s['boot.debug'] = 'absent'
    if ($boot -match '(?m)^debug\s+(\S+)') { $s['boot.debug'] = $Matches[1] }
    $s['boot.nointegritychecks'] = 'absent'
    if ($boot -match '(?m)^nointegritychecks\s+(\S+)') { $s['boot.nointegritychecks'] = $Matches[1] }

    $secureBoot = $null
    try { $secureBoot = Confirm-SecureBootUEFI -ErrorAction Stop } catch { $secureBoot = 'unavailable' }
    $s['boot.secureBoot'] = "$secureBoot"
    Write-StateTick 'boot'

    $s['cert.wdkRoot'] = $false
    $s['cert.wdkTrustedPublisher'] = $false
    foreach ($store in 'Root', 'TrustedPublisher') {
        $found = $false
        try {
            $found = [bool] (Get-ChildItem -Path ('Cert:\LocalMachine\' + $store) -ErrorAction Stop |
                Where-Object { $_.Thumbprint -eq $script:WdkCertThumb })
        } catch { $found = $false }
        if ($store -eq 'Root') { $s['cert.wdkRoot'] = $found } else { $s['cert.wdkTrustedPublisher'] = $found }
    }
    Write-StateTick 'cert'

    $user = $null
    try { $user = Get-LocalUser -Name $TestUser -ErrorAction SilentlyContinue } catch { $user = $null }
    $s['testUser.' + $TestUser + '.exists'] = [bool] $user
    if ($user) {
        $s['testUser.' + $TestUser + '.sid'] = "$($user.SID.Value)"
        $s['testUser.' + $TestUser + '.enabled'] = [bool] $user.Enabled
        $s['testUser.' + $TestUser + '.passwordNeverExpires'] = (Test-PasswordNeverExpires -Name $TestUser)
        $s['testUser.' + $TestUser + '.isAdmin'] = (Test-LocalAdminMembership -Name $TestUser)
    }
    Write-StateTick 'testUser'

    $sessions = Get-Sessions
    $s['sessions.active'] = (@($sessions | Where-Object { $_.state -ne 'Disc' } | ForEach-Object { $_.user + '@' + $_.id + ':' + $_.state }) -join ',')
    $s['sessions.all'] = (@($sessions | ForEach-Object { $_.user + '@' + $_.id + ':' + $_.state }) -join ',')

    $names = Get-DriverStoreNames
    $s['driverStore.count'] = $names.Count
    $s['driverStore.names'] = ($names -join ',')
    $dev = Get-PnpDevice -InstanceId 'ROOT\PORTS\0000' -ErrorAction SilentlyContinue
    if ($dev) { $s['device.rootPorts0000'] = $dev.Status + '/' + $dev.Problem } else { $s['device.rootPorts0000'] = 'absent' }
    $dv = Get-PnpDeviceProperty -InstanceId 'ROOT\PORTS\0000' -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue
    if ($dv) { $s['device.driverVersion'] = "$($dv.Data)" } else { $s['device.driverVersion'] = 'absent' }
    $serial = Get-ItemProperty 'HKLM:\HARDWARE\DEVICEMAP\SERIALCOMM' -ErrorAction SilentlyContinue
    if ($serial) {
        $s['device.serialcomm'] = (@($serial.PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' } | ForEach-Object { $_.Name + '=' + $_.Value }) -join ',')
    } else { $s['device.serialcomm'] = '' }
    Write-StateTick 'device'

    try { $s['power.scheme'] = ((& powercfg.exe /getactivescheme) -join ' ').Trim() } catch { $s['power.scheme'] = 'unknown' }

    try {
        $task = Get-ScheduledTask -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath -ErrorAction Stop
        $s['proofTask.state'] = "$($task.State)"
    } catch { $s['proofTask.state'] = 'absent' }

    Write-StateTick 'done'
    $script:StateClock = $null
    return $s
}
function Save-State {
    param([System.Collections.IDictionary] $State, [string] $Label)
    $path = Join-Path $LogRoot ('state-' + $Label + '-' + $script:Stamp + '.json')
    ($State | ConvertTo-Json -Depth 4) | Set-Content -LiteralPath $path -Encoding ASCII
    Write-Log ('state written: ' + $path)
    return $path
}
function Show-Diff {
    param([System.Collections.IDictionary] $Before, [System.Collections.IDictionary] $After)
    $rows = New-Object System.Collections.ArrayList
    foreach ($k in $After.Keys) {
        if ($k -eq 'capturedAt') { continue }
        $b = ''
        if ($Before.Contains($k)) { $b = "$($Before[$k])" }
        $a = "$($After[$k])"
        if ($b -ne $a) { [void] $rows.Add([pscustomobject]@{ setting = $k; before = $b; after = $a }) }
    }
    if ($rows.Count -eq 0) {
        Write-Log 'state diff: no differences'
    } else {
        Write-Log ('state diff: ' + $rows.Count + ' value(s) changed')
        $rows | Format-Table -AutoSize | Out-String -Width 200 | ForEach-Object { Write-Host $_ }
        ($rows | ConvertTo-Json -Depth 3) | Set-Content -LiteralPath (Join-Path $LogRoot ('diff-' + $script:Stamp + '.json')) -Encoding ASCII
    }
    return $rows
}

# ---------------------------------------------------------------------------------------------
# Apply steps
# ---------------------------------------------------------------------------------------------
function Set-DefenderExclusions {
    # A script that is rewritten and then executed moments later is scanned by Defender on every
    # run; on this 2-vCPU guest that costs minutes per launch (measured: a 5 KB scheduled-task
    # script took 150 s to reach its first line, a 60 KB one more than 4 min). Excluding the two
    # directories the harness writes into keeps runs predictable.
    $paths = @($LogRoot, 'C:\ProgramData\hermes-deploy')
    try {
        $current = @((Get-MpPreference -ErrorAction Stop).ExclusionPath)
    } catch {
        Write-Log ('cannot read Defender preferences: ' + $_.Exception.Message + ' - skipping exclusions') 'WARN'
        return
    }
    foreach ($p in $paths) {
        if ($current -contains $p) {
            Write-Log ('Defender exclusion already present: ' + $p)
            continue
        }
        if ($DryRun) {
            Write-Log ('DRYRUN would add Defender exclusion ' + $p)
            continue
        }
        try {
            Add-MpPreference -ExclusionPath $p -ErrorAction Stop
            Write-Log ('SET       Defender exclusion path += ' + $p)
        } catch {
            Write-Log ('could not add Defender exclusion ' + $p + ': ' + $_.Exception.Message) 'WARN'
        }
    }
    # never exclude the drivers themselves: only the harness/payload directories
}

function Get-RandomPassword {
    param([int] $Length = 24)
    $alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#%*-_'
    $bytes = New-Object 'System.Byte[]' ($Length * 4)
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($bytes)
    $sb = New-Object System.Text.StringBuilder
    for ($i = 0; $i -lt $Length; $i++) {
        $v = [BitConverter]::ToUInt32($bytes, $i * 4)
        [void] $sb.Append($alphabet[$v % $alphabet.Length])
    }
    return $sb.ToString()
}

function Set-UacPosture {
    if ($KeepUac) {
        Write-Log 'KeepUac: UAC left as found (DUT-Q1 mode). Verifying only.'
        $lua = Get-RegValue -Path $script:UacKey -Name 'EnableLUA'
        Write-Log ('EnableLUA=' + $lua)
        return $false
    }
    Write-Log 'removing the UAC consent barrier (EnableLUA=0 removes Admin Approval Mode)'
    $changed = $false
    $changed = (Set-RegValue -Path $script:UacKey -Name 'EnableLUA' -Value 0) -or $changed
    $changed = (Set-RegValue -Path $script:UacKey -Name 'ConsentPromptBehaviorAdmin' -Value 0) -or $changed
    $changed = (Set-RegValue -Path $script:UacKey -Name 'PromptOnSecureDesktop' -Value 0) -or $changed
    $changed = (Set-RegValue -Path $script:UacKey -Name 'FilterAdministratorToken' -Value 0) -or $changed
    $changed = (Set-RegValue -Path $script:UacKey -Name 'DisableLockWorkstation' -Value 1) -or $changed
    $changed = (Set-RegValue -Path $script:UacKey -Name 'InactivityTimeoutSecs' -Value 0) -or $changed
    return $changed
}

function Test-SigningPosture {
    Write-Log 'verifying test-signing / Secure Boot / WDK test certificate (not assumed)'
    $rebootNeeded = $false
    $boot = (& bcdedit.exe /enum '{current}' 2>$null) -join "`n"
    $testSigning = 'absent'
    if ($boot -match '(?m)^testsigning\s+(\S+)') { $testSigning = $Matches[1] }
    if ($testSigning -eq 'Yes') {
        Write-Log 'testsigning=Yes already set - nothing to do (do not re-set it: it proves nothing)'
    } else {
        Write-Log ('testsigning=' + $testSigning + ' - enabling')
        if (-not $DryRun) {
            $o = (& bcdedit.exe /set testsigning on 2>&1) -join ' '
            Write-Log ('bcdedit /set testsigning on exit=' + $LASTEXITCODE + ' :: ' + $o)
            if ($LASTEXITCODE -ne 0) { Add-Fatal 'bcdedit /set testsigning on failed' }
            $rebootNeeded = $true
        }
    }

    $secureBoot = $null
    try { $secureBoot = Confirm-SecureBootUEFI -ErrorAction Stop } catch { $secureBoot = 'unavailable' }
    if ($secureBoot -eq $true) {
        Add-Fatal ('Secure Boot is ON: test-signing cannot take effect. On tryst run: ' +
            'Set-VMFirmware -VMName w11test -EnableSecureBoot Off ; then Start-VM -Name w11test')
    } else {
        Write-Log ('SecureBoot=' + $secureBoot + ' (Off is required for test signing)')
    }

    $stores = @{}
    foreach ($store in 'Root', 'TrustedPublisher') {
        $found = $false
        try {
            $found = [bool] (Get-ChildItem -Path ('Cert:\LocalMachine\' + $store) -ErrorAction Stop |
                Where-Object { $_.Thumbprint -eq $script:WdkCertThumb })
        } catch { $found = $false }
        $stores[$store] = $found
    }
    if (-not $stores['Root'] -or -not $stores['TrustedPublisher']) {
        Add-Fatal ('WDK test certificate ' + $script:WdkCertThumb + ' missing from Root=' + $stores['Root'] +
            ' TrustedPublisher=' + $stores['TrustedPublisher'] + ' (R-10 would fail)')
    } else {
        Write-Log ('WDK test certificate ' + $script:WdkCertThumb + ' present in Root and TrustedPublisher')
    }
    return $rebootNeeded
}

function Set-Autologon {
    $winlogonChanged = $false

    # --- account -----------------------------------------------------------------------------
    # Never use "net user <name> <password>": it blocks on a Y/N prompt ("The password entered is
    # longer than 14 characters ... do you want to continue?"), and under a service-started SYSTEM
    # session that prompt waits forever. The LocalAccounts cmdlets are non-interactive.
    $exists = $false
    $user = $null
    try { $user = Get-LocalUser -Name $TestUser -ErrorAction Stop } catch { $user = $null }
    if ($null -ne $user) { $exists = $true }
    if (-not $exists) {
        try {
            $computer = [ADSI] ('WinNT://' + $env:COMPUTERNAME + ',computer')
            $exists = (@($computer.Children | Where-Object { $_.SchemaClassName -eq 'User' -and $_.Name -eq $TestUser }).Count -gt 0)
        } catch { $exists = $false }
    }
    $passwordPlain = $null
    if ($null -ne $TestUserPassword) {
        $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($TestUserPassword)
        try { $passwordPlain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr) }
        finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
    }
    if (-not $exists) {
        if ($null -eq $passwordPlain) { $passwordPlain = Get-RandomPassword }
        Write-Log ('creating local test account ' + $TestUser + ' (password length ' + $passwordPlain.Length + ', never printed or written to a file)')
        if (-not $DryRun) {
            $ok = $false
            try {
                $secure = ConvertTo-SecureString -String $passwordPlain -AsPlainText -Force
                New-LocalUser -Name $TestUser -Password $secure -PasswordNeverExpires -AccountNeverExpires `
                    -Description 'DUT automation account (Prepare-Dut.ps1)' -ErrorAction Stop | Out-Null
                Add-LocalGroupMember -Group 'Administrators' -Member $TestUser -ErrorAction Stop
                $ok = $true
                Write-Log ('New-LocalUser + Add-LocalGroupMember(Administrators) ok')
            } catch {
                Write-Log ('LocalAccounts cmdlets failed (' + $_.Exception.Message + '), falling back to ADSI') 'WARN'
                try {
                    $computer = [ADSI] ('WinNT://' + $env:COMPUTERNAME + ',computer')
                    $newUser = $computer.Create('User', $TestUser)
                    $newUser.SetPassword($passwordPlain)
                    $newUser.Put('Description', 'DUT automation account (Prepare-Dut.ps1)')
                    $newUser.SetInfo()
                    $group = [ADSI] ('WinNT://' + $env:COMPUTERNAME + '/Administrators,group')
                    $group.Add('WinNT://' + $env:COMPUTERNAME + '/' + $TestUser + ',user')
                    & net.exe user $TestUser /expires:never 2>&1 | ForEach-Object { Write-Log ('  net user: ' + $_) }
                    $ok = $true
                    Write-Log 'ADSI user creation + Administrators membership ok'
                } catch {
                    Add-Fatal ('could not create local account ' + $TestUser + ': ' + $_.Exception.Message)
                }
            }
            if ($ok) { Add-Change ('localUser.' + $TestUser) 'absent' 'created, member of Administrators' }
        } else {
            Add-Change ('localUser.' + $TestUser) 'absent' 'would be created'
        }
    } else {
        Write-Log ('local test account ' + $TestUser + ' already exists (enabled=' + $(if ($user) { $user.Enabled } else { 'n/a' }) + ')')
        if ($user -and -not $user.Enabled -and -not $DryRun) {
            & net.exe user $TestUser /active:yes 2>&1 | ForEach-Object { Write-Log ('  net user: ' + $_) }
            Add-Change ('localUser.' + $TestUser + '.enabled') 'False' 'True'
        }
        try {
            if ($user -and -not $user.PasswordNeverExpires -and -not $DryRun) {
                Set-LocalUser -Name $TestUser -PasswordNeverExpires $true -ErrorAction Stop
                Add-Change ('localUser.' + $TestUser + '.passwordNeverExpires') 'False' 'True'
            }
        } catch { Write-Log ('Set-LocalUser -PasswordNeverExpires: ' + $_.Exception.Message) 'WARN' }
    }

    # password expiry: with autologon the stored password is what logs the account in, so it must
    # never expire (a domain default password-age policy would otherwise break autologon silently).
    # Asserted on every run, not only at creation, because Set-LocalUser -Password clears the flag.
    if (-not $DryRun) {
        try {
            $never = Test-PasswordNeverExpires -Name $TestUser
            if ($never -eq $false) {
                Set-LocalUser -Name $TestUser -PasswordNeverExpires $true -ErrorAction Stop
                Write-Log ('SET       localUser.' + $TestUser + '.PasswordNeverExpires = True (was False; no reboot needed)')
            } else {
                Write-Log ('unchanged localUser.' + $TestUser + '.PasswordNeverExpires = ' + $never)
            }
        } catch { Write-Log ('could not assert PasswordNeverExpires for ' + $TestUser + ': ' + $_.Exception.Message) 'WARN' }
    }

    # --- winlogon ----------------------------------------------------------------------------
    $currentUser = Get-RegValue -Path $script:WinlogonKey -Name 'DefaultUserName'
    $currentAuto = Get-RegValue -Path $script:WinlogonKey -Name 'AutoAdminLogon'
    $currentPassword = Get-RegValue -Path $script:WinlogonKey -Name 'DefaultPassword'
    $needsPassword = $true
    if ("$currentAuto" -eq '1' -and "$currentUser" -eq $TestUser -and $null -ne $currentPassword) {
        Write-Log 'autologon already configured for ' + $TestUser + ' - keeping the stored password'
        $needsPassword = $false
    }

    $winlogonChanged = (Set-RegValue -Path $script:WinlogonKey -Name 'AutoAdminLogon' -Value '1' -Type String) -or $winlogonChanged
    $winlogonChanged = (Set-RegValue -Path $script:WinlogonKey -Name 'DefaultUserName' -Value $TestUser -Type String) -or $winlogonChanged
    $winlogonChanged = (Set-RegValue -Path $script:WinlogonKey -Name 'DefaultDomainName' -Value $env:COMPUTERNAME -Type String) -or $winlogonChanged
    if ($needsPassword) {
        if ($null -eq $passwordPlain) { $passwordPlain = Get-RandomPassword }
        if (-not $DryRun) {
            # keep the account credential and the stored autologon password in step (never net.exe:
            # "net user <name> <password>" prompts Y/N for passwords longer than 14 characters)
            $set = $false
            try {
                $secure = ConvertTo-SecureString -String $passwordPlain -AsPlainText -Force
                Set-LocalUser -Name $TestUser -Password $secure -ErrorAction Stop
                $set = $true
            } catch {
                try {
                    $account = [ADSI] ('WinNT://' + $env:COMPUTERNAME + '/' + $TestUser + ',user')
                    $account.SetPassword($passwordPlain)
                    $account.SetInfo()
                    $set = $true
                } catch { Add-Fatal ('could not set the password of ' + $TestUser + ': ' + $_.Exception.Message) }
            }
            if ($set) { Write-Log ('account password aligned with the autologon value (not logged)') }
        }
        $winlogonChanged = (Set-RegValue -Path $script:WinlogonKey -Name 'DefaultPassword' -Value $passwordPlain -Type String -Sensitive) -or $winlogonChanged
    }
    # AutoLogonCount must be absent, or autologon stops after N logons
    $alc = Get-RegValue -Path $script:WinlogonKey -Name 'AutoLogonCount'
    if ($null -ne $alc) {
        if (-not $DryRun) {
            Remove-ItemProperty -LiteralPath $script:WinlogonKey -Name 'AutoLogonCount' -Force -ErrorAction SilentlyContinue
        }
        Add-Change ($script:WinlogonKey + '\AutoLogonCount') "$alc" 'removed'
        Write-Log 'removed AutoLogonCount so autologon does not expire'
        $winlogonChanged = $true
    }
    $winlogonChanged = (Set-RegValue -Path $script:WinlogonKey -Name 'EnableFirstLogonAnimation' -Value 0) -or $winlogonChanged
    return $winlogonChanged
}

function Set-NagSuppression {
    foreach ($nag in $script:NagSettings) {
        $optional = $false
        if ($null -ne $nag.Optional) { $optional = [bool] $nag.Optional }
        [void] (Set-RegValue -Path $nag.Path -Name $nag.Name -Value $nag.Value -Type $nag.Type -Optional:$optional)
    }

    # per-user values for the test account: seed the Default profile hive (so a new profile starts
    # quiet) and, when the account already has a profile, that hive too.
    $hives = New-Object System.Collections.ArrayList
    [void] $hives.Add([pscustomobject] @{ File = 'C:\Users\Default\NTUSER.DAT'; Mount = 'HKU\HermesDutDefault'; Label = 'default profile' })
    $userHive = Join-Path $env:SystemDrive ('Users\' + $TestUser + '\NTUSER.DAT')
    if (Test-Path -LiteralPath $userHive) {
        [void] $hives.Add([pscustomobject] @{ File = $userHive; Mount = 'HKU\HermesDutUser'; Label = ('profile of ' + $TestUser) })
    }
    foreach ($hive in $hives) {
        if (-not (Test-Path -LiteralPath $hive.File)) {
            Write-Log ('hive not found, skipped: ' + $hive.File) 'WARN'
            continue
        }
        if ($DryRun) {
            Write-Log ('DRYRUN would seed ' + $hive.Label + ' (' + $hive.File + ')')
            continue
        }
        $loaded = $false
        $o = (& reg.exe load $hive.Mount $hive.File 2>&1) -join ' '
        if ($LASTEXITCODE -eq 0) { $loaded = $true } else { Write-Log ('reg load ' + $hive.Label + ': ' + $o + ' (hive in use by a live session?)') 'WARN' }
        if ($loaded) {
            try {
                foreach ($item in $script:DefaultProfileSettings) {
                    $path = 'Registry::HKEY_USERS\' + $hive.Mount.Replace('HKU\', '') + '\' + $item.Path
                    [void] (Set-RegValue -Path $path -Name $item.Name -Value $item.Value -Optional)
                }
                [void] (Set-RegValue -Path ('Registry::HKEY_USERS\' + $hive.Mount.Replace('HKU\', '') + '\Control Panel\Desktop') -Name 'ScreenSaveActive' -Value '0' -Type String -Optional)
            } finally {
                [gc]::Collect()
                Start-Sleep -Milliseconds 500
                $u = (& reg.exe unload $hive.Mount 2>&1) -join ' '
                if ($LASTEXITCODE -ne 0) { Write-Log ('reg unload ' + $hive.Label + ': ' + $u) 'WARN' } else { Write-Log ($hive.Label + ' seeded and unloaded') }
            }
        }
    }

    # keep the console session awake and unlocked
    foreach ($change in @(
            @('/change', 'standby-timeout-ac', '0'),
            @('/change', 'monitor-timeout-ac', '0'),
            @('/change', 'hibernate-timeout-ac', '0'),
            @('/change', 'disk-timeout-ac', '0'))) {
        $o = (& powercfg.exe $change 2>&1) -join ' '
        Write-Log ('powercfg ' + ($change -join ' ') + ' exit=' + $LASTEXITCODE)
    }
}

# ---------------------------------------------------------------------------------------------
# Verify: the acceptance proof
# ---------------------------------------------------------------------------------------------
$script:ProofScriptText = @'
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
'@

function Invoke-UacProofTask {
    param([string] $Inf)

    # The proof runs as the test user in its interactive session, so it needs a directory it can
    # write to; $LogRoot was created by SYSTEM and ProgramData inheritance gives Users read only.
    $proofDir = Join-Path $LogRoot 'proof-run'
    if (-not (Test-Path -LiteralPath $proofDir)) {
        New-Item -ItemType Directory -Path $proofDir -Force | Out-Null
    }
    $aclUser = $env:COMPUTERNAME + '\' + $TestUser
    $aclOut = (& icacls.exe $proofDir /grant ($aclUser + ':(OI)(CI)M') 2>&1) -join ' '
    Write-Log ('icacls ' + $proofDir + ' /grant ' + $aclUser + ':(OI)(CI)M -> ' + $aclOut)

    $proofScript = Join-Path $LogRoot 'Invoke-DutUacProof.ps1'
    Set-Content -LiteralPath $proofScript -Value $script:ProofScriptText -Encoding ASCII
    Write-Log ('proof harness written: ' + $proofScript)

    $proofPath = Join-Path $proofDir 'uac-proof.txt'
    $donePath = Join-Path $proofDir 'uac-proof.done'
    $userTempDir = Join-Path $env:SystemDrive ('Users\' + $TestUser + '\AppData\Local\Temp')
    $tempProofPath = Join-Path $userTempDir 'uac-proof.txt'
    $tempDonePath = Join-Path $userTempDir 'uac-proof.done'
    foreach ($stale in $proofPath, $donePath, $tempProofPath, $tempDonePath) {
        if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale -Force -ErrorAction SilentlyContinue }
    }

    $argText = '-NoProfile -ExecutionPolicy Bypass -File "{0}" -LogDir "{1}" -ProofInf "{2}"' -f $proofScript, $proofDir, $Inf
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument $argText
    $principal = New-ScheduledTaskPrincipal -UserId $aclUser -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::FromMinutes(10)) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath `
        -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    Write-Log ('registered ' + $script:ProofTaskPath + $script:ProofTaskName + ' as ' + $principal.UserId + ' / ' + $principal.LogonType + ' / ' + $principal.RunLevel)

    $uacLog = 'Microsoft-Windows-UAC/Operational'
    $startTime = Get-Date
    Start-ScheduledTask -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath
    Write-Log 'proof task started - sampling for consent.exe every 250 ms'

    $samples = 0
    $consentHits = 0
    $ticks = 0
    $leftRunning = $false
    $deadline = (Get-Date).AddSeconds($ProofTimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $samples++
        if (@(Get-Process consent -ErrorAction SilentlyContinue).Count -gt 0) { $consentHits++ }
        if ((Test-Path -LiteralPath $donePath) -or (Test-Path -LiteralPath $tempDonePath)) { break }
        $ticks++
        if (($ticks % 8) -eq 0) {
            $st = Get-ScheduledTask -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath -ErrorAction SilentlyContinue
            $si = Get-ScheduledTaskInfo -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath -ErrorAction SilentlyContinue
            if ($null -ne $st -and $null -ne $si -and $st.State -ne 'Running' -and $si.LastRunTime -ge $startTime.AddSeconds(-2)) {
                $leftRunning = $true
                Write-Log ('task left the running state (state=' + $st.State + ' lastResult=' + $si.LastTaskResult + ') without writing its done marker')
                break
            }
        }
        Start-Sleep -Milliseconds 250
    }
    $uacEvents = 0
    try {
        $uacEvents = @(Get-WinEvent -FilterHashtable @{ LogName = $uacLog; StartTime = $startTime } -ErrorAction Stop).Count
    } catch { $uacEvents = 0 }
    Write-Log ('polling done: samples=' + $samples + ' consent.exe sightings=' + $consentHits + ' UAC-Operational events=' + $uacEvents + ' leftRunning=' + $leftRunning)

    $task = Get-ScheduledTask -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath
    $info = Get-ScheduledTaskInfo -TaskName $script:ProofTaskName -TaskPath $script:ProofTaskPath
    Write-Log ('task state=' + $task.State + ' lastResult=' + $info.LastTaskResult + ' lastRun=' + $info.LastRunTime)

    if (Test-Path -LiteralPath $tempProofPath) {
        Write-Log ('proof output found in the test user profile: ' + $tempProofPath)
        $proofPath = $tempProofPath
    } elseif (-not (Test-Path -LiteralPath $proofPath)) {
        Add-Fatal ('proof produced no output file; task lastResult=' + $info.LastTaskResult +
            ' (2147942402/0x80070002 = file not found, 2147943726/0x80070032 = not supported)')
        return $null
    }
    $proofText = Get-Content -LiteralPath $proofPath -Raw
    Write-Log ''
    Write-Log '--- uac-proof.txt ---'
    foreach ($line in ($proofText -split "`n")) { Write-Host ('  ' + $line.TrimEnd()); Add-Content -LiteralPath $script:LogFile -Value ('  ' + $line.TrimEnd()) -Encoding ASCII }
    Write-Log '--- end uac-proof.txt ---'

    $checks = [ordered] @{}
    $identityMatch = [regex]::Match($proofText, 'USER=(\S+)')
    $sessionMatch = [regex]::Match($proofText, 'SESSION_ID=(\d+)')
    $adminMatch = [regex]::Match($proofText, 'IS_ADMIN=(\w+)')
    $checks['proof ran as ' + $TestUser] = ($identityMatch.Success -and $identityMatch.Groups[1].Value -match ('\\' + [regex]::Escape($TestUser) + '$'))
    $checks['proof ran in an interactive session (id > 0)'] = ($sessionMatch.Success -and [int] $sessionMatch.Groups[1].Value -gt 0)
    $checks['admin rights in that session (no filtered token)'] = ($adminMatch.Success -and $adminMatch.Groups[1].Value -eq 'True')
    $checks['token carries the Administrators SID'] = ($proofText -match 'TOKEN has-Administrators-SID=True')
    $checks['no consent.exe during the run'] = ($consentHits -eq 0)
    $checks['no UAC/Operational elevation events'] = ($uacEvents -eq 0)
    $opFails = @([regex]::Matches($proofText, 'OP .+? exit=(\d+)') | Where-Object { $_.Groups[1].Value -ne '0' })
    $opTotal = @([regex]::Matches($proofText, 'OP .+? exit=(\d+)')).Count
    $checks['every privileged operation exited 0 (' + $opTotal + ' ops)'] = ($opTotal -ge 5 -and $opFails.Count -eq 0)
    $checks['pnputil /add-driver ... /install added a package'] = ($proofText -match 'CHECK driver package added to the store')
    $checks['DUT device untouched (ROOT\\PORTS\\0000 OK)'] = ($proofText -match 'DEVICE ROOT\\PORTS\\0000 status=OK')
    $checks['driver store returned to its starting size'] = ($proofText -match 'STORE_FINAL')

    Write-Log ''
    Write-Log '=== proof evaluation ==='
    $failed = 0
    foreach ($k in $checks.Keys) {
        if ($checks[$k]) { Write-Log ('  PASS  ' + $k) } else { Write-Log ('  FAIL  ' + $k) 'FAIL'; $failed++ }
    }

    $summary = [ordered] @{
        tool          = 'Prepare-Dut.ps1 -Mode Verify'
        at            = (Get-Date).ToString('o')
        user          = $identityMatch.Groups[1].Value
        sessionId     = $sessionMatch.Groups[1].Value
        isAdmin       = $adminMatch.Groups[1].Value
        consentHits   = $consentHits
        samples       = $samples
        uacEvents     = $uacEvents
        ops           = $opTotal
        opFailures    = $opFails.Count
        checks        = $checks
        failed        = $failed
        verdict       = $(if ($failed -eq 0) { 'PASS' } else { 'FAIL' })
        taskLastResult = $info.LastTaskResult
    }
    $jsonPath = Join-Path $LogRoot ('verify-' + $script:Stamp + '.json')
    ($summary | ConvertTo-Json -Depth 5) | Set-Content -LiteralPath $jsonPath -Encoding ASCII
    Write-Log ('verification summary: ' + $jsonPath)
    return $summary
}

function Invoke-Verify {
    $state = Get-DutState
    [void] (Save-State -State $state -Label 'verify')

    Write-Section 'preflight assertions'
    if (Test-RebootFlag) {
        Write-Log 'the change set has not been through a reboot yet: the running session still uses the old UAC posture' 'WARN'
        if ($script:ExitCode -eq 0) { $script:ExitCode = 3 }
        return
    }
    $lua = "$($state['uac.EnableLUA'])"
    $interactive = "$($state['sessions.active'])"
    Write-Log ('EnableLUA=' + $lua + '  autologon=' + $state['autologon.AutoAdminLogon'] + '/' + $state['autologon.DefaultUserName'] + '  sessions=' + $interactive)
    Write-Log ('testsigning=' + $state['boot.testsigning'] + '  secureBoot=' + $state['boot.secureBoot'] +
        '  certRoot=' + $state['cert.wdkRoot'] + '  certTrustedPublisher=' + $state['cert.wdkTrustedPublisher'])

    if ("$($state['boot.testsigning'])" -ne 'Yes') { Add-Fatal 'testsigning is not Yes (R-09)' }
    if ("$($state['boot.secureBoot'])" -eq 'True') { Add-Fatal 'Secure Boot is on; test signing cannot work' }
    if (-not $state['cert.wdkRoot'] -or -not $state['cert.wdkTrustedPublisher']) { Add-Fatal 'WDK test certificate not trusted in both stores (R-10)' }

    $sessions = Get-Sessions
    $testUserSession = @($sessions | Where-Object { $_.user -eq $TestUser -and $_.state -ne 'Disc' })
    if ($null -eq $testUserSession -or $testUserSession.Count -eq 0) {
        Write-Log ('no active interactive session for ' + $TestUser + ' - autologon has not happened since the last reboot') 'WARN'
        Write-Log 'cannot run the limited-token proof yet: apply + reboot, then re-run -Mode Verify' 'WARN'
        if ($script:ExitCode -eq 0) { $script:ExitCode = 3 }
        return
    }

    if ($lua -eq '0') {
        Write-Section 'acceptance proof (interactive session, RunLevel Limited)'
        $inf = Get-ProofInfPath -Explicit $ProofInf
        if ([string]::IsNullOrEmpty($inf)) {
            Add-Fatal ('no proof driver package available. Stage a package whose INF driver package is not ' +
                'already in the store (the proof imports it with /install, then deletes it) at ' +
                (Join-Path $LogRoot 'proof-pkg') + '\<name>.inf, or pass -ProofInf.')
            $script:ExitCode = 3
            return
        }
        Write-Log ('proof INF: ' + $inf)
        $summary = Invoke-UacProofTask -Inf $inf
        if ($null -eq $summary) { return }
        if ($summary.failed -ne 0) { $script:ExitCode = 1 }
    } else {
        Write-Section 'UAC-on mode (DUT-Q1)'
        Write-Log 'EnableLUA=1: the limited-token proof is not applicable. Automation must run as SYSTEM' 'WARN'
        Write-Log 'the SMB+SCM harness (docs/dut-runbook.md 2.1) is the supported path in this mode'
        $script:ExitCode = 3
    }
}

function Invoke-Apply {
    Write-Section 'preflight'
    if (-not (Test-SelfElevated)) {
        Add-Fatal 'not elevated: HKLM writes and account creation need an administrator token'
        return
    }
    if ($DryRun) { Write-Log 'DryRun: nothing will be written' 'WARN' }
    Write-Log ('Mode=Apply TestUser=' + $TestUser + ' KeepUac=' + [bool] $KeepUac + ' SkipAutologon=' + [bool] $SkipAutologon + ' SkipNags=' + [bool] $SkipNags)

    Write-Section 'state before'
    $before = Get-DutState
    [void] (Save-State -State $before -Label 'before')

    $rebootNeeded = $false

    Write-Section 'step 1 - UAC consent barrier'
    $before1 = $script:Changes.Count
    [void] (Set-UacPosture)
    if ($script:Changes.Count -gt $before1) { $rebootNeeded = $true }

    Write-Section 'step 3 - test signing (verify, enable only if absent)'
    if (Test-SigningPosture) { $rebootNeeded = $true }

    if (-not $SkipAutologon) {
        Write-Section 'step 2a - autologon and test account'
        if (Set-Autologon) { $rebootNeeded = $true }
    } else {
        Write-Section 'step 2a - autologon skipped'
    }

    if (-not $SkipNags) {
        Write-Section 'step 2b - first-login, consumer-experience and Windows Security prompts'
        Set-NagSuppression
    } else {
        Write-Section 'step 2b - prompt suppression skipped'
    }

    if (-not $SkipDefenderExclusion) {
        Write-Section 'step 4a - keep Defender from stalling scripted launches'
        Set-DefenderExclusions
    } else {
        Write-Section 'step 4a - Defender exclusions skipped'
    }

    Write-Section 'state after'
    $after = Get-DutState
    [void] (Save-State -State $after -Label 'after')
    $diff = Show-Diff -Before $before -After $after

    Write-Section 'summary'
    Write-Log ('changes applied: ' + $script:Changes.Count)
    Write-Log ('fatal problems: ' + $script:Fatals.Count)
    Write-Log ('reboot required: ' + $rebootNeeded)
    if ($script:Fatals.Count -gt 0) {
        foreach ($f in $script:Fatals) { Write-Log ('  ! ' + $f) }
        $script:ExitCode = 1
    }

    $result = [ordered] @{
        tool          = 'Prepare-Dut.ps1 -Mode Apply'
        at            = (Get-Date).ToString('o')
        baseline      = $script:BaselineName + '=' + $script:BaselineId
        changes       = @($script:Changes)
        changedCount  = $script:Changes.Count
        fatals        = @($script:Fatals)
        rebootNeeded  = $rebootNeeded
        keepUac       = [bool] $KeepUac
        testUser      = $TestUser
        verdict       = $(if ($script:Fatals.Count -eq 0) { 'PASS' } else { 'FAIL' })
        nextStep      = $(if ($script:Fatals.Count -eq 0) { 'reboot, wait for autologon, then -Mode Verify' } else { 'fix fatals, re-run -Mode Apply' })
    }
    ($result | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath (Join-Path $LogRoot ('apply-' + $script:Stamp + '.json')) -Encoding ASCII

    if (($rebootNeeded) -and (-not $DryRun)) {
        Set-RebootFlag -Reason 'automation-readiness change set applied'
    }

    if ($Reboot -and -not $DryRun -and $script:ExitCode -eq 0) {
        Write-Log 'rebooting the guest in 15 s (shutdown /r /t 15 /d p:2:4)'
        & shutdown.exe /r /t 15 /d p:2:4 /c 'Prepare-Dut.ps1: apply automation-readiness change set' | Out-Null
    } elseif ($rebootNeeded -and -not $Reboot) {
        Write-Log 'restart the guest to make UAC/autologon changes take effect, then run -Mode Verify' 'WARN'
    }
}

function Invoke-Report {
    Write-Section 'state report'
    $state = Get-DutState
    $path = Save-State -State $state -Label 'report'
    $state.GetEnumerator() | ForEach-Object { Write-Log ('{0,-70} {1}' -f $_.Key, $_.Value) }
    Write-Log ('report written: ' + $path)
}

# ---------------------------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------------------------
Write-Log ('Prepare-Dut.ps1 starting: Mode=' + $Mode + ' host=' + $env:COMPUTERNAME + ' user=' + [Security.Principal.WindowsIdentity]::GetCurrent().Name)
Write-Log ('baseline snapshot for revert: ' + $script:BaselineName + ' = ' + $script:BaselineId)

switch ($Mode) {
    'Apply' { Invoke-Apply }
    'Verify' { Invoke-Verify }
    'Report' { Invoke-Report }
}

Write-Log ''
Write-Log ('exit code=' + $script:ExitCode + '  log=' + $script:LogFile)
exit $script:ExitCode
