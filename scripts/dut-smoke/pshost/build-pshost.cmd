@echo off
rem build-pshost.cmd -- build pshost.exe with the compiler that ships with
rem Windows. No SDK, no Visual Studio, no NuGet, nothing to install.
rem
rem   scripts\dut-smoke\pshost\build-pshost.cmd
rem
rem pshost.exe runs a .ps1 inside a real Windows PowerShell 5.1 runspace when
rem powershell.exe itself cannot be invoked from the agent shell.
setlocal
set "CSC=%WINDIR%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%CSC%" set "CSC=%WINDIR%\Microsoft.NET\Framework\v4.0.30319\csc.exe"
if not exist "%CSC%" goto nocsc

set "SMA=%WINDIR%\Microsoft.NET\assembly\GAC_MSIL\System.Management.Automation\v4.0_3.0.0.0__31bf3856ad364e35\System.Management.Automation.dll"
if not exist "%SMA%" goto nosma

"%CSC%" /nologo /target:exe /platform:anycpu /out:"%~dp0pshost.exe" /r:"%SMA%" "%~dp0pshost.cs"
if errorlevel 1 goto buildfailed

echo built %~dp0pshost.exe
for %%F in ("%~dp0pshost.exe") do echo size  %%~zF bytes
certutil -hashfile "%~dp0pshost.exe" SHA256 | findstr /v ":"
exit /b 0

:nocsc
echo ERROR: no in-box csc.exe under %WINDIR%\Microsoft.NET\Framework*\v4.0.30319
exit /b 2

:nosma
echo ERROR: no System.Management.Automation.dll under %WINDIR%\Microsoft.NET\assembly
exit /b 3

:buildfailed
echo BUILD FAILED
exit /b 1
