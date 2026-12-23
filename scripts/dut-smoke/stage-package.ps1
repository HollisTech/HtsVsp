# Stage the freshly built package on the DUT over SMB.
$ErrorActionPreference = 'Stop'
# tryst's PS 5.1 PSModulePath is polluted with PS7 paths, which breaks cmdlet
# autoloading (Get-FileHash 'not recognized'). Normalise it first.
$env:PSModulePath = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\Modules') + ';' + $env:PSModulePath
# resolve the build output relative to this script so the harness works from any
# clone; the literal path is only a fallback for the standard tryst checkout
$src   = Join-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) 'bin\Release\x64'
if (-not (Test-Path $src)) { $src = 'C:\Users\markr\localdocs\git\gitHub\VirtualSerial\bin\Release\x64' }
$dst   = '\\192.168.1.33\C$\ProgramData\hermes-smoke\package'
$null  = [IO.Directory]::CreateDirectory($dst)
$files = @(
  @{ from = "$src\htsVsp\HtsVsp.dll";  to = 'HtsVsp.dll'  },
  @{ from = "$src\htsVsp\htsvsp.inf";  to = 'htsvsp.inf'  },
  @{ from = "$src\htsVsp\htsvsp.cat";  to = 'htsvsp.cat'  },
  @{ from = "$src\vspControl.exe";     to = 'vspControl.exe' }
)
foreach ($f in $files) {
  if (-not (Test-Path $f.from)) { throw "missing source $($f.from)" }
  Copy-Item $f.from (Join-Path $dst $f.to) -Force
  $h = (Get-FileHash (Join-Path $dst $f.to) -Algorithm SHA256).Hash.ToLower()
  Write-Output ("staged {0,-16} {1,8} bytes  sha256={2}" -f $f.to, (Get-Item (Join-Path $dst $f.to)).Length, $h)
}
Write-Output ("guest package dir: " + $dst)
