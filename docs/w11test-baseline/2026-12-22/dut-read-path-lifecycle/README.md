# F8/F9/F11 lifecycle verification on w11test — measured 2026-12-22

**Status: verified on hardware.** `1.0.0.97` is installed on `w11test` (`oem22.inf`, `ROOT\PORTS\0000`
Started on `COM3`, loaded module hash == staged DLL hash), and the lifecycle payload passes **9/9**
(`VERDICT=PASS`, exit 0) on that device instance. Five consecutive payload runs plus the F11 reproduction
ran on that same instance with **no reboot and no `pnputil /restart-device`** — the workaround the earlier
`1.0.0.93` measurements depended on.

Design and decisions: [`../../../dut-read-path-lifecycle.md`](../../../dut-read-path-lifecycle.md).
Runbook status: `docs/dut-runbook.md` §7 F8/F9/F11 = fixed, §5.4 caveat removed, §6 R-22 updated.

## What is in this directory

| File | What it proves |
|---|---|
| `lc-console.txt` | the authoritative run: LC-00…LC-08, **`VERDICT=PASS passed=9/9`**, guest exit 0, 12 s of guest wall clock (23:45) |
| `lc-result.json` | the same run as JSON: package/loaded hashes, both `--report` snapshots, the counter deltas |
| `lc.log` | the guest-side transcript written by the payload itself |
| `stoprd-console.txt` | the **F11 reproduction**: `--stop` → transport state 0 → `probe-read` **5/5, exit 0**, `sockEvents 43 → 51` (this exact sequence was exit 5 with frozen socket events on `1.0.0.93`) |
| `stopread-result.json` | the same run as JSON (`VERDICT=PASS failed=0`) |
| `smoke-consecutive-1-13of13.txt`, `smoke-consecutive-2-13of13.txt`, `smoke-result-consecutive-2-13of13.json` | the regression the other card measured, now gone: `payload-smoke.ps1` ends with `vspControl --stop`, and **two consecutive 13/13 runs** (`DUT-11` read gate PASS, `wallclock` 38.6 s then 27.5 s) on one device instance, no restart between them. On `1.0.0.93` the second run was 12/13. |
| `lc-console-run-before-drain-assert.txt` | an earlier run of the same payload on the same instance (`9/9` as well), kept because it also shows the *second* consecutive run passing without a device restart |
| `build-1.0.0.97-msbuild.log` | `Build succeeded`, `Stamping [Version] section with DriverVer=12/22/2026,1.0.0.97` |
| `build-1.0.0.96-*.log`, `build-probes.log` | the earlier `1.0.0.96` build (never installed) and the probe compile |

Driver identity measured in `lc-result.json`: **`1.0.0.97-2af6569`**,
`HtsVsp.dll` sha256 `e1ac92d7765ee2089dbc79120e2ae5358d8608624b92a3cec24d20c0f07a3c78`, published
`oem22.inf`, generated from the tree at commit `2af6569` (code at `98f0bcc`/`5aa5bf0` + the F11 fix).

## The measured numbers (from `lc-result.json`, run 23:45)

```
LC-00 PASS pending reboot markers: pfr=0 cbs=False wu=False
LC-01 PASS pnputil exit=259 (same INF+version already present)
LC-02 PASS store entry at 1.0.0.97: oem22.inf 12/22/2026 1.0.0.97
LC-03 PASS device status=OK com=COM3
LC-04 PASS loaded=1.0.0.97-2af6569 sha=e1ac92d7765ee208 staged sha=e1ac92d7765ee208
LC-05 PASS IOCTL_HTSVSP_REPORT returned the extended counter structure
LC-06 PASS probe-lifecycle exit=0   (L0, L1, L2, L4, L3 all OK)
LC-07 PASS probe-read exit=0        (5/5 read patterns)
LC-08 PASS readDequeues 24 -> 36, fileCleanups=22, drains=3, peerDisc=2, reconnects=2, noTransport=0
VERDICT=PASS passed=9/9
```

