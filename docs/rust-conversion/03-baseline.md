# 03 — Baseline: branch, build, environment, artifacts, verification

Recorded 2026-12-22 on `tryst`. This is the "before" state the Rust conversion is
measured against. Every value here was read off the live machine or copied
verbatim from a build log on that date — nothing is quoted from the README
without being confirmed. Where the README, CI config or the build scripts are
wrong or environment-dependent, that is called out.

---

## 1. Branch and commit

| Item | Value |
|---|---|
| Branch | `feature-rust` (`git branch --show-current` → `feature-rust`) |
| Fork point / base commit | `1ae1077a04cc4dd682611a719b3db824b9783a98` — *Merge pull request #27 from HollisTech/feature-moveDevManager*, the tip of `main` when the branch was created |
| HEAD when the baseline was built | `f258978519b49dc657c809c6bde8eb5d50e74a83` — *docs(rust-conversion): inventory the existing UMDF driver* |
| Push status | **local only, not pushed.** |

The branch was created clean from `main`:

```
$ git status
On branch main
Your branch is up to date with 'origin/main'.
nothing to commit, working tree clean

$ git checkout -b feature-rust main
Switched to a new branch 'feature-rust'
```

The inventory and toolchain notes arrived in later, docs-only commits from
sibling cards on this same branch. They do not touch build inputs — so the
baseline binary is the build of `1ae1077`:

```
$ git diff --stat 1ae1077..HEAD -- ComPort App inc BuildTools htsvsp.sln directory.build.props packages.config .github
(no output)
```

**Not pushed on purpose.** A remote workflow does exist (`origin` =
`https://github.com/HollisTech/HtsVsp.git`; `.github/workflows/wdkbuild.yml`
runs on every push), so pushing `feature-rust` would immediately start a
Debug/x64 CI build. That is a separate decision from "capture the baseline", and
it was deliberately left to the owner. Everything below is reproducible from the
local branch.

---

## 2. Environment

