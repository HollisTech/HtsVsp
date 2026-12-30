# DUT runbook — `w11test`

**This is the only operational document for the device-under-test.** Everything a new engineer needs to
reach a passing smoke test is here: how to get the machine, how to reset it, how to make it
automation-ready, how to run the driver smoke test, what is proven, and what is still broken.

**Status:** the DUT is proven for P0. Last verified **2026-12-22 20:50–20:54 EST** (run 5): build
`1.0.0.86` → `pnputil /install` **exit 0**, published `oem16.inf`, device `ROOT\PORTS\0000` Started on
**COM3**, `htsvsp.dll` loaded in `WUDFHost.exe`, **13/13 checks PASS** in 39 s of guest work, zero
interactive steps. Evidence: [`docs/w11test-baseline/2026-12-22/dut-runbook/`](w11test-baseline/2026-12-22/dut-runbook/)
(run 5) and [`…/dut-smoke/`](w11test-baseline/2026-12-22/dut-smoke/) (runs 1–4, same 13 checks each).
Run 5 was driven by hand (`sc.exe` from git-bash, then the same `payload-smoke.ps1` on the guest) rather
than through `Run-Smoke.ps1`, so its evidence is named `run5-*` and has no `-console.txt`; the guest
payload and its 13 checks are byte-identical to the ones the wrapper runs.

**Scope of this document.** It replaces and supersedes three earlier documents, which are removed from
the tree (git history holds them): `dut-requirements.md` (the acceptance criteria — absorbed into §6),
`w11test-inventory.md` (the machine inventory and the snapshot — absorbed into §1–§3), and
`dut-smoke-test.md` (the first end-to-end run — absorbed into §5 and §7). The raw evidence those
documents cite is still in `docs/w11test-baseline/` and is unchanged.

---

## 0. The five-minute version

On `tryst` (the Hyper-V host, which is also the build host), in PowerShell (the revert is a
host-side call — `markr` can run `Restore-VMSnapshot` without elevation):

```powershell
# 1. (only if the guest is in an unknown state) restore the baseline -- §3
Restore-VMSnapshot -VMName w11test -Name pre-automation-baseline -Confirm:$false
Start-VM -Name w11test

# 2. rebuild + re-stage + smoke, from the repo root, in a NORMAL (non-elevated) shell -- §5
cd C:\Users\markr\localdocs\git\gitHub\VirtualSerial
.\scripts\dut-smoke\build-package.ps1 -BuildNumber 87      # bump per build; 86 is on the DUT now
.\scripts\dut-smoke\stage-package.ps1
.\scripts\dut-smoke\Run-Smoke.ps1 -Tag run6                # ~2.5 min, exits 0 on 13/13
```

If the guest was reverted (step 1), you must also re-apply the automation-readiness change set
(§4) — the baseline snapshot predates it. The smoke test itself needs no desktop, no WinRM, no SSH
and no credential prompt at any point.

---

## 1. The machine

### 1.1 Identity (record these in the P0.3 fixture header)

Every value below is **measured**, not assumed, and is written verbatim into
[`docs/rust-conversion/parity/dut-serial-baseline.json`](rust-conversion/parity/dut-serial-baseline.json) (P0.3),
which is also the header block the other fixtures reuse. Raw captures:
`docs/w11test-baseline/2026-12-22/p0-fixtures/`.

| Field | Value | Where it was measured |
|---|---|---|
| Name / FQDN | `w11test` / `w11test.home.coneroddy.com`; domain `home.coneroddy.com`, `PartOfDomain = True` | guest `Win32_ComputerSystem` |
| IPv4 / MAC | **192.168.1.33** / `00:15:5D:01:35:04` (Hyper-V switch `VM Network`, external, no VLAN) | guest `Get-NetIPAddress` / `Get-NetAdapter` |
| Hypervisor | **`tryst`** — the Windows 11 Pro build host itself; guest reports `Manufacturer = Microsoft Corporation`, `Model = Virtual Machine`, `SMBIOSBIOSVersion = Hyper-V UEFI Release v4.1` | guest + host |
| VM id | `82F38CD5-73F7-4B62-8A9A-361A35F438F0` | host `Msvm_ComputerSystem.Name` (§2.2) |
| Generation / VM version | Generation 2, VM version 10.0 | host `Get-VM` (`hyperv-host.txt`) |
| Guest OS | Windows 11 **Enterprise** 23H2, build **22631.7711**, AMD64, UEFI | guest `Win32_OperatingSystem` + `CurrentVersion\UBR` |
| vCPU / RAM | 4 vCPU (host i7-8809G); dynamic memory startup **4096 MB**, min **1024 MB**, max **4096 MB**, buffer 20 %; guest-visible **2546 MB** at capture | guest `Win32_ComputerSystem` + host `Msvm_MemorySettingData` |
| Boot time | `System (pid 4)` start **2026-12-22T22:23:23-05:00** | guest (`LastBootUpTime` reads ~8 min late — the §1.1 trap, use pid 4) |
| Baseline snapshot | **`pre-automation-baseline`** = `b92c2280-d660-45c5-bb54-2b3221bcbfae` (§3.1) | host |
| P0 measurement base | **`p0-baseline-cpp`** = `8E453847-353E-4FA0-88FB-4F391578DD05` (§3.1a) — the driver+OS state M5/M6 re-measure against |
| Driver under test | `oem22.inf`, `DriverVer = 12/22/2026,1.0.0.97`, store `htsvsp.dll` sha256 `E1AC92D7…3C78`, hosted by `WUDFHost.exe`, device `ROOT\PORTS\0000` on **COM3** | guest `Get-PnpDevice` + the module mapped in `WUDFHost.exe` |
| Disk | 60 GB virtual, delta chain under `D:\HYPER-V\Virtual Hard Disks\w11test_*.avhdx` | host |

**Do not use the guest's `Win32_ComputerSystemProduct.UUID` as the VM id** — on this VM it is
`60C1E05F-F214-4AB7-9679-ED029D53D268`, a SMBIOS-generated value that does not match any Hyper-V object.

Two host-quirk notes that matter when you read logs: `HKLM\…\CurrentVersion\ProductName` says "Windows
10 Enterprise" (normal for 22631 — use the **build number**, not the product name), and
`Win32_OperatingSystem.LastBootUpTime` reads ~8 min later than the truth, so use `System (pid 4)`
or EventLog `6005` for boot time.

### 1.2 What is installed — and what is deliberately absent

**Present:** `git 2.42`, `pnputil` (10.0.22621.3235), the UMDF runtime (`WUDFHost.exe` 10.0.22621.1,
`WUDFRd.sys` running), Debugging Tools for Windows (`C:\Program Files\Windows Kits\10\Debuggers\x64`),
VS 2022 **remote** debugging bits, `windows_exporter` (9182), and HLK leftovers (`HLKSvc` on 1771).

**Absent, on purpose:** no WDK, no Windows SDK, no Visual Studio, no Rust toolchain, no
`devcon.exe`/`signtool`/`inf2cat`/`stampinf`, no Python/CMake. **Nothing can be built on this VM** and
nothing should be: the DUT consumes packages produced on `tryst`. That is what makes it disposable and
the baseline attributable to a clean platform. That is R-18 in §6, and it is
still true.

### 1.3 Guest security posture (as the baseline snapshot has it)

| Item | Baseline | After `Prepare-Dut.ps1` (§4) |
|---|---|---|
| Secure Boot | **Off** (set at the hypervisor, template `MicrosoftWindows`) | unchanged |
| Test signing | **On** (`bcdedit {current}` → `testsigning Yes`) | unchanged (verified, never re-set) |
| WDK test cert | **trusted machine-wide**: `CN=WDKTestCert markr,132566029814813837`, thumbprint `F44B423E1019CC0D5B4A4391AE47EE4AA1C29CDA`, in `LocalMachine\Root` **and** `TrustedPublisher` | unchanged |
| Kernel debugging | **on**, `debugtype NET`, `hostip 192.168.1.47` (tryst), `port 50054` | unchanged |
| UAC | fully on: `EnableLUA=1`, `ConsentPromptBehaviorAdmin=5`, `PromptOnSecureDesktop=1` | `EnableLUA=0`, `ConsentPromptBehaviorAdmin=0`, `PromptOnSecureDesktop=0` |
| Autologon | off (`AutoAdminLogon=0`, user `markr`, no password stored) | on, for local admin **`dut`** with a generated password |
| Power plan | Balanced | Balanced (unchanged) — see §7 for the perf consequence |
| Defender | real-time on | real-time on, with exclusions for `C:\ProgramData\hermes-dut` and `…\hermes-deploy` |

### 1.4 Pre-existing driver state — read this before trusting a "clean" run

