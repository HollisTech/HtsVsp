<#
.SYNOPSIS
  Build the HtsVsp solution (Release|x64, BuildNumber 84) exactly as
  docs/rust-conversion/03-baseline.md §3.2 does, capturing the console log and
  MSBuild's own file log.

.NOTES
  The two build lines are written to a .cmd file and executed with `cmd /c`,
  because
    * Start-Process -Wait waits for the whole process tree and hangs after
      "Build succeeded" while a grandchild still holds the pipe, and
    * a multi-line command string passed straight to `cmd /c` is truncated.
#>
param(
  [string]$Repo = 'C:\Users\markr\localdocs\git\gitHub\VirtualSerial',
  [int]$BuildNumber = 84,
  [string]$Tag = 'dut-smoke',
  [string]$VsDevCmd = "$env:ProgramFiles\Microsoft Visual Studio\18\Professional\Common7\Tools\vsdevcmd.bat"
)
$ErrorActionPreference = 'Stop'
# tryst's PS 5.1 PSModulePath is polluted with PS7 paths; normalise it first
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath

if (-not (Test-Path $VsDevCmd)) { throw "vsdevcmd.bat not found: $VsDevCmd" }

$consoleLog = Join-Path $Repo "logs\${Tag}_console.txt"
$msbLog     = Join-Path $Repo "logs\${Tag}_msbuild.log"
$cmdFile    = Join-Path $env:TEMP "${Tag}_build.cmd"

$lines = @(
  '@echo off',
  ('call "{0}" -arch=amd64 -host_arch=amd64 -no_logo' -f $VsDevCmd),
  ('msbuild "{0}\htsvsp.sln" -t:Rebuild -p:Configuration=Release -p:Platform=x64 -p:BuildNumber={1} /noLogo /nr:false /v:minimal /clp:ErrorsOnly /flp:LogFile="{2}";Verbosity=normal' -f $Repo, $BuildNumber, $msbLog),
  'exit /b %ERRORLEVEL%'
)
Set-Content -LiteralPath $cmdFile -Value $lines -Encoding ASCII

Remove-Item $consoleLog -Force -ErrorAction SilentlyContinue
$sw = [Diagnostics.Stopwatch]::StartNew()
& cmd.exe /c "`"$cmdFile`" > `"$consoleLog`" 2>&1"
$rc = $LASTEXITCODE
$sw.Stop()

Write-Output ("BUILD_EXIT=" + $rc)
Write-Output ("BUILD_SECONDS=" + [math]::Round($sw.Elapsed.TotalSeconds, 1))
Write-Output ("cmd=" + $cmdFile)
Write-Output "--- console log ---"
if (Test-Path $consoleLog) { Get-Content $consoleLog -Raw }
Write-Output "--- msbuild tail ---"
if (Test-Path $msbLog) { Get-Content $msbLog -Tail 10 }
exit $rc