| Component | Version | How it was read |
|---|---|---|
| Host OS | Windows 11 Pro, `10.0.26300` build `26300.10251` | `cmd /c ver`, `systeminfo` |
| Host name | `TRYST` (domain member workstation) | `systeminfo` |
| Visual Studio | **Professional 2026**, `18.12.12412.261` (`VisualStudio/18.12.1+12412.261`), install `C:\Program Files\Microsoft Visual Studio\18\Professional` | `vswhere.exe -all -prerelease -format json` |
| MSBuild | `18.12.3-1.26559.12+8df097b6f`, assembly version `18.12.3.55912` | `MSBuild.exe -version` |
| MSVC toolset | `14.52.37025` (`HostX86\x64`, `HostX64\x64`; v145) | compiler path in the build log |
| WDK (build targets + tools used by this build) | **NuGet** `Microsoft.Windows.WDK.x64.10.0.28000.2526` → `WDKContentRoot` = `packages\Microsoft.Windows.WDK.x64.10.0.28000.2526\`, WDK build `10.0.28000.0` | `directory.build.props`, `packages.config`, and the tool paths in the build log (`drvcat` reports `/set WdkVersion 10.0.28000.0 /set WdkAssemblyVersion 10.0.28000.2526`) |
| Windows SDK (headers/libs/rc/signtool used by this build) | **NuGet** `Microsoft.Windows.SDK.CPP{.x64,.arm64,}.10.0.28000.2526` → SDK `10.0.28000.0` | `directory.build.props`, `rc.exe`/`signtool.exe` paths in the build log |
| `WindowsTargetPlatformVersion` | `$(LatestTargetPlatformVersion)` → `10.0.28000.0` from the SDK NuGet package | `ComPort/htsvsp.vcxproj` + resolved include paths in the log |
| UMDF version built | **2.33**, minimum required 31 (`Using UMDF 2.33.` in the log) | build log |
| Windows Kits (installed on the machine, *not* used for the driver build) | SDK `10.0.{18362,19041,20348,22621,26100}.0`; WDK build dirs and tools for `10.0.22621.0` and `10.0.26100.0` under `C:\Program Files (x86)\Windows Kits\10\` | `ls` of `Include/`, `bin/`, `build/` |
| NuGet CLI | **not on `PATH`** (`nuget` → not found); `packages/` is already populated on this machine | `which nuget` |
| Rust (present, not used by this baseline) | `rustc 1.41.0 (5e1a79984 2020-01-27)`, `cargo 1.41.0`; `host: i686-pc-windows-msvc`, LLVM 9.0. `rustup toolchain list` → `stable-i686-pc-windows-msvc (default)` **and** `stable-x86_64-pc-windows-msvc` | `rustc -vV`, `rustup toolchain list` |
| Other | `cmake 4.1.2`, `git 2.56.1.windows.1` | `cmake --version`, `git --version` |

Two environment facts that decide whether the build works at all:

1. **The driver's WDK and SDK come from `packages/`, not from the machine.**
   `directory.build.props` imports `packages\Microsoft.Windows.WDK.x64.10.0.28000.2526\...`
   and the matching `Microsoft.Windows.SDK.CPP*` props for the selected
   `Platform`. Every tool the driver build invokes resolves into those packages:
   `stampinf.exe`, `inf2cat.exe`, `drvcat.exe` (WDK package) and `rc.exe`,
   `signtool.exe` (SDK package). The installed Windows Kits are *not* what builds
   the driver.
2. **A Visual Studio developer environment is required anyway.** The DDK targets
   hand `stampinf.exe` to the file tracker by name; without a `vsdevcmd`-style
   environment the tracker cannot resolve it (see §3.3). `vsdevcmd.bat` is also
   what puts MSBuild itself on `PATH`.

`vsdevcmd.bat` prints one harmless error on this machine before doing anything:

```
'vswhere.exe' is not recognized as an internal or external command,
operable program or batch file.
```

---

## 3. Build commands

### 3.1 The documented path

From `README.md` and `BuildTools/docs/build.md`, the project's build is the
BuildTools submodule script (toolset `VS2026`, and `build.ps1` defaults to
`Release` / `x64`):

```PowerShell
.\BuildTools\build.ps1 -toolset VS2026 -configurations Release -platforms x64
```

`build.ps1` itself does: NuGet restore (`packages.config` → `packages/`) →
locate WDK/SDK from the NuGet props → evaluate `vsdevcmd.bat` into its
environment (`getVsCmdScripts` + `Invoke-CmdScript`) → run MSBuild with
`/t:Build /p:BuildNumber=<n>` plus per-configuration `/p:configuration`,
`/p:platform` and three file loggers under `logs/`.

### 3.2 What was actually executed here

The agent sandbox that produced this document **cannot launch `powershell.exe`**
(the harness blocks it), so `build.ps1` could not be invoked directly. The script
was therefore reproduced step-for-step from `buildFuncs.psm1` (`doBuild`) as the
same two commands it runs — `vsdevcmd.bat` for the environment, then the same
MSBuild command line — from a batch file:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Professional\Common7\Tools\vsdevcmd.bat" -arch=amd64 -host_arch=amd64 -no_logo
cd /d C:\Users\markr\localdocs\git\gitHub\VirtualSerial
msbuild htsvsp.sln -t:Rebuild -p:Configuration=Release -p:Platform=x64 -p:BuildNumber=84 ^
  /verbosity:quiet /noLogo /nr:false ^
  "/clp::NoSummary;NoItemAndpropertiesList;ErrorsOnly;verbosity:quiet" ^
  "/flp:ShowCommandLine;ShowTimestamp;Verbosity=normal;LogFile=logs\Rebuild_Release_x64.log" ^
  "/flp2:ErrorsOnly;LogFile=logs\Rebuild_Release_x64_errors.log" ^
  "/flp3:WarningsOnly;LogFile=logs\Rebuild_Release_x64_warnings.log"
```

Equivalent single-line form for a normal (non-sandboxed) `cmd` or PowerShell
session, which is what a second person should run:

```cmd
call "C:\Program Files\Microsoft Visual Studio\18\Professional\Common7\Tools\vsdevcmd.bat" -arch=amd64 -host_arch=amd64 -no_logo
msbuild htsvsp.sln -t:Build -p:Configuration=Release -p:Platform=x64 -p:BuildNumber=84 /noLogo /nr:false /v:minimal
```

