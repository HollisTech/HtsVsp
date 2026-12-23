# 2026-12-22 — reboot `w11test`, verify the F8 thread fix, 13/13 with the read path gated

Card: `t_8ec40006` (follow-up to `t_cc824765`). Everything below was measured on the DUT tonight; every
number is copied from the log named beside it.

## 1. What was done

| Step | Result |
|---|---|
| Reboot the guest (it was in the pending-reboot state of F10) | boot **22:23:15** (`System 6005` 22:24:02). The `1074` at **22:16:04** says `svchost.exe` shut it down *on behalf of `W11TEST\dut`*, `Other (Planned)` — that shutdown was issued by another worker on the same VM, not by this card |
| Confirm the state after that boot | `ROOT\PORTS\0000` **Started, `CM_PROB_NONE`**, `oem20.inf`, **`1.0.0.92`**; `SERIALCOMM` = `\Device\00000012 → COM3`; loaded module **`1.0.0.92-14f7ecb`, sha256 `9117f232…649ca`** in `htsvsp.inf_amd64_2ca4463e0ce44c4e`; `PendingFileRenameOperations` **0**, CBS/WU `RebootPending` **false** — F10's "version lies" condition is gone (devnode and loaded module now agree) |
| Build the fix | The fix is **already committed**: `98f0bcc` *net(read-path): drain the manual queues on cleanup and survive a peer close (F8/F9)* contains `resetThreadState()` at `ComPort/network.cpp:88` and calls it before both `CreateThread`s (lines 951, 1019), i.e. `fix-reconfigure-thread-state.patch` is in the tree and the patch no longer needs applying. Built from a **clean worktree at `98f0bcc`** (submodule `BuildTools` initialised, `packages/` junctioned to the main checkout) with `build-package.ps1 -BuildNumber 93`: **0 warnings, 0 errors, 71.9 s**, `stampinf -v 1.0.0.93` → `DriverVer=12/22/2026,1.0.0.93` |
| Install it | `pnputil /add-driver htsvsp.inf /install` → **exit 0**, published **`oem21.inf`**, "Driver package installed on device: ROOT\PORTS\0000"; loaded module becomes **`1.0.0.93-98f0bcc`, sha256 `64d1f7a0…032f7`** (`htsvsp.inf_amd64_0384a049a5373106`), COM3 preserved (F4) |
| Two probe runs, no restart between | **PASS on `1.0.0.92`** (both exit 0) and **PASS on `1.0.0.93` when the device instance was restarted first** (both exit 0). **FAIL on `1.0.0.93`** when the instance was not restarted — see §3 |
| 13/13 smoke, read direction gated | **VERDICT=PASS passed=13/13, exit 0**, `DUT-11` PASS, post-run `--report`: `bytes written 17 | bytes read 19` — twice (once on the install path, once after `pnputil /restart-device`) |
| Second consecutive smoke, same instance | **12/13**: `DUT-11` FAIL — see §3 |

Build identity of the artifacts archived here (SHA-256 of what was staged on the DUT):

```
HtsVsp.dll       143184  64d1f7a02a712ab61f3d86b5288858b5ea1342ee3b9354659f9087c773e032f7
htsvsp.inf         6274  ed9750003f3719b49beafb2fc7189a27a446ac89197d217639466c488c4a9311
htsvsp.cat         2547  6f7e8e92740ee2a19fa295dc45390e4ead94e5d7fd00e7e63cfbd95de40d28c7
vspControl.exe   475136  239ced271e23c53445361d0f7bac3f1289c23117ec9f5a4f6229053cddafb128
probe-read.exe   148480  513ea3d0469951af0631812dc487864b062c7487f55b7a3e83c53c2ea52f6b75
```

## 2. F8 — measured on both builds

`probe-read.exe \\.\COM3 <port>` issues its own `IOCTL_HTSVSP_CONFIGURE`, so two invocations in a row are
two configures on the same device instance. Nothing restarts the device between them.

| build | runs | ports | WUDFHost pid | exits | verdict |
|---|---|---|---|---|---|
| `1.0.0.92` (`75c42ce` + fix patch) | 2 | 7404, 7405 | 696 (same for both) | 0, 0 | **PASS** — 5/5 scenarios each; `readDequeues` 5→10, `bytes read` 37→74; `probe-two-runs-1.0.0.92.log` |
| `1.0.0.93` (`98f0bcc`) after `pnputil /restart-device` | 2 | 7410, 7411 | 2320 (same for both) | 0, 0 | **PASS** — 5/5 each; `probe-two-runs-1.0.0.93-after-restart.log` |
| `1.0.0.93` on the instance the boot left behind | 2 | 7420, 7421 | 7100 | 5, 5 | **FAIL** — every read pending (`goErr=996`), `read sock events` frozen at 0 while `read de-queues` climbed 0→10; `probe-two-runs-1.0.0.93-fresh-boot.log` |

