# P0 fixtures — raw evidence, 2026-12-22

Everything the two parity fixtures (`docs/rust-conversion/parity/dut-serial-baseline.json`,
`…/baseline-perf.json`) were built from. Files are in capture order; each one is the raw output of the
command in the "how to reproduce" column, unedited except for CRLF stripping where noted.

| # | File | What it is | How to reproduce |
|---|---|---|---|
| 01 | `01-pre-state-console.txt` | first contact: guest identity + driver state (`oem20/1.0.0.92` devnode vs `1.0.0.90` loaded → F10) | `scripts/dut-smoke/invoke-guest.sh payloads/p0-state.ps1 p0-pre 600` |
| 02 | `02-host-hyperv-probe.txt` | host-side identity: `vmId 82F38CD5-…`, 4 vCPU, memory 4096/1024/4096 dynamic | `cscript //nologo payloads/host-hyperv.vbs w11test` |
| 03 | `03-reboot.txt` | `shutdown.exe /m` is **hard-blocked for the agent** (recorded verbatim) | — |
| 04 | `04-readprobe-console.txt` | read probe before any reboot: de-queues climb, `recv data success` stays 0 (F8/F9), 4096-byte read never completes | `… invoke-guest.sh payloads/p0-readprobe.ps1 p0-readprobe 300` |
| 05 | `05-device-reset-console.txt` | harness failure mode while the guest's SCM RPC was starved by the spinning driver (1722) | — |
| 06 | `06-hv-load-before-reset.txt` | the reason: `w11test:Hv VP 0 guestRun=97 %` — one vCPU pinned by the wedged driver | `cscript //nologo payloads/hv-load.vbs w11test` |
| 07 | `07-vmctl-status.txt` | hypervisor control channel works non-elevated | `cscript //nologo payloads/hv-vmctl.vbs status` |
| 08 | `08-vm-restart.txt`, `08-vm-restart-2.txt` | the two guest restarts (`InitiateShutdown` → `Off` → `RequestStateChange(2)` → `Running`), with timestamps and the reason | `cscript //nologo payloads/hv-vmctl.vbs shutdown` then `… start` |
| 09 | `09-postboot-state-console.txt` | post-boot coherence: devnode `oem20/1.0.0.92` == loaded module `9117F232…`, `COM3`, `PendingFileRenameOperations = 0` | `… payloads/p0-state.ps1 p0-postboot` |
| 10 | `10-quiet-state-console.txt` | R-24: power plan **Balanced → High performance** with before/after, WU/BITS/DoSvc/TrustedInstaller stopped, Defender real-time on | `… payloads/p0-state.ps1 p0-quiet "-ApplyQuiet -Tag p0-quiet"` |
| 11 | `11-perf-console.txt`, `11b-perf-run1.json` | perf run 1 on `1.0.0.92`: **device TTFB + idle CPU good**, FileTransfer leg never connected (`CONFIGURE` before the first open handle) | `… payloads/p0-perf.ps1 p0-perf "-Tag p0-perf"` |
| 12 | `12-quiet-state.json` | the machine-readable copy of 10 (the header block of both fixtures comes from here) | — |
| 13 | `13-perf-run2-console.txt` | **collision record, not data**: a concurrent card installed `1.0.0.93` mid-run, `REPORT` error 1784, F10 again | — |
| 14 | `14-vm-version.txt` | VM generation/version + the storage chain for `w11test` | `cscript //nologo payloads/hv-vmver.vbs` |
| 15 | `15-perf-final-console.txt` | the authoritative P0.4 capture (phase 1 + device reset + FileTransfer phase 2) | `… payloads/p0-perf.ps1 p0-perf3 "-Tag p0-perf3 -Reps 3 -TtfbReps 10"` |
| 16 | `16-final-state-console.txt` | final state capture: `COM3` unchanged after the whole series, checkpoint present | `… payloads/p0-state.ps1 p0-final` |
| 17 | `17-checkpoint.txt` | `CreateSnapshot` → `p0-baseline-cpp` (standard, with memory) and its checkpoint id | `cscript //nologo payloads/hv-vmctl.vbs checkpoint p0-baseline-cpp` |

## Payloads (`payloads/`)

Guest side (PowerShell, runs as `NT AUTHORITY\SYSTEM` in session 0 through the SMB+SCM harness):

* `p0-state.ps1` — identity, driver/device identity, driver store, pending-reboot evidence, quiet state.
  `-ApplyQuiet` performs the R-24 change **and** records before/after.
* `p0-readprobe.ps1` — one `CONFIGURE`, one 4 KB pending read, one socket write, TTFB; `-Reset` first
  tries `pnputil /restart-device` then `Disable-PnpDevice`/`Enable-PnpDevice`.
* `p0-perf.ps1` — the P0.4 capture. Phase 1 device-only 4 KB TTFB (1 warm-up + 10 timed) and
  `WUDFHost.exe` CPU over 30 s idle and with a read pending; optional device reset; phase 2
  `FileTransfer.exe` as the TCP peer with 10 MB / 100 MB × 3 and SHA-256 equality, plus a 4 KB
  end-to-end TTFB; phase 3 `IOCTL_HTSVSP_REPORT` counters as the cross-check.

Host side (VBScript + `cscript`, because the agent shell blocks `powershell.exe`):

* `host-hyperv.vbs`, `hv-mem.vbs`, `hv-load.vbs`, `hv-vmver.vbs`, `hv-find.vbs`, `hv-dump.vbs`,
  `hv-vssd-props.vbs` — read-only Hyper-V/`root\cimv2` probes.
* `hv-vmctl.vbs` — `status | shutdown | start | waiton N | waitrunning N | checkpoint NAME`
  over the documented `root\virtualization\v2` WMI API (what `Restart-VM`/`Checkpoint-VM` wrap).

## Traps that cost time here (all now in runbook §2.1/§2.2)

1. `sc.exe \\host\C$ …` answers **1722 instantly**; `sc.exe \\host …` works. Every remote `sc.exe`
   call costs **~21 s** on this guest (domain SID lookup) — six calls ≈ 2 min per harness run.
2. The driver only dials its TCP peer when a **file handle is already open**; `CONFIGURE` with no open
   handle returns success and never connects (cost one wasted perf run).
3. The first completed read after an idle period costs ~10 ms (queue/thread start-up); every later one
   is ~0.03–0.04 ms. The fixture therefore warms up before timing.
4. `pnputil /restart-device` is refused on this OS build; `Disable-PnpDevice`/`Enable-PnpDevice` is the
   working device reset and keeps `COM3` (measured twice).
5. `WQL WHERE SettingType=…` on `Msvm_VirtualSystemSettingData` is rejected (`0x80041017`); filter the
   objects client-side instead.