`-p:BuildNumber=84` is not a build.ps1 default — it is the value in
`inc/buildnumber.props` on this machine (that file is gitignored and regenerated
per build), and it is what makes `htsCommon.props` stamp
`DriverVer` into the INF. `build.ps1` passes a build number the same way.

### 3.3 Negative result worth keeping — MSBuild without `vsdevcmd`

Running the same solution with MSBuild directly from a plain shell (no WDK/VS
environment) **fails on the driver project**, while the three `App` projects
still build. Exact output, verbatim from `logs/baseline_msbuild_Release_x64.log`:

```
Building 'htsVsp' with toolset 'WindowsUserModeDriver10.0' and the 'Desktop' target platform.
TRACKER : error TRK0005: Failed to locate: "stampinf.exe". The system cannot find the file specified. [C:\Users\markr\localdocs\git\gitHub\VirtualSerial\ComPort\htsvsp.vcxproj]
```

Process exit code `1`. So: **`vsdevcmd.bat` (or `build.ps1`) is mandatory**; a
bare `msbuild htsvsp.sln` is not a valid build of this repo.

### 3.4 Second trap — bare `msbuild` defaults to Debug

`msbuild htsvsp.sln -t:Rebuild` with no `/p:Configuration` rebuilt
`bin\Debug\x64\` and left `bin\Release\x64\` untouched: the solution has no
"current" configuration of its own and the projects default to `Debug`
(`<Configuration Condition="'$(Configuration)' == ''">Debug</Configuration>`).
Always pass `-p:Configuration=Release -p:Platform=x64` explicitly.

---

## 4. Baseline build result — verbatim

`-t:Rebuild`, `Release|x64`, `BuildNumber=84`, toolset VS2026 (MSVC 14.52.37025),
WDK/SDK `10.0.28000.2526`. Full log: `logs/Rebuild_Release_x64.log` (253 lines,
kept on the build machine; console output
`logs/baseline_rebuild_console.txt`).

Console (`/clp` ErrorsOnly, so silence is success):

```
'vswhere.exe' is not recognized as an internal or external command,
operable program or batch file.
BUILD_EXIT=0
```

Tail of the file log:

```
Done Building Project "C:\Users\markr\localdocs\git\gitHub\VirtualSerial\App\FileTransfer\FileTransfer.vcxproj" (Rebuild target(s)).
Done Building Project "C:\Users\markr\localdocs\git\gitHub\VirtualSerial\htsvsp.sln" (Rebuild target(s)).

Build succeeded.
    0 Warning(s)
    0 Error(s)

Time Elapsed 00:01:53.17
```

`logs/Rebuild_Release_x64_warnings.log` and
`logs/Rebuild_Release_x64_errors.log` are **both empty**. The MSBuild step itself
reports exactly `0 Warning(s) / 0 Error(s)`.

Driver-specific steps, verbatim from the log:

```
DriverBuildNotifications:
  Building 'htsVsp' with toolset 'WindowsUserModeDriver10.0' and the 'Desktop' target platform.
  Using UMDF 2.33.
...
  Stamping x64\Release\htsvsp.inf
  Stamping [Version] section with DriverVer=12/22/2026,1.0.0.84
...
  htsvsp.vcxproj -> C:\Users\markr\localdocs\git\gitHub\VirtualSerial\bin\Release\x64\HtsVsp.dll
  Successfully signed: C:\Users\markr\localdocs\git\gitHub\VirtualSerial\bin\Release\x64\HtsVsp.dll
  Exported Certificate: C:\Users\markr\localdocs\git\gitHub\VirtualSerial/bin/Release/x64/HtsVsp.cer
...
  Signability test complete.
  Errors:
  None
  Warnings:
  None
  Catalog generation complete.
  C:\Users\markr\localdocs\git\gitHub\VirtualSerial\bin\Release\x64\htsVsp\htsvsp.cat
...
  Successfully signed: C:\Users\markr\localdocs\git\gitHub\VirtualSerial\bin\Release\x64\htsVsp\htsvsp.cat