So the defect F8 filed — *"a second `IOCTL_HTSVSP_CONFIGURE` kills the read thread"* — **is fixed**:
nothing in either passing pair restarts the device, and the `ClientThread` clearly runs (it dequeues).

## 3. What is still broken on `1.0.0.93`, and how to clear it

A configure that follows a **stopped transport** leaves the socket-event path dead: the driver dials out,
the peer accepts, `WriteFile` completes (`bytes written` advances), the read queue is dequeued — and the
peer's bytes never produce a socket event, so the read never completes.

Measured (`stop-then-configure-1.0.0.93.log`):

```
clean device, first CONFIGURE                     exit 0   (5/5 scenarios)
vspControl --stop                        -> exit 0, "connections closed", transport state 0
CONFIGURE after that --stop                       exit 5   (5/5 FAIL)
   report after: read de-queues 10, read sock events 4 (frozen), recv data success 4 (frozen)
```

The same signature appears on a device instance that a **boot** created (fresh-boot pair above), and
`pnputil /restart-device ROOT\PORTS\0000` clears it in both cases — no reboot required.

Consequence for the smoke test, measured: `payload-smoke.ps1` ends with `vspControl --stop`, so

* run 1 on a fresh install: **13/13 PASS**, `bytes read 19`
* run 2 immediately after, same instance: **12/13**, `DUT-11` FAIL (`smoke-back-to-back-run-12of13.log`)
* run after `pnputil /restart-device`: **13/13 PASS** again (`smoke-run-after-restart-13of13.log` + `smoke-result-after-restart-13of13.json`, verdict PASS)

**Workaround to write into the runbook:** restart the device (`pnputil /restart-device ROOT\PORTS\0000`)
before any run that must exercise the read direction, i.e. between consecutive smoke runs and after
anything that called `vspControl --stop`. This is filed as the open half of the thread/queue work
(`t_3a240c30`), whose card text already asks for "a peer disconnect … never a silent forever-pending read".

## 4. F10 recurs, and its threshold is small

`pnputil /restart-device` was accepted at 22:47:55 and 22:48:25 and then refused at 22:50:27 with

```
Failed to restart device: ROOT\PORTS\0000 | Device is pending system reboot to complete a previous operation.
This command is not supported on this OS product.
```

after one install plus three device restarts. Only a reboot cleared it. So F10 is not reserved for
"heavy build/install rounds": a handful of install/restart cycles is enough. The reboot also reconciled
the devnode and the loaded module (the `1.0.0.92` devnode / `1.0.0.90` module pair F10 documented).

A side effect worth knowing: the `HTS_VSP_REPORT` structure grew between `1.0.0.92` and `98f0bcc`
(`peer disconnects`, `reconnects`, `reconnect givups`, `reads no transport:`, `queue drains`,
`file cleanups`, `transport state`). An older `vspControl.exe` against the newer driver fails
`IOCTL_HTSVSP_REPORT` with **error 1784** (`ERROR_INVALID_USER_BUFFER`) — always use the `vspControl.exe`
that came with the package being tested.

## 5. Access notes (new, reusable)

The SMB share was unusable for part of this run — `\\192.168.1.33\C$` went `ERROR_BAD_NET_NAME` / "read-only
file system" for several minutes after each boot while `445` stayed open and `LanmanServer` was Running,
with the shares present (`ADMIN$`, `C$`, `IPC$`). Two working channels were used meanwhile:

* **PowerShell Direct** (`New-PSSession -VMName w11test -Credential <domain cred>`) — a full shell on the
  guest over VMBus with no WinRM, no SMB and no console. It worked after the 22:23 boot and again at
  23:0x; right after a boot it fails with `The credential is invalid` / `PSRemotingDataStructure` until
  the guest's services settle (~5 min). Payloads can be pushed as base64 and run either in-session or
  through a one-shot `NT AUTHORITY\SYSTEM` scheduled task (`-RunAs SYSTEM`), which satisfies DUT-01.
* **The SMB + SCM harness** (`scripts/dut-smoke/Invoke-Guest.ps1`, and the private-namespace copy used
  here) — unchanged, and it ran the final 13/13.

Do not share `C:\ProgramData\hermes-smoke\boot.cmd` between workers: it is one file and whoever writes it
last decides what the next `sc start` executes (measured tonight — a start of another worker's service
ran a third payload). Use a private directory + service name per worker.
