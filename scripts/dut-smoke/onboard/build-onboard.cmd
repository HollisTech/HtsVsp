@echo off
rem build-onboard.cmd -- build hermes-onboard.exe with the compiler that ships
rem with Windows. No SDK, no Visual Studio, no NuGet, nothing to install.
rem
rem   scripts\dut-smoke\onboard\build-onboard.cmd
rem
rem Writes hermes-onboard.exe next to this script and prints its SHA-256.
rem The DUT harness (Invoke-Guest.ps1 / invoke-guest.sh) stages that file.
setlocal
set "CSC=%WINDIR%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%CSC%" set "CSC=%WINDIR%\Microsoft.NET\Framework\v4.0.30319\csc.exe"
if not exist "%CSC%" goto nocsc

"%CSC%" /nologo /target:exe /platform:anycpu /optimize+ /warn:4 /out:"%~dp0hermes-onboard.exe" "%~dp0hermes-onboard.cs"
if errorlevel 1 goto buildfailed

echo built %~dp0hermes-onboard.exe
for %%F in ("%~dp0hermes-onboard.exe") do echo size  %%~zF bytes
certutil -hashfile "%~dp0hermes-onboard.exe" SHA256 | findstr /v ":"
exit /b 0

:nocsc
echo ERROR: no in-box csc.exe under %WINDIR%\Microsoft.NET\Framework*\v4.0.30319
exit /b 2

:buildfailed
echo BUILD FAILED
exit /b 1