```

Compiler command line for the driver (one line in the log; absolute
`C:\Users\markr\localdocs\git\gitHub\VirtualSerial\` prefixes elided as `C:\...\`)
— this is the authoritative statement of flags, defines and include roots for
behaviour parity:

```
CL.exe /c /Ix64\Release\ /IC:\...\packages\Microsoft.Windows.WDK.x64.10.0.28000.2526\c\Include\10.0.28000.0\km\\wdm /I..\inc /I..\clsocket\src
  /W4 /WX /Ox /Os /Oy- /Qspectre /guard:cf /GS /Gy /Zp8 /Gz /GR- /EHsc /Zc:wchar_t- /Zc:forScope /Zc:inline
  /D _WIN64 /D _AMD64_ /D AMD64 /D WIN32_LEAN_AND_MEAN=1 /D _WIN32_WINNT=0x0A00 /D WINVER=0x0A00 /D WINNT=1
  /D NTDDI_VERSION=0xA000012 /D _WINDLL /D _UNICODE /D UNICODE /D WIN32
  /D UMDF_VERSION_MAJOR=2 /D UMDF_VERSION_MINOR=33 /D UMDF_USING_NTSTATUS /D UMDF_MINIMUM_VERSION_REQUIRED=31
  device.cpp driver.cpp network.cpp queue.cpp ringbuffer.cpp
