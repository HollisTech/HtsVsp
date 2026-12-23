<#
  payload-smoke-lc.ps1 -- run the standard 13-check smoke payload out of this card's
  private namespace (t_3a240c30), so two consecutive runs can be measured without
  touching the shared hermes-smoke namespace.

  This exists because `payload-smoke.ps1` ends with `vspControl --stop` (F11): on
  1.0.0.93 that made the *second* consecutive run 12/13 (DUT-11 = the read gate
  failed). It must be 13/13 twice in a row on 1.0.0.97.
#>
$ErrorActionPreference = 'Continue'
$root = 'C:\ProgramData\hermes-lc'
& (Join-Path $root 'payload-smoke.ps1') -PkgDir (Join-Path $root 'package') -OutDir $root
exit $LASTEXITCODE
