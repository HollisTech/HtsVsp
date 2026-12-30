# Diagnostic: is a kd.exe from the previous run still holding the Xen pty?
$ErrorActionPreference = 'Continue'
Write-Output '=== kd / vspControl processes ==='
Get-Process -Name kd,vspControl,htsvsp-probe -ErrorAction SilentlyContinue |
  Select-Object Id,ProcessName,StartTime | Format-Table -AutoSize | Out-String | Write-Output
Write-Output '=== connect to the pty (192.168.1.4:7002) ==='
$c = New-Object System.Net.Sockets.TcpClient
try {
  $ok = $c.ConnectAsync('192.168.1.4', 7002).Wait(5000)
  Write-Output ("reach={0} connected={1}" -f $ok, $c.Connected)
} catch {
  Write-Output ("reach=False error=" + $_.Exception.Message)
} finally { $c.Close() }
Write-Output '=== done ==='