Per-scenario, from `lc-console.txt`:

| Scenario | Acceptance criterion | Measured |
|---|---|---|
| **L1** — child process killed with a read pending, then a fresh `CONFIGURE` + read | "a probe run that kills its process mid-read followed by a fresh `CONFIGURE` + read completes (no stale request consumed, counters monotonic)" | `file cleanups 17 → 18`; fresh read completed with **19 bytes**; `read de-queues 24 → 25` monotonic |
| **L2** — peer closes the connected socket mid-stream | "a peer disconnect either recovers automatically or makes the next read fail with a named status within a bounded time — never a silent forever-pending read" | first read failed fast with **err 1236 = `ERROR_CONNECTION_ABORTED`** (inside a 6 s bound); then `peer disconnects 1 → 2`, `reconnects 1 → 2`, and the next read got the **20 bytes** the new peer sent |
| **L4** — two reads outstanding, then `CONFIGURE{closeConnections}` | F9 drain on the teardown edge + F11 | both reads completed with **err 995 = `ERROR_OPERATION_ABORTED`**; `queue drains 2 → 3`; transport `2 → 0`; then a fresh `CONFIGURE` dialled out (transport `0 → 2`) and a **19-byte read completed** |
| **L3** — write 21 bytes after all the churn | the write path is the control and keeps working | arrived byte-identical |
| **LC-07** — `probe-read` after everything | the ordinary read path still works | 5/5 patterns, exit 0 |

`queue drains` counts only requests that were still **in** the manual queue: the in-flight request is
completed by the read thread's own cancel path, so L4's two outstanding reads show as `+1` drain plus one
thread-side cancel. Both completed, which is what the criterion asks for.

## The F11 reproduction (`stoprd-console.txt`)

`t_8ec40006` measured this sequence failing on `1.0.0.93` (`exit 0 → --stop → exit 5`, read de-queues
climbing while socket events froze). Same sequence, `1.0.0.97`:

```
SR-1 PASS report before: sockEvents=43 recv=26 dequeues=37 xport=2
SR-2 PASS probe-read before stop exit=0
SR-3 PASS vspControl --stop exit=0
SR-4 PASS transport state after the stop = 0 (0 = stopped)
SR-5 PASS probe-read after the stop exit=0 (0 = read path alive again)
SR-6 PASS counter transition: sockEvents 43 -> 51, recv 26 -> 34, dequeues 37 -> 47, xport 2
VERDICT=PASS failed=0
```

## How this was run (reproduce)

From the repo root on `tryst`, in this card's private guest namespace (`C:\ProgramData\hermes-lc`,
service `hermes-lc` — never the shared `hermes-smoke\boot.cmd`):

```bash
# build 97 + the two native probes (see docs/dut-read-path-lifecycle.md §5)
bash scripts/dut-smoke/stage-lc.sh
bash scripts/dut-smoke/run-lc.sh scripts/dut-smoke/payload-lifecycle.ps1 lc 420   # LC-00..LC-08
bash scripts/dut-smoke/run-lc.sh scripts/dut-smoke/payload-stop-read.ps1 stoprd 400  # F11 repro
```

The payload refuses to install on a pending-reboot guest (exit 10, runbook F10) and verifies the loaded
module by SHA-256 rather than by the devnode version, which can lie.

## Notes / limits

* Counters are cumulative for the **device instance**, and this instance was shared with the other
  cards' payloads that night, so absolute values include their traffic (e.g. `bytes read 655473` at
  "before"). Every assertion in the payload is a delta within a scenario.
* Single-reader semantics are unchanged: one read at a time, a second `ReadFile` waits in `ReadQueue`.
* Service mode is exercised only for the re-accept half; the client mode is what the DUT payloads use.
* `payload-lifecycle.ps1` LC-02 used to report `MISSING` even on a landed install: `pnputil` prints
  `Driver Version: 12/22/2026 1.0.0.97` and the old regex captured the date. Fixed here.
