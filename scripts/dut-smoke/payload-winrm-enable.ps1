<#
.SYNOPSIS
  One-time DUT preparation: enable WinRM for the harness and hand out the local
  admin credential.

.DESCRIPTION
  Runs ON w11test as NT AUTHORITY\SYSTEM through the SMB harness (it has to: it
  is WinRM that it is enabling). Idempotent -- safe to re-run.

  What it changes on the guest
    * Enable-PSRemoting -Force        -> WinRM listener on 5985, firewall rule,
                                         WinRM service Automatic
    * HKLM\SYSTEM\...\Lsa
        LocalAccountTokenFilterPolicy = 1
      Without it a *local* admin (dut) that authenticates over the network gets a
      UAC-filtered token, and the harness's sc.exe create would fail with access
      denied. This is the WinRM-side equivalent of the -KeepUac=0 posture.
    * writes C:\ProgramData\hermes-smoke\dut.pw with the Winlogon DefaultPassword
      so the caller can move it to tryst, OUTSIDE the repo. Delete it after
      copying; it is never committed.

  Undo: Disable-PSRemoting -Force  (+ set LocalAccountTokenFilterPolicy back to 0)

.NOTES
  The password is already stored in plaintext by autologon (Prepare-Dut.ps1
  sets it); this payload only copies it to the staging share so a client that
  cannot read the registry can authenticate.
#>
param(
  [string]$OutDir = 'C:\ProgramData\hermes-smoke',
  [string]$User   = 'dut'
)
$ErrorActionPreference = 'Continue'
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath
$log = Join-Path $OutDir 'winrm-enable.log'

function L($m) {
  [Console]::WriteLine($m)
  Add-Content -LiteralPath $log -Value $m
}

L ("WINRM-ENABLE start " + (Get-Date -Format o) + "  host=" + $env:COMPUTERNAME +
   "  whoami=" + [Security.Principal.WindowsIdentity]::GetCurrent().Name)

# 1. listener + firewall + service  -----------------------------------------
$err = $null
try { Enable-PSRemoting -Force -SkipNetworkProfileCheck -ErrorAction Stop }
catch { $err = $_.Exception.Message }
L ("Enable-PSRemoting: " + $(if ($err) { "ERROR $err" } else { 'ok' }))

# 2. unfiltered token for the local admin over the network -------------------
$lsa = 'HKLM:\SYSTEM\CurrentControlSet\Control\Lsa'
$cur = $null
try { $cur = (Get-ItemProperty -Path $lsa -Name LocalAccountTokenFilterPolicy -ErrorAction Stop).LocalAccountTokenFilterPolicy } catch { $cur = 'absent' }
if ($cur -ne 1) {
  New-ItemProperty -Path $lsa -Name LocalAccountTokenFilterPolicy -PropertyType DWord -Value 1 -Force | Out-Null
}
$now = (Get-ItemProperty -Path $lsa -Name LocalAccountTokenFilterPolicy).LocalAccountTokenFilterPolicy
L ("LocalAccountTokenFilterPolicy: was $cur now $now")

# 3. state ------------------------------------------------------------------
try { $svc = Get-Service WinRM; L ("service WinRM: " + $svc.Status + "/" + $svc.StartType) }
catch { L ("service WinRM: ERROR " + $_.Exception.Message) }

try {
  $lis = (& winrm enumerate winrm/config/listener 2>&1 | Out-String).Trim()
  L ("listener: " + ($lis -replace "`r?`n", ' | '))
} catch { L ("listener: ERROR " + $_.Exception.Message) }

try {
  $fw = (& netsh advfirewall firewall show rule name="Windows Remote Management (HTTP-In)" 2>&1 |
          Select-String -Pattern 'Rule Name|Enabled|Direction|Profiles|LocalPort' |
          ForEach-Object { $_.Line.Trim() }) -join '; '
  L ("firewall: " + $fw)
} catch { L ("firewall: ERROR " + $_.Exception.Message) }

# 4. local admin password, for the client only ------------------------------
$pw = $null
try { $pw = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' -Name DefaultPassword -ErrorAction Stop).DefaultPassword } catch { }
if ($pw) {
  Set-Content -LiteralPath (Join-Path $OutDir 'dut.pw') -Value $pw -Encoding ASCII -NoNewline
  L ("credential: wrote " + (Join-Path $OutDir 'dut.pw') + " for user " + $User + " (" + $pw.Length + " chars) -- copy it off the share and delete it")
} else {
  L ("credential: NO Winlogon DefaultPassword found -- use -Credential instead")
}

# 5. is 5985 actually listening? -------------------------------------------
try {
  $t = Test-NetConnection -ComputerName 127.0.0.1 -Port 5985 -InformationLevel Quiet -WarningAction SilentlyContinue
  L ("tcp 127.0.0.1:5985 = " + $t)
} catch {
  $s = New-Object System.Net.Sockets.TcpClient
  try { $s.Connect('127.0.0.1', 5985); L "tcp 127.0.0.1:5985 = open" } catch { L "tcp 127.0.0.1:5985 = closed" } finally { $s.Close() }
}

L "WINRM-ENABLE done"
exit 0