```

Link against `packages\...\WDK.x64.10.0.28000.2526\c\lib\wdf\umdf\x64\2.33\WdfDriverStubUm.lib`.
(`/I..\clsocket\src` is in the line but `clsocket/` does not exist in this
working tree and nothing includes from it — dead include path.)

---

## 5. Artifacts produced

Install package (this folder is what gets copied to a target machine):

| Path | Size | SHA-256 | Notes |
|---|---|---|---|
| `bin\Release\x64\htsVsp\HtsVsp.dll` | 140 112 | `6b4eecddd8f6efa13a2822e1855178288465a882dfc98a9c7f031e62a36bdc1f` | the UMDF 2.33 user-mode driver, test-signed |
| `bin\Release\x64\htsVsp\htsvsp.inf` | 6 274 | `9729c4beed29d3d9341e4abc776e08bee39ab39b9c9b9838f39a73158860084b` | stamped `DriverVer = 12/22/2026,1.0.0.84`, `Class=Ports`, `CatalogFile=htsvsp.cat` |
| `bin\Release\x64\htsVsp\htsvsp.cat` | 2 547 | `e5edf38e304e533709471f0e5625ddf7b8626b117d98c24f6dad25fa71d15b2a` | catalog, `drvcat /set WdkVersion 10.0.28000.0 /set WdkAssemblyVersion 10.0.28000.2526`, signed |

There is **no `.sys` file** — this is a UMDF (user-mode) driver, the binary is a
DLL.

Supporting outputs in the same directory: `HtsVsp.cer` (the test certificate,
784 bytes), `HtsVsp.lib`, `HtsVsp.exp`, `HtsVsp.pdb`. Tools built by the same
solution:

| Path | Size | SHA-256 |
|---|---|---|
| `bin\Release\x64\vspControl.exe` | 474 624 | `ae67eae9ba26fa84900371b526bb233777a22349ae6befe2521d3fb3b6190455` |
| `bin\Release\x64\FileTransfer.exe` | 700 416 | `e5c7e786afaae76b687c17b3f2570766ba879d80cbe824d219fae94ad7475c6a` |
| `App\unitTest\x64\Release\unitTest.exe` | 738 816 | `33f774908b574c23ee2238b4209dbe8f0c9402c7988f317601dbad675059a08e` |

**Hash reproducibility:** the INF is byte-identical across all three rebuilds
(`9729c4be…` before and after the clean rebuild, and again with
`.vcxproj.user` removed); the DLL, catalog and EXEs are **not** —
they embed timestamps/PDB GUIDs, so only the INF hash is a usable regression
anchor. Use the INF plus the behaviour in §6, not binary hashes, to compare the
Rust port against this baseline.

---

## 6. Current verification procedure

### 6.1 Automated: `unitTest.exe` (gtest) — 17 tests, all pass

This is the only automated test in the repo, and CI runs it
(`.github/workflows/wdkbuild.yml` → `.\App\unitTest\x64\Debug\unitTest.exe --gtest_output=xml:unit_test_results.xml`).

```
$ .\App\unitTest\x64\Release\unitTest.exe
[==========] 17 tests from 1 test suite ran. (4 ms total)
[  PASSED  ] 17 tests.
```

All 17 live in `App/unitTest/deviceManagerTest.cpp` and cover
`App/DeviceManager/DeviceManager.cpp` (install/uninstall/enable/disable/list via
`SetupDi*` against a mocked `ISystemApi` — `AddDeviceReturnsTrue`,
`RemoveDeviceSetupDiCallClassInstallerError`, `installDriverReturnsTrue`,
…). **Nothing tests the driver itself** (`ComPort/*.cpp` is not in this test
project). There is no test for the serial/IOCTL surface, the network data path,
or the ring buffer.

### 6.2 Manual: driver install and exercise on a test machine

There is no installer, no MSI, and no automated driver test. The current
procedure, from `README.md` §Installation and `App/vspControl/vspControl.cpp`:

1. Copy `HtsVsp.dll`, `htsvsp.inf`, `htsvsp.cat` (and `vspControl.exe`) to one
   directory on the target.
2. Admin shell. Install: `vspControl.exe --install .\htsvsp.inf`
   (→ `SetupDiCreateDeviceInfoList` → `SetupDiCreateDeviceInfo("PORTS")` →
   `SPDRP_HARDWAREID = UMDF\HtsVsp` → `DIF_REGISTERDEVICE` →
   `UpdateDriverForPlugAndPlayDevicesA(INSTALLFLAG_FORCE)`).
   `vspControl.exe --addDevice` does the same via `DiInstallDevice`.
3. Confirm the device exists and got a COM port:
   `vspControl.exe --listDevices` and/or
   `pnputil /enum-devices /deviceid "UMDF\HtsVsp"`, plus
   `vspControl.exe --listports`.
4. Exercise it — the only end-to-end use that is actually validated today is
   kernel debugging with WinDbg: `vspControl.exe --client|--server
   --port <n> [--ipaddress <host>]` (configures the network side over
   `IOCTL_HTSVSP_CONFIGURE`), the Xen host presents the pty for the guest's
   serial port, and WinDbg attaches to the comport. `FileTransfer.exe` is the
   file-based way to push bytes through the same port without WinDbg.
5. Uninstall: `vspControl.exe --uninstall .\htsvsp.inf` (`DIF_REMOVE` per
   matching device, then `SetupUninstallOEMInf(SUOI_FORCEDELETE)`), or
   `ComPort\removeDriver.ps1` (same thing with `pnputil`).
   `ComPort\installDriver.ps1` installs via `devcon.exe install htsvsp.inf
   UMDF\HtsVsp` and **requires `devcon.exe` next to it** — it is not in the repo.

Preconditions this procedure carries, not stated in the README:

* Driver signing: the package is signed with the machine-generated WDK test
  certificate `CN=WDKTestCert markr,132566029814813837`
  (thumbprint `F44B423E1019CC0D5B4A4391AE47EE4AA1C29CDA`, present in
  `CurrentUser\My`, valid 2021-01-31 → 2031-01-30, SHA-1 signature). Whether a
  target machine needs test-signing mode / the cert in `TrustedPublisher` for
  this to install was **not** determined here — README leaves it open too ("TBD:
  do self signed certs require test mode?").
* `signing.json` (thumbprint for `BuildTools/signobject.ps1`) and `sympath.json`
  (symbol store) are **gitignored but present** on this machine. `sympath.json`
  being present is what makes the `StoreSymbols` target run — the build shows
  `SYMSTORE: Number of files stored = 7` and pushes symbols to
  `\\nasrack\Homeshare\symbols`. On a machine without those files that step
  silently disappears. Note the two signing thumbprints differ
  (`F44B423E…` used by MSBuild `DriverSign` vs `7b2da42f…` in `signing.json`).

### 6.3 What "parity" will have to mean

Because §6.1 only covers the DeviceManager helper, a Rust port of `htsvsp`
cannot be checked by running the existing test suite. The baseline facts that
*are* checkable are: the INF/package shape in §5, the build flags and UMDF
version in §4, and on-hardware behaviour driven by hand per §6.2. Behavioural
facts to compare against are enumerated in `01-inventory.md` §10.

---

## 7. Reproducibility checklist

A second person, from a clean clone, needs:

1. `git fetch` the submodule: `BuildTools` is a submodule
   (`https://github.com/HollisTech/BuildTools.git`, pinned to
   `4505add1b96a26322b87a1000d83fffd57d1fbad`) — the build scripts live there.
2. NuGet restore, because `packages/` is gitignored:
   `nuget restore packages.config -PackagesDirectory packages`. This pulls the
   WDK/SDK `10.0.28000.2526` packages the build imports.
3. Visual Studio 2026 with the C++ workload (MSVC 14.52), and `vsdevcmd.bat`
   evaluated before MSBuild (§3.3). The installed WDK is *not* strictly needed
   for the driver build: every driver tool resolved from the NuGet packages, so
   the "driver development" workload is not a verified requirement — only the
   MSVC toolset plus `vsdevcmd` are (§2 item 1).
4. `-p:Configuration=Release -p:Platform=x64 -p:BuildNumber=<n>` passed
   explicitly (§3.4).
5. Nothing else: `inc/ntverp.h` and `inc/buildnumber.props` are generated by the
   `VersionFiles` target, which shells out to
   `powershell.exe` from inside MSBuild (`htsCommon.targets`) — that works even
   though the outer shell here could not start PowerShell. Note this host has no
   `nuget` on `PATH` (§2); step 2 needs it installed or the packages restored by
   hand.
6. Not required to compile, and **measured not to change the result**:
   `ComPort\htsvsp.vcxproj.user` is gitignored and untracked here and carries
   `SignMode=TestSign` for `Release|x64` plus a remote-debugger name for
   `Debug|x64`. A clean clone will not have it. A full `Release|x64` rebuild with
   that file moved aside succeeded identically — `Build succeeded`, 0 warnings,
   0 errors, both binaries signed with the same `/sha1
   F44B423E1019CC0D5B4A4391AE47EE4AA1C29CDA` (log kept in
   `logs/nouser_Rebuild_Release_x64.log`) — so the file is
   convenience, not a build dependency. `signing.json` and `sympath.json` are
   also gitignored; their *absence* only removes the `SignCabs`/`StoreSymbols`
   steps (symbols go to `\\nasrack\Homeshare\symbols`), it does not fail the
   build.

---

## 8. Discrepancies found while recording this

* **`02-toolchain-and-api-notes.md` Appendix A says the WDK is not installed**
  ("no `wdf` subdirectory … `stampinf`/`inf2cat`/`signtool`/`makecert` and the
  UMDF headers/lib are absent"). Measured on the same host on the same day, that
  is wrong: `C:\Program Files (x86)\Windows Kits\10\Include\wdf\{kmdf,umdf}` is
  present with UMDF versions `1.9 … 2.33`, `Include\wdf` is a sibling of the
  per-SDK `Include\10.0.x` folders (which is why looking under
  `Include\10.0.26100.0\wdf` misses it), and
  `bin\10.0.26100.0\x64\{stampinf,signtool,makecert}.exe` plus
  `bin\10.0.26100.0\x86\Inf2Cat.exe` all exist, with WDK build dirs
  `build\10.0.{22621,26100}.0` and `Redist\10.0.26100.0` present. A WDK
  (26100) *is* installed. It just is not the WDK the driver builds against —
  that comes from the `10.0.28000.2526` NuGet packages (§2).
* **README "developed using Visual Studio 2022 and WDK 10.0.26100.1"**: the
  recorded build uses VS **2026** (MSVC 14.52) and the **NuGet** WDK/SDK
  `10.0.28000.2526`. The README pairing is stale, and the build script's default
  toolset is `EWDK`, not either of them.
* **`01-inventory.md` §9.1** records `/W4 /WX` for the driver and `/MT` for
  vspControl — both confirmed in this build's command lines. It also notes the
  UMDF 2.15/2.33 asymmetry between ARM64 and x64 configurations; this baseline
  builds x64 only, and got `Using UMDF 2.33.`.