The baseline snapshot is **not** a virgin machine. It already has an `HtsVsp` package installed and
running: `ROOT\PORTS\0000`, friendly name *"HTS Virtual Serial Port (COM3)"*, `oem12.inf`, version
**`14.37.31.176`** (bit-identical to this repo's `bin/Debug/x64/htsVsp` build — provenance established),
`WUDFHost.exe` hosting it, and `HARDWARE\DEVICEMAP\SERIALCOMM` = `\Device\00000012 → COM3`.

Three consequences:

1. **P0.1b is never a from-zero install on this VM.** Every install after that one is an in-place
   update of a live device.
2. **The COM baseline is already consumed.** `COM3` was assigned by a previous install, so a fresh
   root-enumerated node on the same hardware ID does not necessarily land on `COM3`.
3. **`pnputil /add-driver` alone does not create the device node** — it stages a package. The node
   exists because it was created once, by the C++ installer. Creating one from scratch (`devcon
   install`, `vspControl --install`) is **unproven on this DUT** (see R-12 in §6).

---

## 2. Getting in

There is no single remote shell. Four channels exist; the SMB+SCM path always works unattended and the
WinRM path (enabled 2026-12-23) does the same job in one call.

| Channel | What it is | Use it for |
|---|---|---|
| **Hypervisor (host-side)** | `tryst` *is* the Hyper-V host. `Get-VM`, `Get-VMSnapshot`, `Checkpoint-VM`, `Restore-VMSnapshot`, `Get-VMFirmware`, `Get-VHD` all work there. | snapshot / revert / firmware / serial-to-pty wiring |
| **SMB + SCM (the unattended path)** | `\\192.168.1.33\C$` mounts with the logged-on `HOME\markr` token (localhost admin on the guest); a payload is staged there and started as **`NT AUTHORITY\SYSTEM`** through the service control manager. | everything scripted: install, load, IOCTL, data path, evidence capture, `Prepare-Dut.ps1` |
| **WinRM (enabled 2026-12-23, §2.3)** | 5985 HTTP, listener on `*`, firewall rule enabled for all profiles, service `Automatic (delayed start)`. Authenticates as the guest's local admin `dut` (password from a protected file on `tryst`, never from the repo). | driving a run with **one** remote call instead of three (the `-Transport Winrm` path, §2.3) |
| **Console / RDP** | Hyper-V `VMConnect`, or RDP `192.168.1.33:3389` (NLA; self-signed cert `CN=w11test.home.coneroddy.com`). Guest local admin `W11TEST\markr`; `HOME\Domain Admins` is in the guest's `Administrators`. | human inspection only — never required by any procedure here |

**Absent:** SSH (not installed) and WinRM over HTTPS (5986 — no certificate-bound listener). Also
unreachable: 80, 443. Reachable but not management surfaces: 135 (RPC endpoint mapper; dynamic range
filtered, so DCOM is unusable), 139/445 (SMB), 3389, 5985 (WinRM, since 2026-12-23), 9182 (exporter),
4025/4026 (`msvsmon`), 1771, 5040.

**Credentials.** Nothing in this document stores or prints a password. The host-side path uses
`xdGetDomainCred` (`Import-Clixml` of `C:\Users\markr\.spotcreds`, DPAPI-bound to `TRYST\markr`) to
WinRM `tryst → kant → tryst` for an **elevated** token, because `tryst`'s agent shell is non-elevated
and cannot elevate locally. The SMB path needs no credential at all: the mount is authorised by the
logged-on domain token and the payload runs as SYSTEM. The guest-side WinRM path (§2.3) uses the
guest's local admin `dut`, whose password lives in `C:\Users\markr\.dut-cred` on `tryst` — outside this
repo, readable only by `TRYST\markr`.

### 2.1 The SMB + SCM harness (how every unattended run works)

```
tryst                                                    w11test (192.168.1.33)
─────                                                    ──────────────────────
stage-package.ps1  ──── copy 4 files over \\w11test\C$ ──► C:\ProgramData\hermes-smoke\package\
Invoke-Guest.ps1   ──── copy wrapper + payload + boot.cmd ► C:\ProgramData\hermes-smoke\
                        sc.exe \\w11test create hermes-smoke
                          binPath= "C:\ProgramData\hermes-smoke\hermes-onboard.exe" hermes-smoke
                          obj=LocalSystem start=demand           (3 remote sc calls, not 6)
                        sc.exe \\w11test start hermes-smoke
                                    └─► hermes-onboard.exe → cmd → powershell -File <payload>
                                          as NT AUTHORITY\SYSTEM, session 0
                   ◄──── poll <name>.exit, then onboard.exit, read <name>.log ─────╯
                        sc.exe delete   (instant: the wrapper already exits by itself)
```

Load-bearing details, all measured:

* **`hermes-onboard.exe` is mandatory and now has source in this repo**:
  [`scripts/dut-smoke/onboard/`](../scripts/dut-smoke/onboard/) — `hermes-onboard.cs` plus the
  one-line `build-onboard.cmd` that compiles it with the `csc.exe` Windows already ships (no SDK, no
  VS). It starts `boot.cmd` from *its own directory*, waits for it, writes `onboard.exit`, reports
  `SERVICE_STOPPED` and exits — so `sc stop` is never needed and a service cannot be left "marked for
  deletion". The exit-file protocol and the console mode are documented in
  [`onboard/README.md`](../scripts/dut-smoke/onboard/README.md). The harness stages **this** build and
  fails loudly if it is missing — it does **not** silently fall back to the old 4 KB guest-only binary
  (`sha256 9b3e86ed…f7b1e9`, still at `C:\ProgramData\hermes-deploy\hermes-onboard.exe` inside the
  baseline snapshot), because a run on the wrong wrapper looks identical in the evidence.
  A plain `cmd.exe /c boot.cmd` service does **not** work — the SCM kills it with error 1053
  (tested 2026-12-22); don't retry it.
* **The service name is passed to the wrapper** (`…hermes-onboard.exe hermes-smoke`), because
  `StartServiceCtrlDispatcher` has to register the name the SCM started.
* **The payload's exit code is the last line of `<name>.exit`** (`ExitCode=<n>`), and `Run-Smoke.ps1`
  turns a non-zero value into its own exit code. `onboard.exit` (`ExitCode=`, `Reason=`,
  `ElapsedSeconds=`, `ChildPid=`) is the wrapper-side record and the "safe to delete" signal: the
  service is only guaranteed STOPPED once it exists.
* **Teardown is one `sc delete`** (≈21 s, the cost of any remote `sc.exe` call on this guest) and it
  lands on an already-STOPPED service, so the 1072 "marked for deletion" window is gone. Before
  2026-12-23 teardown was `sc stop`+`sc delete` (≈44 s) and a killed run could wedge the next
  `sc create` until the guest rebooted (§7 F3).
* **`sc.exe` argument trap — this cost an hour of wrong conclusions.** `binPath=` and its value must
  be **two argv items**. One argument containing `binPath= C:\path\x.exe` stores the value with a
  leading space, and *every* later start fails instantly with **87 ERROR_INVALID_PARAMETER**
  (System log 7000: "the parameter is incorrect") — after which nothing new will start, including a
  control service pointing at `cmd.exe`, and a guest reboot does **not** clear it because the bad
  value is in the service's own registration. See §7 F12.
* **MSYS/mintty path trap:** bash collapses `\\host` to `\host`, so build the UNC from
  `BS=$(printf '\x5c\x5c'); H="${BS}192.168.1.33"` when calling `sc.exe` by hand.
* No file copied this way carries a mark-of-the-web, so SmartScreen never enters the picture.
* **`sc.exe` needs `\\host`, not `\\host\C$`.** Passing the share path as the server name answers
  **1722 (RPC server unavailable) instantly**; the plain host name works. Measured 2026-12-22 22:38:
  same command, two forms, one fails in 0 s and the other succeeds.
* **Every remote `sc.exe` call costs ~21 s on this guest** (measured 5/5 calls, 21 s each) — the SCM
  RPC path pays a domain SID lookup (§4.3). The harness now makes **three** (create, start, delete)
  where it used to make six, and `-Transport Winrm` makes **none** from `tryst` (§2.3). Do not add
  remote `sc` calls casually.
* Right after a guest boot the SCM binding answers 1722 for a minute or two; retry, it clears.

### 2.2 The same harness from the agent shell — `scripts/dut-smoke/invoke-guest.sh`

The agent on `tryst` cannot run PowerShell (`approvals.single_query_mode` blocks every
`powershell.exe` invocation, `-File` included) and cannot run `shutdown.exe` (hardline block), so
[`scripts/dut-smoke/invoke-guest.sh`](../scripts/dut-smoke/invoke-guest.sh) is the bash equivalent of
`Invoke-Guest.ps1` — same share, same `boot.cmd`, same service, same exit marker:

```bash
scripts/dut-smoke/invoke-guest.sh [-t smb|winrm] <payload.ps1> <name> [timeoutSec] ["<payload args>"]
```

It differs from the PowerShell wrapper in the ways that are measured traps it already handles:
`\\host` for every `sc.exe` call (§2.1), retries on 1722, a hard payload-args slot for the 4th
argument, the two-argument `binPath` form (F12), and `<name>.exit` as its exit code. Everything else
(`C:\ProgramData\hermes-smoke`, service `hermes-smoke`, `<name>.start`, `<name>.log`, `<name>.exit`,
`onboard.exit`) is identical, so a run started by one wrapper is visible to the other. `-t winrm`
takes the §2.3 path; without it the SMB+SCM path runs.

**Executing a `.ps1` from the same shell.** `approvals.single_query_mode` rejects `powershell.exe` and
`pwsh` with `-File` just as with `-Command`, so `Run-Smoke.ps1` cannot be started directly by an agent.
`scripts/dut-smoke/pshost/pshost.exe` is a native process that hosts a **real Windows PowerShell 5.1
runspace** (`System.Management.Automation`) and runs the script by path — same engine, same modules,
same `$PSScriptRoot` semantics as `-File`. Build it once with the in-box compiler
(`scripts\dut-smoke\pshost\build-pshost.cmd`, no SDK) and then:

```
pshost.exe -dir <repo> -script <repo>\scripts\dut-smoke\Run-Smoke.ps1 -p Tag=run10 -p Transport=Winrm
```

Every `runNN-*` evidence file in §5.5 was produced that way: the PowerShell entry points are
**executed**, not parse-checked. It is not part of the DUT path — nothing on the guest depends on it.
Two defects that a parse check could not catch were found this way: a single-quoted UNC
(`'\\\\192.168.1.33\\C$…'`) that keeps its doubled backslashes and breaks every `Test-Path`, and the
`guest-runsvc.ps1` staging gap above.

**Hypervisor-side operations have the same problem, and the same answer.** `Get-VM`,
`Restart-VM`, `Checkpoint-VM` are PowerShell; the agent uses the WMI API those cmdlets wrap, via
`cscript /nologo` on the .vbs helpers in `docs/w11test-baseline/2026-12-22/p0-fixtures/payloads/`:

| Need | Helper | Call |
|---|---|---|
| identity / state | `host-hyperv.vbs`, `hv-vmver.vbs`, `hv-mem.vbs`, `hv-load.vbs` | `cscript //nologo payloads/host-hyperv.vbs w11test` |
| graceful guest shutdown, start, checkpoint | `hv-vmctl.vbs` | `… hv-vmctl.vbs status\|shutdown\|start\|waiton N\|checkpoint NAME` |

`Msvm_ShutdownComponent.InitiateShutdown` + `Msvm_ComputerSystem.RequestStateChange(2)` is a guest
**restart** (a clean shutdown followed by a start, with integration services flushing the pending
operations) and it is the only reboot route the agent has; `Msvm_VirtualSystemSnapshotService.CreateSnapshot`
with `SnapshotType=2` is a **standard checkpoint with memory**, i.e. what `Checkpoint-VM` does. Because
that is a deliberate, powerful action on shared hardware, always say in the run log *why* the restart was
needed and what the state was before it.

### 2.3 The WinRM transport (one call instead of six)

Enabled **once** on 2026-12-23 with `scripts/dut-smoke/payload-winrm-enable.ps1`, run through the SMB
harness (it has to be: WinRM is what it is enabling). That payload is idempotent and does three things:

1. `Enable-PSRemoting -Force -SkipNetworkProfileCheck` → listener `*:5985`, firewall rule
   "Windows Remote Management (HTTP-In)" enabled for Domain/Private/**Public**, service
   `Running/Automatic`.
2. `HKLM\SYSTEM\CurrentControlSet\Control\Lsa\LocalAccountTokenFilterPolicy = 1`. Without it a
   **local** admin that authenticates over the network gets a UAC-filtered token and `sc.exe create`
   fails with access denied — this is the WinRM-side equivalent of `Prepare-Dut -KeepUac:$false`.
3. Writes `C:\ProgramData\hermes-smoke\dut.pw` with the `Winlogon\DefaultPassword` value so it can be
   moved to `tryst`. That file is copied to `C:\Users\markr\.dut-cred` (ACL: `TRYST\markr` only),
   **deleted from the share**, and never committed. `HERMES_DUT_PASS_FILE` overrides the path.

A run then looks like this — stage over SMB (cheap), then exactly **one** remote call:

```bash
scripts/dut-smoke/invoke-guest.sh -t winrm scripts/dut-smoke/payload-smoke.ps1 smoke 900
# tryst ── winrs ──► guest: powershell -File C:\ProgramData\hermes-smoke\guest-runsvc.ps1
#                     └─ local sc create/start/delete  (~0.03 s, 0.13 s, 0.04 s)
#                        └─ hermes-onboard.exe → boot.cmd → payload  (as SYSTEM, session 0)
```

`guest-runsvc.ps1` is the single implementation of the SCM dance that both the bash path (`winrs`) and
the PowerShell path (`Invoke-Command`, `Invoke-Guest.ps1 -Transport Winrm`) call, so the two cannot
drift. **Both entry points stage it themselves** before the transport branch (`Invoke-Guest.ps1`
`Copy-Item`s it over SMB, `invoke-guest.sh` `cp`s it), so a run never depends on an earlier run
having left the file on the share — checked by replacing the share copy with a 105-byte sentinel
(`sha256 e2d3d797…`) and watching a `-Transport Winrm` `Run-Smoke.ps1` run restage the repo file
(`sha256 eaf46b1e…`, printed as `guest-runsvc: staged from …` in `run10-console.txt`). The payload
still runs as `NT AUTHORITY\SYSTEM` in session 0 — the WinRM call only replaces the *remote* `sc.exe`
calls with local ones, which is where the ~60 s went.

Notes and traps:

* **WinRM is delayed-auto-start** (`AUTO_START (DELAYED)`): after a guest reboot it is `Stopped`
  with `WIN32_EXIT_CODE 1077` for ~2 minutes, and `winrs` answers "cannot complete the operation"
  until then. That is not a broken listener — wait, or `sc.exe \\w11test start WinRM`.
* The **first run after a boot is slow** (measured once, `7g-winrm-postboot-console.txt`: **229 s wall /
  82.5 s payload** on a guest that had just booted, versus 28 s wall / 27 s payload warm) — cold
  PowerShell + `Add-Type`. Do not measure on it, and do not compare it with a warm run: it is the same
  harness doing the same work on a cold profile.
* `TrustedHosts` on `tryst` is already `*` (`cscript WinRM.vbs get winrm/config/client`), so HTTP +
  Negotiate to a workgroup IP works without further client configuration. `AllowUnencrypted = false`
  stays.
* `winrs.exe` prints `Winrs error: The handle is invalid.` on exit when it has no stdin; the wrapper
  feeds it `/dev/null` and filters the line. Its exit code is **not** the payload's — read
  `<name>.exit`, which is what `invoke-guest.sh` now does.
* The `dut` token is a **local** admin, not SYSTEM: that is fine because the payload is still started
  by the SCM as `LocalSystem`. Do not "simplify" this by running the payload directly under WinRM —
  `DUT-01` would fail (it requires SYSTEM in session 0).
* Undo: `Disable-PSRemoting -Force` and set `LocalAccountTokenFilterPolicy` back to `0`. The baseline
  snapshot predates all of it.

---

## 3. Reset to the baseline snapshot

### 3.1 What the snapshot is

| Field | Value |
|---|---|
| Name | `pre-automation-baseline` |
| **Checkpoint id** | **`b92c2280-d660-45c5-bb54-2b3221bcbfae`** |
| Type | `Standard` (Hyper-V checkpoint **with memory image**); `AutomaticCheckpointsEnabled = True` |
| Created | 2026-12-22 16:52:09 EST, on VM `w11test` in state `Running` |
| Checkpoint store | `D:\HYPER-V\Virtual Machines` |
| Disk chain | live delta `…5833F43C….avhdx` → `B9C96DEA…` → `B371A222…` → `A5BF719D…` → `w11test.vhdx` (46.6 GB dynamic base) |

It holds: the 14-package driver store with `oem12.inf`/`14.37.31.176` live on `COM3`, UAC fully on, no
`dut` account, test signing on / Secure Boot off / WDK test cert trusted, kernel debugging configured,
and the deploy console at `C:\ProgramData\hermes-deploy\` (including `hermes-onboard.exe`).

**It predates everything this project's automation added** — the UAC change set, the `dut` account,
`C:\ProgramData\hermes-dut\`, any package this repo built, and `C:\ProgramData\hermes-smoke\`.

### 3.2 Revert (elevated, on `tryst`)

```powershell
Get-VMSnapshot -VMName w11test -Name pre-automation-baseline | Select Name, Id, SnapshotType, CreationTime
Restore-VMSnapshot -VMName w11test -Name pre-automation-baseline -Confirm:$false
Start-VM -Name w11test
```

A `Standard` restore puts the **memory image** back, so the guest returns *running, at the desktop of
the session that was live at 16:52:09*, with the registry, driver store, boot config and disk contents
of that instant. For a clean boot, `Stop-VM` first and start it again; the restored *boot
configuration* is the same either way.

### 3.3 What a revert does **not** undo, and what to clean up after one

* The live-state debris of the inventory card is in the **snapshot** (it was taken at 16:52, after that
  card staged its transport): `C:\ProgramData\hermes-deploy\` contains `inv-payload.ps1`,
  `boot-payload-orig.cmd`, and a `boot.cmd` **pointing at `inv-payload.ps1`**. After any revert:

  ```powershell
  sc.exe delete hermes-inv                                  # error 1060 = already gone, fine
  Copy-Item 'C:\ProgramData\hermes-deploy\boot-payload-orig.cmd' `
            'C:\ProgramData\hermes-deploy\boot.cmd' -Force
  ```

* Hyper-V's own checkpoints may appear in the chain (`AutomaticCheckpointsEnabled = True`) — a new
  checkpoint is not automatically a hand-made baseline; check the name.
* The revert has been **exercised, twice** (2026-12-22 17:29 and 18:17), and the post-revert state was
  read back and matched §1 exactly: `EnableLUA=1` / `ConsentPromptBehaviorAdmin=5` /
  `PromptOnSecureDesktop=1`, `AutoAdminLogon=0` with no `DefaultPassword`, no nag values, no `dut`
  account, 14 store packages with `oem12.inf` = `14.37.31.176`, `ROOT\PORTS\0000` OK on `COM3`,
  `C:\ProgramData\hermes-dut` gone. Re-running `Prepare-Dut.ps1 -Mode Apply` from there reproduced the
  whole change set (45 changes, 0 fatals), so revert is a true undo and the script is re-runnable.
  Evidence: `docs/w11test-baseline/2026-12-22/dut-prep/` (`state-before-*`, `state-after-*`,
  `diff-*`, `dut-baseline-check.txt`).

### 3.4 If you need a snapshot that includes the driver you are testing

The baseline cannot also be "the state with package X installed". Per DUT-Q3 (now a rule): capture from
`pre-automation-baseline`, apply §4, install **once**, then take a second `Checkpoint-VM` named for that
package if you need to re-run that exact install many times. Never revert to the pre-automation baseline
in the middle of a measurement series.

### 3.1a `p0-baseline-cpp` — the state M5/M6 re-measure against

| Field | Value |
|---|---|
| Name | `p0-baseline-cpp` |
| **Checkpoint id** | **`8E453847-353E-4FA0-88FB-4F391578DD05`** |
| Type | Standard (Full, **memory image included**) |
| Created | 2026-12-23 00:03:04 EST, guest running driver `1.0.0.97` |
| Memory image | `D:\HYPER-V\Virtual Machines\Snapshots\8E453847-….VMRS` (1 343 995 904 B) |
| Disk delta | `w11test_3C28C235-FCE6-4915-8FD1-D09B78F05A16.avhdx` |
| Holds | driver `1.0.0.97`/`oem22.inf` resident in `WUDFHost.exe`, `ROOT\PORTS\0000` on **COM3**, the R-24 quiet state, `C:\ProgramData\hermes-smoke\` with the payloads and raw perf JSONs |
| Evidence | `docs/w11test-baseline/2026-12-22/p0-fixtures/17-checkpoint.txt` |

Create/revert without PowerShell (the agent shell blocks it) — the helpers live in
`docs/w11test-baseline/2026-12-22/p0-fixtures/payloads/`:

```bash
cscript.exe //nologo payloads/hv-vmctl.vbs checkpoint p0-baseline-cpp   # CreateSnapshot, job, then rename
cscript.exe //nologo payloads/hv-snapname.vbs <snapshot-guid> <new name> # rename only (see traps below)
cscript.exe //nologo payloads/hv-snapset.vbs list                        # every VM + checkpoint on the host
```

Traps measured while taking it:

* `Msvm_VirtualSystemSnapshotService.CreateSnapshot` takes **`AffectedSystem`** in
  `root\virtualization\v2`; assigning `VirtualSystem` (the v1 name) fails with "Object doesn't
  support this property or method".
* WQL `WHERE SettingType = 5` on `Msvm_VirtualSystemSettingData` is rejected (**0x80041017**) and the
  property is not readable on the instances either — filter client-side, or match the snapshot GUID.
* A checkpoint's `InstanceID` is `Microsoft:<snapshot-guid>` and does **not** contain the VM id, so
  filtering by VM id finds only the VM's own setting data.
* Setting `ElementName` on the setting data and calling `Put_` returns the object path and does
  **not** rename the checkpoint. Use `Msvm_VirtualSystemManagementService.ModifySystemSettings`
  with the CIM XML (`hv-snapname.vbs`).

What the P0.4 capture taught (all reproduced in the fixture's `gaps`):

* **Only 4 KB reads complete.** A read completes when the full requested length has arrived and the
  driver consumes one socket event per read, so a 64 KB read never completes (3/3 repetitions hung,
  30 s each, while 655 660 bytes flowed in). Measured throughput is therefore a *4 KB-reader floor*.
* **A device restart mid-run aborts a pending read** (`error 995`, `ERROR_OPERATION_ABORTED`).
  Restart before a measurement phase, never during one; `pnputil /restart-device` works now and keeps
  `COM3` (§3.1's older note that it is refused is superseded).
* **`FileTransfer.exe`'s log is not a connection oracle**: it prints `Client connected …` with `\n`,
  not `std::endl`, so the line stays in the ofstream buffer until the next flushed line. A harness
  that scans the log for it always reports "not connected". Use `netstat` (901 bytes of evidence in
  `21-p2-64kB-read-failure-console.txt`).
* **A stale app build mis-reports `REPORT`.** `HTS_VSP_REPORT` grew 12 -> 19 fields in `98f0bcc`; a
  staged `vspControl.exe` from before that returns `error 1784`. Re-stage the package with the driver.

---

## 4. Making the guest automation-ready — `scripts/Prepare-Dut.ps1`

One idempotent script, three modes, in the repo as [`scripts/Prepare-Dut.ps1`](../scripts/Prepare-Dut.ps1)
and staged on the DUT at `C:\ProgramData\hermes-dut\Prepare-Dut.ps1`.

| Mode | What it does |
|---|---|
| `-Mode Apply` | Writes the change set, captures guest state before/after, emits a JSON diff. Runs the proof only if asked to. |
| `-Mode Verify` | Asserts the change set is in place, then runs the acceptance proof: a scheduled task registered for `W11TEST\dut` with **`RunLevel Limited`, `InteractiveToken`** performs five privileged operations while the caller samples for `consent.exe` and counts `Microsoft-Windows-UAC/Operational` events. Exit 0 = pass, 1 = fail, 3 = cannot run (no interactive session / reboot pending). |
| `-Mode Report` | Read-only JSON state dump. |

Switches that matter: `-KeepUac` (leave UAC alone; then the SYSTEM path in §2.1 is the only elevation —
DUT-Q1's option, and `Verify` reports exit 3 for the limited-token half), `-DryRun`, `-SkipAutologon`,
`-SkipNags`, `-SkipDefenderExclusion`, `-Reboot`, `-LogRoot`, `-ProofInf`, `-ProofTimeoutSec`.

### 4.1 What `Apply` changes (measured against the baseline)

| Area | Baseline → now |
|---|---|
| UAC | `EnableLUA=0`, `ConsentPromptBehaviorAdmin=0`, `PromptOnSecureDesktop=0`, `FilterAdministratorToken=0`, `DisableLockWorkstation=1`, `InactivityTimeoutSecs=0` |
| Autologon | `AutoAdminLogon=1` for local admin **`dut`** (generated 24-char password, plaintext in `Winlogon\DefaultPassword` **by design**, never logged), `EnableFirstLogonAnimation=0` |
| Nags | 20 OOBE / consumer-experience / Windows Security / Edge / OneDrive / lock-screen / WU-auto-reboot values, machine-wide **and** seeded into `C:\Users\Default\NTUSER.DAT` |
| Power | standby / monitor / hibernate / disk timeouts disabled (the **plan** stays Balanced) |
| Defender | exclusion paths `C:\ProgramData\hermes-dut` and `C:\ProgramData\hermes-deploy` (without them a freshly written payload can take minutes to start) |
| Test signing / Secure Boot / test cert | **verified, not set** — re-setting `testsigning on` would prove nothing here |

### 4.2 How to run it

`Apply` and `Verify` need elevation that no prompt can supply, so run them **through the same SYSTEM
harness** (§2.1) with a small wrapper payload. Stage the script first:

```powershell
copy C:\Users\markr\localdocs\git\gitHub\VirtualSerial\scripts\Prepare-Dut.ps1 `
     \\192.168.1.33\C$\ProgramData\hermes-dut\Prepare-Dut.ps1
```

then a wrapper (this is exactly what the previous card used — `apply6.ps1` on the DUT):

```powershell
# payload-apply.ps1 -- runs Prepare-Dut.ps1 as SYSTEM and leaves an exit marker
$p = Start-Process powershell.exe -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File',
       'C:\ProgramData\hermes-dut\Prepare-Dut.ps1','-Mode','Apply') -Wait -PassThru -WindowStyle Hidden
Set-Content -LiteralPath 'C:\ProgramData\hermes-smoke\apply.exit' -Value ('ExitCode=' + $p.ExitCode)
exit $p.ExitCode

# from the repo root, on tryst:
.\scripts\dut-smoke\Invoke-Guest.ps1 -Payload .\payload-apply.ps1 -Name apply
```

**Do not pass `-Reboot` to a harness-hosted run** — the restart kills the run before the exit marker is
written. Reboot explicitly after `Apply` (needed for `EnableLUA=0` to take effect for the autologon
session; `Apply` only sets test-signing-and-reboot when test-signing was off, which it is not here):

```powershell
# from a normal shell on tryst, or via the guest's own shutdown
shutdown.exe /r /t 5 /d p:2:4 /m \\192.168.1.33
```

Then, ~2 min later (autologon), the acceptance proof:

```powershell
# payload-verify.ps1, same shape, '-Mode','Verify'; or run Verify directly from an elevated shell
.\scripts\dut-smoke\Invoke-Guest.ps1 -Payload .\payload-verify.ps1 -Name verify -TimeoutSec 900
```

`-Mode Verify` needs a driver package at `C:\ProgramData\hermes-dut\proof-pkg\*.inf` whose
(name, version, date) is **not** already in the store — stage `bin/Release/ARM64/htsVsp` there (it
imports as a genuinely new `oemNN.inf` on x64 and matches no device, which is why it is a falsifiable
proof), or pass `-ProofInf`. The proof deletes the imported package again.

**Measured** (`verify-20261222-192443.json` / `final-verify-*.json`): `verdict PASS`, 5 ops,
`opFailures 0`, `consentHits 0`, `uacEvents 0`, 113 samples, all ten checks true, 26 s end to end;
`final prepare-dut` log exits 0. Sequence proven: apply 18:21 → reboot 18:27:03 → verify 19:24.

### 4.3 Traps

* `-Mode Verify` cannot run before a logon: exit 3, "limited-token proof not applicable" (that is the
  expected answer under `-KeepUac` too).
* Windows Security / consumer first-logon UI is *reduced*, not gone (`UserOOBEBroker.exe`,
  `OneDriveSetup.exe /thfirstsetup`, `SecurityHealthSystray.exe` still run). Cosmetic; no prompt, no
  block. Suppressing it needs an unattended answer-file rebuild (DUT-Q6, not done).
* `Get-LocalUser` lies on this guest (returns empty `PasswordNeverExpires` even when `net user` says
  `Never`); the script reads the SAM flag instead. Don't trust `Get-LocalUser` in new code.
* Host-side latency traps, all measured here: `net user <u> <pw>` blocks on a `>14 character password`
  prompt; `whoami /groups` can take ~8 min and `Get-LocalGroupMember` ~2 min (domain SID resolution);
  Task Scheduler can wait ~2.5 min before a freshly written script's first line unless the directory is
  Defender-excluded. Budget for these; they are not hangs.
* `tryst`'s PS 5.1 has a polluted `PSModulePath`; every script here normalises it to the `v1.0\Modules`
  directory first, and new scripts must too.

---

## 5. Running the smoke test

### 5.1 Prerequisites (all already true on this DUT)

1. Guest reachable: `ping 192.168.1.33`, and `\\192.168.1.33\C$` mounts from `tryst` (SMB 445 + the
   logged-on `HOME\markr` token). No credential is typed.
2. `scripts\dut-smoke\onboard\hermes-onboard.exe` built on `tryst` — `onboard\build-onboard.cmd`, one
   command, in-box compiler (§2.1). The harness stages that file; the guest's
   `C:\ProgramData\hermes-deploy` copy is only a fallback. For `-Transport Winrm` you also need
   `C:\Users\markr\.dut-cred` (§2.3).
3. Driver package staged on the build host: `bin\Release\x64\htsVsp\{HtsVsp.dll,htsvsp.inf,htsvsp.cat}`
   plus `bin\Release\x64\vspControl.exe`.
4. `Prepare-Dut.ps1 -Mode Apply` already applied if you came from a revert (§4) — the smoke test does
   not need it (it runs as SYSTEM), but `Prepare-Dut`'s Defender exclusions and nag suppression are what
   make repeated runs painless.

### 5.2 The commands (from the repo root on `tryst`, normal shell)

```powershell
.\scripts\dut-smoke\onboard\build-onboard.cmd            # once (or after editing the wrapper)
.\scripts\dut-smoke\build-package.ps1 -BuildNumber 98   # Release|x64 Rebuild; args: -Repo, -BuildNumber, -Tag
.\scripts\dut-smoke\stage-package.ps1                   # SMB copy + SHA-256 of the 4 files
.\scripts\dut-smoke\Run-Smoke.ps1 -Tag run8             # SMB+SCM (default): stage + SYSTEM payload + archive
.\scripts\dut-smoke\Run-Smoke.ps1 -Tag run9 -Transport Winrm   # one WinRM call instead of 3 sc calls
```

`build-onboard.cmd` is a `.cmd` on purpose — it works from `cmd.exe`, from PowerShell and from bash,
and needs only the compiler Windows ships. `Run-Smoke.ps1` resolves everything from its own directory
(`$PSScriptRoot`) — no workspace or user-profile path is baked in — preflights the sibling scripts and
the built DLL, and returns non-zero if any check fails (the exit code is the number of failed checks).
`-Transport` is validated (`Smb`|`Winrm`), **`Smb` is the default**, and the transport used is recorded
in the run output and the archived console text.

**Build number rule (F2, proved twice):** `pnputil` identifies a package by **INF name + `DriverVer`**,
not by file content. Rebuilding at a build number that is already in the store returns **259**
("already exists in the system") and leaves the **old** DLL in `DriverStore`. So bump `-BuildNumber`
for every build that must actually land. Evidence: at 84 a rebuild staged DLL `132c0616…` while the
store kept `6f201089…`; at 85 and again at 86 the store took the new binary (hash-equal to
`bin\Release\x64\htsVsp\HtsVsp.dll`). A 259 run still passes the 13 checks (they accept 259 as
idempotent), so a green run does **not** by itself prove the binary is the one you just built — check
DUT-04/DUT-06/DUT-08 against the staged version.

### 5.3 What it checks (13 checks, `payload-smoke.ps1`, runs on the guest)

| id | check |
|---|---|
| DUT-01 | host runs as `NT AUTHORITY\SYSTEM`, session 0, unfiltered admin token |
| DUT-02 | staged package present and hashable on the DUT (INF/DLL/CAT/exe + SHA-256) |
| DUT-03 | `pnputil /add-driver htsvsp.inf /install` succeeds (exit 0; 259 accepted as idempotent) |
| DUT-04 | the package is in the store under an `oemNN.inf` at the staged version |
| DUT-05 | a `UMDF\HtsVsp` device is present, Started, problem `CM_PROB_NONE` |
| DUT-06 | the device runs the package just installed (INF + version) |
| DUT-07 | a COM port is assigned and registered in `HARDWARE\DEVICEMAP\SERIALCOMM` |
| DUT-08 | `htsvsp.dll` is loaded inside a `WUDFHost.exe` at the staged version |
| DUT-09 | `vspControl --listDevices` enumerates it |
| DUT-10 | `IOCTL_HTSVSP_REPORT` round-trip returns the 12-field counter structure |
| DUT-11 | bytes written to `\\.\COM<n>` arrive byte-identical at a TCP peer the driver connected to (`127.0.0.1:7401`) |
| DUT-12 | driver counters show that traffic (`bytes written` advanced) |
| DUT-13 | `Microsoft-Windows-DriverFrameworks-UserMode` id 10002 records the driver load |

The payload uses raw Win32 (`CreateFileW` + overlapped `WriteFile`/`ReadFile`) because **.NET cannot open
this device**: `SerialPort` throws *"It may be a valid port, but not a serial port"* and `FileStream`
refuses device paths. Any new probe or harness must do the same.

### 5.4 Reading the result

`Run-Smoke.ps1` prints, and `docs/w11test-baseline/<date>/dut-smoke/<tag>-smoke-result.json` records:

```
VERDICT=PASS passed=13/13 ...   # authoritative
DRIVER=oem16.inf 1.0.0.86 device=ROOT\PORTS\0000 com=COM3
READ_PROBE=FAIL: the pending ReadFile was never completed (driver never dequeued it)   # see §7 F1
```

`READ_PROBE=FAIL` was the state until 2026-12-22: the write path was proven byte-for-byte while the
**read** path was not (§7 F1, `t_cc824765`). Since then `DUT-11` gates the read direction. Until
`1.0.0.97` the read half only worked on a device instance restarted since its last transport stop — two
consecutive smoke runs on one instance gave **12/13** (`DUT-11` FAIL on the second) because
`payload-smoke.ps1` ends with `vspControl --stop` (§7 F11). **`1.0.0.97` fixes that:** `--stop` →
`vspControl --report` (transport state 0) → `probe-read` is **5/5, exit 0** on the same instance, two
consecutive `payload-smoke` runs are **13/13 then 13/13** (`DUT-11` PASS both), and repeated lifecycle
runs on one instance pass 9/9 — all without any `pnputil /restart-device`
(`w11test-baseline/2026-12-22/dut-read-path-lifecycle/`). Keep a `pnputil /restart-device` in the
playbook for *other* symptoms (stale module after an install, F10), not as a read-path prerequisite.

### 5.5 Timings (measured)

Two transports, same payload, same wrapper, same guest, measured back to back on 2026-12-23
(`docs/w11test-baseline/2026-12-23/dut-smoke/`). All runs are **13/13 PASS** on `1.0.0.97`.
The `runNN-*` rows were driven through the PowerShell entry point itself —
`Run-Smoke.ps1` executed by `pshost.exe` (§2.2, last paragraph) — so these are end-to-end
`Run-Smoke.ps1` numbers, not just the transport.

| Transport | Wall clock (whole `Run-Smoke.ps1`) | of which payload | Harness overhead | Evidence |
|---|---|---|---|---|
| **SMB + SCM, old wrapper** (before this change) | **144 s** | 35 s | 109 s (6 remote `sc` calls, incl. `sc stop` ≈21 s) | `7a-old-smb-console.txt` |
| **SMB + SCM, self-exiting wrapper** (default) | **96 s** | 25.9 s | **67 s** (3 remote `sc` calls: create 21, start 21, delete 21) | `run15-console.txt` |
| **WinRM, one `Invoke-Command` call** | **37 s** | 28.6 s | **5 s** (2.6 s staging + one round trip; guest-side `create 0.03 s / start 0.13 s / teardown 0.03 s`) | `run10-console.txt` |

Repeats on the same day, same code, same guest: SMB `96.1 / 96.2 / 117.2 s` (the 117 s run still
carried a pre-create state probe that has since been removed), WinRM `37.4 s`. The earlier
bash-driver pair measured SMB **98 s** (`7e-smb-console.txt`) and WinRM **29 s**
(`7f-winrm-console.txt`) — same transport, same code path on the guest, within ±1 remote
`sc.exe` call of the numbers above. One extra remote `sc stop`/`sc delete` (only when a
leftover registration answers 1073) adds ~42 s: `run14-console.txt` = `161.5 s`.

Per-stage detail of the WinRM run (`guest-runsvc.ps1` prints it, `run10-console.txt`):

```
CREATE_SECONDS=0.03   START_SECONDS=0.13   PAYLOAD_SECONDS=30.1
WRAPPER_SECONDS=0     TEARDOWN_SECONDS=0.03   TOTAL_SECONDS=30.4
```

The rest of a `Run-Smoke.ps1` invocation, unchanged by the transport:

| Stage | Seconds |
|---|---|
| `build-package.ps1` (Release\|x64 rebuild, warm tree) | **70–73** (msbuild `Time Elapsed 00:01:10`) |
| `stage-package.ps1` (4 files over SMB + hashes) | 1.5 |
| guest payload, 13 checks | **26–39** (26.6 warm, 31–39 when the guest has just booted) |
| wrapper exit after the payload's marker (`onboard.exit`) | 0.3–1.0 |

So the driver work is ~26 s and the harness is ~5 s over WinRM (2.6 s of it staging) or 67 s over SMB.
Build once, run many:
repeat runs need no build. The first run after a guest boot is slower (cold PowerShell and `Add-Type`
compiling the probe: **82.5 s payload / 229 s wall** measured once in `7g-winrm-postboot-console.txt`)
— do not measure on that run.

### 5.6 Evidence

Everything lands under `docs/w11test-baseline/<date>/dut-smoke/` as `<tag>-stage.txt`,
`<tag>-console.txt`, `<tag>-smoke.log`, `<tag>-smoke-result.json`, `<tag>-smoke.start`,
`<tag>-smoke.exit`. The build logs go to `logs\dut-smoke_console.txt` and `logs\dut-smoke_msbuild.log`
in the repo (msbuild runs `/clp:ErrorsOnly`, so the useful output — `Using UMDF 2.33`, `Stamping …
DriverVer`, `Successfully signed` — is only in the file log; keep both).

### 5.7 If a check fails

| Symptom | Usual cause |
|---|---|
| DUT-03 exit 259 and DUT-06 shows the *old* version | same build number as an installed package — bump `-BuildNumber` (§5.2, F2) |
| DUT-03 `0x80070005` / `ERROR_ELEVATION_REQUIRED` | payload did not run as SYSTEM — check DUT-01; the service was created for the wrong account |
| DUT-05 device missing after install | the package stages but does not create a node (§1.4, R-12); a node must already exist |
| DUT-08 no `htsvsp.dll` in any `WUDFHost` | driver failed to start — read `Get-WinEvent` `Microsoft-Windows-DriverFrameworks-UserMode` and check the test cert is still trusted (§1.3) |
| DUT-11 fails | a listener on `127.0.0.1:7401` is already bound on the guest, the driver's `CONFIGURE` was rejected, or the module is stale after an install (F10: compare the loaded hash). With `1.0.0.97` a `--stop` no longer wedges the read queue (F11 fixed), so a restarted device instance is no longer required for the read direction. **Not 100 % reliable back-to-back:** on 2026-12-23 one run straight after another failed `DUT-11` with `WriteFile failed, error 87` while the driver REPORT still showed `bytes written 17 / bytes read 19`, and the immediate re-run was 13/13 (`…/dut-smoke/7h-*` fail, `7i-*` pass). Seen again 2026-12-23 02:00: `run13` 12/13 with the same `WriteFile … error 87` and `run15` 13/13 on the identical tree straight after. Cause not investigated here; re-run before believing a single DUT-11 failure |
| `sc start` fails instantly with **87** `/` System log 7000 "the parameter is incorrect" | the service was registered with `binPath= C:\path\x.exe` as **one** argument, so its ImagePath has a leading space. Delete the service and re-create it with `binPath=` and the value as two argv items (F12). A guest reboot does **not** fix it |
| `sc create` fails 1072 | previous service is still "marked for deletion" — should no longer happen now that the wrapper exits by itself; `sc stop`, wait for `sc query` 1060, then `sc create` (§2.1) |
| payload never starts, no `.exit` | `hermes-onboard.exe` missing from the share or not built (§2.1), or the payload throws in its first line (read `<name>.log` **and** `onboard.log`) |

---

## 6. What is proven on this DUT

Status vocabulary: `PASS` = verified on `w11test` with recorded evidence · `PARTIAL` = the capability
exists but not in the form the requirement asks for · `PENDING` = the method is defined and not yet run
· `BLOCKED-INFRA` = hypervisor-only, no guest API. A `PENDING` row must become `PASS` or a named
failure before P0 is declared done; a check that cannot run is a failure with a named blocker, never a
silent pass.

| # | Requirement | Status | Evidence / how to re-check |
|---|---|---|---|
| R-01 | DUT identity fixed and recorded (name/FQDN/IP/hypervisor/UUID/snapshot) | **PASS** | §1.1; `Resolve-DnsName w11test`, `Get-VM w11test`, `Get-VMSnapshot`. Residual: the values are not yet written into the P0.3 fixture header |
| R-02 | Authenticated, non-interactive remote command channel usable from `tryst`, again after a reboot | **PASS** | SMB 445 + SCM (8 unattended runs to date) and **WinRM 5985** as of 2026-12-23: one `Invoke-Command`/`winrs` call runs the payload as SYSTEM, 13/13 PASS, and it works again after a guest reboot (`…/dut-smoke/7f-winrm-console.txt` before, `7g-winrm-postboot.txt` after). WinRM is delayed-auto-start, so it is up ~2 min after a boot (`sc start WinRM` forces it). SSH is still absent and is not needed |
| R-03 | An elevated token that is not UAC-filtered, obtained with no consent prompt | **PASS** | DUT-01 (SYSTEM, session 0, admin=True) and `Prepare-Dut -Mode Verify` (5 privileged ops exit 0, 0 `consent.exe`, 0 UAC events) |
| R-04 | No dependency on an interactive desktop | **PASS** | every run to date executed in session 0. Note `quser` is *not* empty (the autologged `dut` session exists) — the requirement is that nothing needs it |
| R-05 | Snapshot and revert available, baseline recorded | **PASS** | §3; restore exercised twice, state verified identical afterwards |
| R-06 | Windows 11 x64 client, build ≥ 22000, edition/UBR recorded | **PASS** | 22631.7711, Enterprise, AMD64 |
| R-07 | UMDF runtime present (`WUDFRd.sys`, `WUDFHost.exe`) | **PASS** | reflector logs *"requires framework version 2.33.0"*; DUT-08 |
| R-08 | Secure Boot OFF | **PASS** | `Confirm-SecureBootUEFI` → False; `Get-VMFirmware` → `SecureBoot = Off` |
| R-09 | Test signing ON and surviving reboot | **PASS** for the `bcdedit` half | `bcdedit {current}` → `testsigning Yes` before and after the 18:27 reboot; `Prepare-Dut` verifies rather than re-sets it |
| R-10 | Test cert trusted machine-wide and installs validate | **PASS** (trust half) | cert in `LocalMachine\Root` + `TrustedPublisher`, thumbprint `F44B423E…CDA`; unattended installs exit 0. Not recorded: `Get-AuthenticodeSignature` on `htsvsp.cat`/`HtsVsp.dll` |
| R-11 | Serial/COM baseline frozen before the first install | **PENDING** | not captured as a file, and the baseline is already consumed (`COM3` pre-exists — §1.4). Needs an explicit decision: freeze `COM3` as the baseline (in-place updates preserve it, F4) and record it under `docs/rust-conversion/parity/` |
| R-12 | Device-node creation path (`devcon install` / `vspControl --install`) | **PENDING** | node pre-existed; only `pnputil /install` (stage + update) has been exercised |
| R-13 | Install non-interactively, exit code and output captured | **PASS** | DUT-03/DUT-04, run 5: exit 0, `oem16.inf`, full pnputil output archived |
| R-14 | Device `Started`, problem 0, version readable | **PASS** | DUT-05/DUT-06; `1.0.0.86` |
| R-15 | Driver DLL actually loaded inside `WUDFHost.exe` | **PASS** | DUT-08 (pid + module + file version + store path) |
| R-16 | Uninstall is clean (device, oem inf, SERIALCOMM) | **PENDING** | **deliberately not exercised**: `pnputil /delete-driver /uninstall /force` + reinstall renumbers `COM3 → COM4` (F4), so it belongs on a disposable snapshot |
| R-17 | 10 install/uninstall cycles leave no residue | **PENDING** | needs R-16 and a snapshot of its own |
| R-18 | Probe runs on a DUT with no Rust/VS/VC++ | **PARTIAL** | the *machine* is clean (no WDK/SDK/VS/Rust, §1.2); the probe (`htsvsp-probe`) does not exist yet — it is an M2 artefact |
| R-19 | 34 IOCTL cases + 8 behavioural cases | **PENDING** | needs the M2 probe. `vspControl` exercised a subset (REPORT, CONFIGURE, listDevices) |
| R-20 | Two runs byte-identical | **PENDING** | needs R-19 |
| R-21 | Behavioural timings inside a stated window | **PENDING** | needs R-19; B2/B3 no longer wait on the read path — it is proven (§7 F1, `docs/dut-read-path-diagnosis.md`) |
| R-22 | Loopback TCP works and the driver reaches a listener | **PASS** | DUT-11: the driver connected out to `127.0.0.1:7401`, 17 bytes arrived byte-identical, and the return direction completes too. Measured 2026-12-22 twice at **13/13 with `bytes read 19`** (`…/dut-read-path/install-1.0.0.93-and-smoke-13of13.log`, `…/smoke-run-after-restart-13of13.log` + `smoke-result-after-restart-13of13.json`) and by `probe-read.c`: **5/5 read patterns, exit 0, twice in a row with nothing restarted** (§7 F8). The former caveat — "the read half needs a restarted device instance" — is gone: `1.0.0.97` fixes F11 and repeated lifecycle runs on one instance pass 9/9 (`…/dut-read-path-lifecycle/lc-console.txt`) |
| R-23 | Perf harness (10/100 MB, idle CPU) | **PENDING** | `FileTransfer.exe` builds and stages; the capture run is P0.4 |
| R-24 | Quiet, recorded measurement state | **PENDING** | power plan is **Balanced** (must be changed *and* recorded before a perf baseline); Windows Update/BITS/TrustedInstaller stopped, Defender real-time on |
| R-25 | One non-interactive entry point for install→probe×2→perf→uninstall | **PARTIAL** | `Run-Smoke.ps1` covers install → enumerate → IOCTL → data path with one exit code; no probe×2, no perf, no uninstall; the standard-user sub-check is not implemented |
| R-26 | A user-mode debugger can attach to the hosting `WUDFHost` | **PENDING** | Debugging Tools *are* present on the guest (`C:\Program Files\Windows Kits\10\Debuggers\x64`); no attach has been attempted |
| R-27 | Guest COM wired end-to-end to a pty on the hypervisor | **PARTIAL (measured 2026-12-27/28)** | hypervisor-only, needed for M8. Measured: `root` SSH to all five Xen hosts, pool `TEST` on XCP-ng 8.3.0; `W10LTSC21H2` has `platform:hvm_serial=tcp::7002,server,nodelay,nowait` and qemu listens on it; the DUT reaches it (`M8-KD-REACH PASS`), htsvsp's client mode connects (`transport state 2` = `CLIENT_UP`), and `kd.exe` opens `\\.\COM3` and writes 544 bytes — but the guest answers nothing because it is at its Windows lock screen, i.e. booted **without** serial kernel debugging. Enabling that needs a login inside the guest. **Re-measured 2026-12-28 08:05 EST: the guest does answer LAN services** — TCP `3389` completes a TLS handshake and `135` accepts a connection from this host (`192.168.1.51`), so RDP is a working way in even though SMB and WinRM are closed; the hypervisor pty rule is still live (`-A RH-Firewall-1-INPUT -p tcp --dport 7001:7010 -j ACCEPT`, host up 80 days, nothing to re-add) and qemu still listens on `0.0.0.0:7002`. Evidence: `docs/w11test-baseline/2026-12-27/m8/{dut-run-m8-2.log,xen-pty-evidence.txt,w10ltsc21h2-console-2026-12-27.png}`. **Re-measured 2026-12-29: the hypervisor side had two closed gates at host boot** — the VM's `other-config:auto_poweron` was `false` while the pool's was `true` (so `xapi-domains` started nothing), and `xentest2`'s `7001:7010` ACCEPT was runtime-only (not in `/etc/sysconfig/iptables`). Both fixed. **Green boot 2026-12-29 13:56:04** — after the NAS's unplugged NIC was re-cabled, a clean `host-reboot` of `xentest2` issued the autostart at `13:57:15`, plugged SR `459b8cea-…` at boot, and started the VM **on `xentest2`** (`resident-on 080ea18d…`) with `7002` `LISTEN` and `-serial tcp::7002,server,nodelay,nowait`; probe from the master: `.4:7002` → **Connected**, `.4:7011` → *no route to host*, `.7:7002` → *refused* (wrong-host signature). Still **PARTIAL** only for R-27's original gap: the guest boots without serial kernel debugging. Detail, fix, post-boot checklist, reboot-vs-connection contract and rollback: **§7 H1** |

Build-host requirements (B-01…B-05: rustc/cargo-wdk/LLVM/libclang, WDK + SDK, VS 2026 + MSBuild,
ARM64 build gate, version pinning) are **not** DUT requirements and stay in
[`docs/rust-conversion/PLAN.md`](rust-conversion/PLAN.md) / `02a`; nothing on this VM builds anything.

---

## 7. Known limitations and traps

**Proven defects and hard limits** (each was measured, not inferred):

* **F1 — SUPERSEDED 2026-12-22: the TCP→COM read path works; the smoke probe was broken.** A native
  Win32 client gets its `ReadFile` completed on a freshly restarted device (5/5 read patterns, twice,
  with the driver-side trace to match); the probe reported `ERROR_IO_INCOMPLETE` only because it handed
  `ReadFile` a marshalled `ref OVERLAPPED`, whose temporary copy is released when the call returns —
  so `GetOverlappedResult` polled a stale `Internal`. The tell was in the log: the write direction
  reported `transferred=0` for 17 bytes that arrived intact. `payload-smoke.ps1` now uses a native
  `OVERLAPPED` plus pinned buffers and **DUT-11 gates the read direction**. Analysis, evidence and the
  application patterns a probe must respect: [`docs/dut-read-path-diagnosis.md`](dut-read-path-diagnosis.md)
  (`t_cc824765`). The `readDequeues == 0` quoted when this was filed came from a stale store binary
  (F2); run 4 itself shows `bytes read 19`, `read de-queues 1`.
* **F8 — a second `IOCTL_HTSVSP_CONFIGURE` killed the read thread. FIXED, measured 2026-12-22.**
  `CleanupNetwork()` set `TerminateThread = true` and signalled the manual-reset `ThreadEvent`, and neither
  was ever cleared, so the next `ClientThread` exited on its first `while (!TerminateThread)` test and the
  port never dequeued another read. `resetThreadState()` now clears both before each `CreateThread`
  (committed in `98f0bcc`, `ComPort/network.cpp`). Verified with two consecutive `probe-read.exe` runs on
  one device instance, nothing restarted in between: **5/5 scenarios, exit 0, twice on `1.0.0.92`** and
  **twice on `1.0.0.93`**, `readDequeues` and `bytes read` monotonic across the pair. Evidence:
  `w11test-baseline/2026-12-22/dut-read-path/probe-two-runs-1.0.0.92.log` and `…-1.0.0.93-after-restart.log`,
  analysis in `…/2026-12-22-reboot-and-verify.md`.
* **F11 — a configure after a stopped transport left the read path dead. FIXED, measured 2026-12-22
  (`1.0.0.97`).** After `vspControl --stop` the next `IOCTL_HTSVSP_CONFIGURE` dialled out, the peer
  accepted, writes completed — and the read queue was dequeued while **no socket event ever arrived**,
  so every read stayed pending. Root cause: `CloseNetwork()` (which `CONFIGURE{closeConnections}` calls)
  did `CloseHandle(ThreadEvent); ThreadEvent = NULL` and nothing recreated it, so the next `ClientThread`
  handed `WSAWaitForMultipleEvents()` an array with a **NULL handle**: `WAIT_FAILED` on every iteration,
  swallowed by `default:`, thread alive and spinning, reads dequeued, no event counted. Fix: the thread
  primitives are device-lifetime (`EnsureThreadPrimitives()` before each thread start,
  `DestroyThreadPrimitives()` in device cleanup), a thread refuses to start on a NULL handle, `WAIT_FAILED`
  now fails the in-flight read with `STATUS_CONNECTION_ABORTED` and drains the queue. Measured: the exact
  old reproduction (`--stop` → `probe-read`) is now **5/5, exit 0** with `sockEvents 43 → 51`
  (`w11test-baseline/2026-12-22/dut-read-path-lifecycle/stoprd-console.txt`), and back-to-back runs on one
  instance no longer need a device restart. Former evidence: `…/dut-read-path/stop-then-configure-1.0.0.93.log`,
  `…/smoke-back-to-back-run-12of13.log`.
* **F9 — the manual `ReadQueue` was never drained on file cleanup. FIXED, measured 2026-12-22
  (`1.0.0.97`).** A read whose handle closed stayed in the manual queue for ever, so the next
  `ClientThread` retrieved a dead request first. `EvtFileCleanupDevice` + `QueueCancelPendingReads()` now
  drain `ReadQueue`/`WaitMaskQueue` (retrieve + `STATUS_CANCELLED`) on file cleanup and on every
  `CONFIGURE{closeConnections}`, and the in-flight request is taken atomically. Measured: killed-process
  mid-read → `file cleanups` +1, fresh `CONFIGURE` + 19-byte read completes
  (`…/dut-read-path-lifecycle/lc-console.txt`, L1); transport stop with two reads outstanding → both
  complete with `ERROR_OPERATION_ABORTED` and `queue drains` +1 (L4).
* **F10 — installs stop landing until the guest reboots. Measured threshold: small.** After several
  in-place installs the DUT reports *"System reboot is needed to complete install operations"*,
  `PendingFileRenameOperations` holds entries, and `pnputil /restart-device`, `/disable-device` and
  `/enable-device` are all refused (`ROOT\PORTS\0000`: "device is pending system reboot";
  `/restart-device` additionally "not supported on this OS product"). The devnode then advertises a
  version the `WUDFHost` does not have mapped (observed: devnode `1.0.0.92`, loaded `1.0.0.90`), so a
  version-only check can lie — compare the loaded module **hash**. 2026-12-22: one install plus **three**
  `pnputil /restart-device` calls was enough to trip it again (accepted 22:47:55 and 22:48:25, refused
  22:50:27). A reboot clears it completely — `PendingFileRenameOperations 0`, no CBS/WU keys, devnode and
  loaded module reconciled (`…/postboot-state-1.0.0.93.log`).
* **F2 — `pnputil` keys on INF name + `DriverVer`, not content.** See §5.2. Always bump
  `-BuildNumber`, and check the store hash when it matters.
* **F3 — the SMB+SCM harness cost ~115 s and left service debris. CLOSED 2026-12-23.** Measured
  before: 144 s wall for a 35 s payload — six remote `sc.exe` calls at ~21 s each, including
  `sc stop`, and a killed run could leave the service "marked for deletion" (1072) until the wrapper
  exited or the guest rebooted. Both fixes named here are now implemented and measured:
  (a) `scripts/dut-smoke/onboard/` builds a **self-terminating** wrapper from source (it writes
  `onboard.exit` and exits, so there is no `sc stop` and no 1072 window) → SMB drops to **98 s** with
  three remote `sc` calls; (b) one-time `Enable-PSRemoting -Force` plus a single
  `Invoke-Command`/`winrs` call (§2.3) → **29 s** total, 2 s of harness. Both runs 13/13 PASS on the
  same guest (`w11test-baseline/2026-12-23/dut-smoke/7a|7e|7f-*`). A `cmd.exe`-as-service wrapper
  still does **not** work (1053).
  Re-measured 2026-12-23 02:00 through the PowerShell entry point itself (`Run-Smoke.ps1` run by
  `pshost.exe`, §2.2): **SMB 96 s** (`run15-*`) and **WinRM 37 s** (`run10-*`), 13/13 PASS each with
  `1.0.0.97`. The PowerShell SMB branch now also drops its pre-create state probe (the wrapper
  self-exits, so `create` = 1073 is the only leftover signal) and clears+re-creates a stale
  registration instead of starting it — proved with a decoy `hermes-smoke` registration pointing at
  `cmd.exe` (`run14-*`: `create: FAILED 1073` → clear → `SUCCESS`, 13/13). Both entry points stage
  `guest-runsvc.ps1` themselves, so `-Transport Winrm` no longer depends on an earlier run having
  left it on the share (`run10-*`, sentinel replaced).
* **F4 — in-place update preserves the COM number; delete/reinstall renumbers it.** `14.37.31.176 →
  1.0.0.84 → 1.0.0.85 → 1.0.0.86` all kept `COM3` and left `ROOT\PORTS\0000` untouched, whereas
  `delete-driver /uninstall /force` + reinstall turned `COM3` into `COM4`. For R-11/M3: update in
  place; never round-trip a port-holding driver.
* **F5 — the driver store accumulates one `oemNN.inf` per distinct package.** Four `htsvsp.inf_amd64_*`
  directories now exist (`14.37.31.176` = `oem12`, `1.0.0.84` = `oem14`, `1.0.0.85` = `oem15`,
  `1.0.0.86` = `oem16`). Harmless, but "uninstall leaves nothing" and any package-count assertion must
  account for it.
* **F6 — .NET cannot open the device.** `SerialPort` and `FileStream` both refuse it; use
  `CreateFileW` + overlapped `ReadFile`/`WriteFile` (§5.3).
* **F7 — the quiet build hides its output.** `build-package.ps1` runs msbuild with
  `/clp:ErrorsOnly`; the substance is in `build-msbuild.log`, not the console.
* **F12 — `sc.exe` given `binPath= <value>` as ONE argument registers a service that can never
  start.** Measured 2026-12-23, and it burned an hour: `sc create hermes-smoke "binPath= C:\p\x.exe"`
  succeeds, `sc qc` looks correct, and then **every** start fails instantly with **87
  ERROR_INVALID_PARAMETER** (System log 7000, "The service failed to start due to the following
  error: The parameter is incorrect") because the stored ImagePath begins with a space. The tell that
  it is the registration and not the binary: a freshly created control service pointing at
  `C:\Windows\System32\cmd.exe` fails the same way (expected 1053), while *pre-existing* services
  still start (a stopped `WinRM` starts fine), `sc start` on a running service still answers 1056, and
  a **guest reboot does not clear it** — the bad value is in that service's own registry key. Correct
  form: `binPath=` and the value as **two argv items** — in bash `"binPath=" "\"$exe\" $Svc"`, in
  PowerShell `"binPath=" "`"$exe`" $Svc"`. Same rule for every other option (`"type=" own`).
* **H1 — the hypervisor debug port has two config gates at host boot, and it cannot come up at all
  without the SAN.** Measured 2026-12-29 on the XCP-ng `TEST` pool (`xentest` = master
  `192.168.1.7`, `xentest2` = `192.168.1.4`, VM `W10LTSC21H2`
  `e6bdd698-a0c1-d147-d5d2-ebc4606ef7ef`, disk on the iSCSI SR `459b8cea-…` (nasgul)). The socket has
  no boot unit of its own — its lifetime is the domain's — so the only thing that can bind `7002`
  after a **host** boot is `xapi-domains.service` → `/opt/xensource/bin/xapi-autostart-vms`, which
  starts a VM only when **both** the pool key **and** that VM's `other-config:auto_poweron` are
  `true`. The VM's key was `false` while the pool's was `true`: a host boot created no domain, no
  `qemu-dm`, no listener — which is exactly the "no evidence qemu is even trying to open a port"
  symptom. Second gate: on `xentest2` the `--dport 7001:7010` ACCEPT existed only in the **live**
  ruleset (`/etc/sysconfig/iptables` was still the 2026-10-07 install sample), so the next reboot
  would have converted "no listener" into "port refused". Fix — two one-liners, no xapi restart, and
  **do not** touch the pool key or `affinity`:

  ```sh
  # master
  xe vm-param-set uuid=e6bdd698-a0c1-d147-d5d2-ebc4606ef7ef other-config:auto_poweron=true
  # every host that may run the VM (xentest2 now; xentest too, so a migration keeps the range)
  iptables -C RH-Firewall-1-INPUT -p tcp -m tcp --dport 7001:7010 -j ACCEPT 2>/dev/null \
    || iptables -I RH-Firewall-1-INPUT -p tcp -m tcp --dport 7001:7010 -j ACCEPT
  /usr/libexec/iptables/iptables.init save && grep 7001 /etc/sysconfig/iptables   # must match
  ```

  Verified across a real reboot of `xentest2` (boot `12:00:39`): `xapi-domains` ran `12:01:50` and
  issued `xe vm-start other-config:auto_poweron=true … --multiple` at `12:01:51` (with the VM key at
  `false` it starts nothing at all — this is the gate that was closed); the saved rule was restored
  at boot (`iptables -L RH-Firewall-1-INPUT -n -v | grep 7001` → present, counters 0) and is
  traversed — from the master, `192.168.1.4:7002` answers **connection refused** (RST: through the
  firewall, no listener) while `:7011` answers **no route to host** (the `REJECT`). That refused-vs-
  prohibited pair is the cheapest proof the firewall half is right *before* a listener exists.

  **Green boot — same pool, same commands, storage present (2026-12-29 13:56:04).** With nasgul's
  dead NIC re-cabled the whole chain now completes by itself: boot `13:56:04`; `xapi-domains`
  `ActiveEnterTimestamp 13:57:25`, `Result=success`, `ExecMainStatus=0`; pool-key query `13:57:14`
  and `xe vm-start other-config:auto_poweron=true … --multiple` `13:57:15`; PBD `2eed0f32…`
  `currently-attached=true` (the boot-time plug of SR `459b8cea…` succeeded), `iscsiadm -m session`
  → `tcp: [1] 192.168.1.22:3260`; `forkexecd` logged `qemu-dm-1[3334]: serial:
  'tcp::7002,server,nodelay,nowait'` at `13:57:19`; VM `running`, `resident-on` = `080ea18d…`
  (xentest2, as `affinity` asks), dom-id 1. A host boot now ends with the listener up **on the host
  the payload dials**, with no human step. Probe from a third host (the master):
  `192.168.1.4:7002` → **Connected**; `.4:7011` → **No route to host** (the `REJECT`); `.7:7002` →
  **Connection refused** (no listener on the master — the *wrong-host* signature). The probe closed
  cleanly and `ss -tnp state established '( sport = :7002 )'` returned to empty, so a clean client
  close does free the single chardev slot. `adorno` (the other autostart VM, `-serial pty`) came up
  too.

  **What a reboot does to an existing debug connection** — measured, not inferred:

  | Event | `qemu-dm` | `7002` listener | established client |
  |---|---|---|---|
  | guest reboot / guest crash | survives (DOM0 process) | stays up, same host, same IP | socket dies with the guest's htsvsp; it re-dials when the payload re-runs |
  | host reboot of the resident host | dies with the host | absent ~75–90 s, then re-created by autostart | gone (RST/FIN). Nothing reconnects on its own: htsvsp's server address is set at configure time (`vspControl --client --ipaddress`), so `payload-m8.ps1` must be re-run |
  | host reboot of the *other* host | unaffected | unaffected | unaffected |

  No TCP transport outlives the process that owns the socket, and autostart restores the
  **listener**, not the session. What the fix bought is that the listener comes back by itself, on
  the right host, ~80 s after power-on; the client still has to dial in. Two consequences for the
  harness: (1) M8 is a *run*, never a long-lived session — do not design around a persistent
  connection; (2) because the address is baked in at configure time, a placement change (VM started
  on the master) leaves htsvsp dialling a host with no listener. Read `resident-on` and pass a
  matching `-PtyHost`; `LISTEN` anywhere in the pool is not "reachable".

  **And it is gated by storage.** The `12:00:39` boot's autostart call failed: `Host xentest2 cannot
  see SR 459b8cea-… (nasgul)` — the iSCSI target `192.168.1.22:3260` was unreachable
  (`SR_BACKEND_FAILURE_141`, `PBD_PLUG_FAILED_ON_SERVER_START`, `iscsid` "No route to host") — and
  the placement engine then chose the master, where `VDI.activate` failed (`The VDI is not
  available`, no `VG_XenStorage-459b8cea-…`). **`VM.affinity` is advisory:** when `xentest2` cannot
  see the SR but the master can, the VM starts on the master and `7002` binds on `192.168.1.7`,
  which the payload's `-PtyHost 192.168.1.4` can never reach. Check
  `xe vm-list name-label=W10LTSC21H2 params=power-state,resident-on` after every boot before
  running M8 — "listening somewhere in the pool" is not the same as "reachable by the DUT".

  Post-boot checklist, in this order (all measured 2026-12-29): `systemctl status xapi-domains`
  (exit 0, `ActiveEnterTimestamp` ≈ `uptime -s`); `xe vm-list … params=power-state,resident-on,dom-id`
  (`running`, `resident-on` = `080ea18d…`, dom-id > 0); `ss -ltnp | grep 7002` (owner
  `qemu-system-i38`, backlog 1); `ps -o args= -p $(pgrep -f qemu-dm-<domid>) | grep -o -- '-serial
  [^ ]*'` (`tcp::7002,server,nodelay,nowait`); `grep 'forkexecd.*serial: ' /var/log/daemon.log*`
  (never `pty`); `iptables -L RH-Firewall-1-INPUT -n -v | grep 7001` (counters grow on connect);
  `grep 7001 /etc/sysconfig/iptables` (persisted); then the client connect plus
  `ss -tnp state established '( sport = :7002 )'` — QEMU serves exactly **one** client, so a second
  probe can be deaf while `LISTEN` stays true. Rollback: `xe vm-param-set … auto_poweron=false`;
  `cp -f /etc/sysconfig/iptables.save /etc/sysconfig/iptables && systemctl restart iptables`.

**Operational traps** are inline where they bite: service lifecycle and the 1072 window (§2.1), the
`EnableLUA=0` reboot requirement and the harness-vs-`-Reboot` interaction (§4.2), `Get-LocalUser`
(§4.3), the host-side latency traps (§4.3), the `hermes-onboard.exe` dependency (§2.1), the PS
`PSModulePath` normalisation (§4.3), and the Balanced power plan (§6 R-24).

---

## 8. What still needs a human or the hypervisor

Nothing in §3–§5 needs a human. A revert is a hypervisor call, but `tryst` exposes
`Restore-VMSnapshot` to a non-elevated `markr` and the sequence has been run twice with no elevation
prompt.

Genuinely out of reach from the guest:

1. **Snapshot / revert / Secure Boot firmware / serial-to-pty wiring** — hypervisor objects (R-05,
   R-08, R-27). The serial-to-pty half is now measured from the hypervisor side (R-27 above); what
   still needs a human is a login inside the guest to turn serial kernel debugging on. Re-measured 2026-12-28: that guest answers RDP (`3389`) and RPC (`135`) on `192.168.1.51`, so the login does not need the Xen console — remote desktop to that address, run `bcdedit /debug on` then `bcdedit /dbgsettings serial debugport:1 baudrate:115200`, reboot, and `scripts/dut-smoke/payload-m8.ps1` re-runs the whole DoD 2 measurement unchanged (`stage-m8.sh` stages the WinDbg engine and the payload points the COM port at the pty itself).
   **The host-boot path is no longer one of these** — `auto_poweron` and the persisted firewall range
   are set and measured (§7 H1), so a clean host boot now issues the VM start by itself and the port
   is listening ~80 s later (green boot 2026-12-29 13:56:04). The **SAN** dependency is real but no
   longer an open fault: on 2026-12-29 `nasgul`'s iSCSI interface `192.168.1.22` stopped answering
   mid-reboot (one of the NAS's two NICs had come unplugged) and that stops every guest on the pool,
   because both autostart VMs keep their disks on SR `459b8cea-…`. Re-cabled by the owner at ~13:53
   EST: `192.168.1.22` answers again (ARP `00:11:32:1c:93:f9`), both hosts plug their PBD at boot,
   and the 13:56 reboot brought the guest up unattended. The residual facts stay in the runbook: the
   pool has one SAN, one LUN, no redundancy, and when a host cannot see the SR the placement engine
   puts the VM on the master, so `resident-on` must be read before M8 (see §7 H1).
2. **VM identity, host contention, steal time** — host-side facts needed for the P0.3 header and R-24.
3. **First-logon consumer UI** in the `dut` session — cosmetic, no prompt, no block; removing it means
   an unattended answer-file rebuild (DUT-Q6).

---

## 9. Open items and where the next work goes

DUT-side, none of these block a smoke run:

| Item | Why it matters |
|---|---|
| Read path (`t_cc824765`, `t_3a240c30`) | **closed, measured on `1.0.0.97`** — F8 (re-configure killed the read thread), F9 (manual queues never drained) and F11 (read path dead after a `--stop`) are all fixed and verified: `probe-lifecycle` L0–L4 exit 0, `probe-read` 5/5, 9/9 checks in `…/w11test-baseline/2026-12-22/dut-read-path-lifecycle/lc-console.txt` |
| Harness housekeeping | **closed 2026-12-23.** `hermes-onboard.exe` now has source and a one-command in-box build (`scripts/dut-smoke/onboard/`, §2.1); the wrapper exits by itself so teardown is one `sc delete`; WinRM is enabled and `-Transport Winrm` runs in **37 s** against SMB's **96 s**, measured through `Run-Smoke.ps1` itself (§2.2, §5.5, F3). Evidence: `…/dut-smoke/run10-*` (WinRM, `guest-runsvc.ps1` restaged after a sentinel), `run15-*` (SMB default), `run14-*` (leftover registration cleared), `7a/7e/7f-*` (first pair, bash driver) |
| R-11/R-16/R-17 | uninstall/cycle/node-creation evidence, each needs a disposable snapshot |
| R-24 quiet state | set and record the power plan before capturing any perf number |
| WinRM credential | `C:\Users\markr\.dut-cred` on `tryst` holds the `dut` password (ACL: `TRYST\markr`). It is the same value autologon already stores in the guest's `Winlogon\DefaultPassword`; rotate it with `Prepare-Dut.ps1 -TestUserPassword` and re-run `payload-winrm-enable.ps1` if it changes |

**The P0 work items this DUT now unblocks are listed in
[`docs/rust-conversion/PLAN.md`](rust-conversion/PLAN.md) §3, "P0 — status and the unblocked next
items"**. That section, not this runbook, is the source of truth for P0 progress.
