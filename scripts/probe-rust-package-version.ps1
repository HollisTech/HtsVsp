<#
.SYNOPSIS
    Report the version data of a built HtsVsp package, C++ or Rust.

.DESCRIPTION
    The parity requirement (PLAN.md §2.4, D11) is that the two builds carry the
    same version data for the same build number: the DLL's VERSIONINFO FileVersion,
    ProductVersion and fixed version, and the INF's DriverVer. Asserting that in
    prose is not evidence, so this script reads it out of the artefacts and prints
    JSON, and the milestone records its output for each side.

    It reads the package in a directory given by -packagePath:
      <dir>/HtsVsp.dll or <dir>/htsvsp.dll   -> VERSIONINFO
      <dir>/htsvsp.inf                       -> DriverVer (and UmdfLibraryVersion)

    The INF is UTF-16LE, which Get-Content handles with -Encoding Unicode.

.PARAMETER packagePath
    The directory holding the DLL and INF, e.g. bin/Release/x64/htsvsp.

.EXAMPLE
    .\probe-rust-package-version.ps1 -packagePath bin/Release/x64/htsvsp
#>
param(
    [Parameter(Mandatory = $true)]
    [string] $packagePath
)

$ErrorActionPreference = 'Stop'
$packagePath = (Convert-Path $packagePath)

$dll = @("HtsVsp.dll", "htsvsp.dll") | ForEach-Object { Join-Path $packagePath $_ } |
    Where-Object { Test-Path $_ } | Select-Object -First 1
$inf = @("htsvsp.inf", "HtsVsp.inf") | ForEach-Object { Join-Path $packagePath $_ } |
    Where-Object { Test-Path $_ } | Select-Object -First 1

$version = $null
if ($dll) {
    $info = (Get-Item $dll).VersionInfo
    $version = [pscustomobject]@{
        dll                 = (Split-Path -Leaf $dll)
        fileVersion         = $info.FileVersion
        productVersion      = $info.ProductVersion
        fileVersionRaw      = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart).$($info.FilePrivatePart)"
        productVersionRaw   = "$($info.ProductMajorPart).$($info.ProductMinorPart).$($info.ProductBuildPart).$($info.ProductPrivatePart)"
        productName         = $info.ProductName
        originalFilename    = $info.OriginalFilename
    }
}

$infFields = $null
if ($inf) {
    $text = Get-Content $inf -Raw -Encoding Unicode
    $driverVer = [regex]::Match($text, '(?im)^\s*DriverVer\s*=\s*(.+?)\s*$').Groups[1].Value
    $umdf = [regex]::Match($text, '(?im)^\s*UmdfLibraryVersion\s*=\s*(.+?)\s*$').Groups[1].Value
    $infFields = [pscustomobject]@{
        inf                 = (Split-Path -Leaf $inf)
        driverVer           = $driverVer
        umdfLibraryVersion  = $umdf
    }
}

[pscustomobject]@{
    packagePath = $packagePath
    dll         = $version
    inf         = $infFields
} | ConvertTo-Json -Depth 4
