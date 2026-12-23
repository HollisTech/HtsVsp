# TCP→COM read path on `w11test` — diagnosis (t_cc824765)

**Verdict, short version: the driver's read path works. F1 as filed was a probe defect, and the two
real defects are about thread lifetime, not about `EvtIoRead`.**

Evidence lives next to this file in `docs/w11test-baseline/2026-12-22/dut-read-path/`. Every claim
below is a measurement from that directory, not a reading of the source.

---

## 1. What the card said, and what the logs actually say

The card quoted `readDequeues == 0`, `bytes read == 0`, `total sock events == 0`. That is true of
runs 1–3, which were running a **stale store binary** (F2: `pnputil` keys on INF name + `DriverVer`,
so a same-number rebuild is silently ignored). The build that actually exercised new code was run 4
(`1.0.0.85`), and its own post-run `IOCTL_HTSVSP_REPORT` says:

```
bytes written:     17        read queue events: 1
bytes read:        19        read de-queues:    1
total sock events: 1         recv data success: 1
```

So the request *was* forwarded, dequeued, and 19 bytes *were* received — the driver completed it and
the application never saw the completion. The failing half is on the application side of the IRP, not
in `EvtIoRead`/`ClientThread`.

## 2. The probe could not see completions (harness defect)

`payload-smoke.ps1` issued `ReadFile` with a **marshalled `ref OVERLAPPED`** and a managed `byte[]`.
For an overlapped request the I/O manager writes the completion status and byte count into the
OVERLAPPED the kernel was handed, and the driver writes into the data buffer, *after* `ReadFile` has
returned `ERROR_IO_PENDING`. The CLR had already released the marshalled copy of that struct, so
`GetOverlappedResult` polled a stale `Internal == STATUS_PENDING` for the full 10 s and the pinned-
only-during-the-call array was free to move.

The log contained the tell all along: the **write** direction printed
`WriteFile completed synchronously-later, transferred=0` for 17 bytes that the TCP peer received
byte-identically. A successful completion cannot report 0 transferred; the probe was reading a stale
copy.

Fix (in `scripts/dut-smoke/payload-smoke.ps1`): allocate the `OVERLAPPED` with `Marshal::AllocHGlobal`
and the buffers with `GCHandle::Alloc(..., 'Pinned')`, call `ReadFile`/`WriteFile` with `IntPtr`
overloads, and release both in a `finally`. After that change the same write reports
`transferred=17`, and the read probe is now **gating** (DUT-11 throws if the read does not complete)
instead of informational.

## 3. The read path itself (measured, not inferred)

`scripts/dut-smoke/probe-read.c` is a native Win32 client that does what WinDbg does: a TCP listener,
`CreateFileW(\\.\COMx, …, FILE_FLAG_OVERLAPPED)`, `SetupComm`, `Get/SetCommState`,
`SetCommTimeouts`, `IOCTL_HTSVSP_CONFIGURE` (client mode → `127.0.0.1`), accept, then reads with a
real unmanaged `OVERLAPPED` while printing `IOCTL_HTSVSP_REPORT` before and after each step.

On `1.0.0.89`, device freshly restarted, twice (runs `T3`/`T4` in `probe3-console.txt`):

| scenario | timeouts | asked | sent | result |
|---|---|---|---|---|
| A exact length | all zero | 19 | 19 | completed, `got=19`, payload byte-identical |
| B second read, same connection | all zero | 12 | 12 | completed, `got=12` |
| C return-what's-present | `ReadIntervalTimeout=MAXDWORD`, totals 0 | 64 | 5 | completed, `got=5` |
| D total timer | `MAXDWORD` + mult 1 + const 300 | 64 | none | completed with 0 bytes, `STATUS_TIMEOUT` (995) |
| E interval timer | `ReadIntervalTimeout=200` | 64 | 1 | completed, `got=1` |

Driver-side trace for the same run (`probe3-driver-trace-1.0.0.89.log`):

```
EvtIoRead ENTER req=…5B8 len=19
EvtIoRead retrieve status=0 buf=… bufLen=19
EvtIoRead forward req=…5B8 to ReadQueue=… status=0
EvtReadQueueReady: event=…03F0 SetEvent=1 err=0
ClientThread: WAKE eventIndex=2 → DEQUEUED req=…5B8 len=19 → timers needed=19
ClientThread: WAKE eventIndex=0 → socket FD_READ → processRequest recv=19
processRequest: COMPLETE req=…5B8 STATUS_SUCCESS info=19
```

**So `EvtIoRead` → manual `ReadQueue` → `WdfIoQueueReadyNotify` → `ClientThread` → `recv` →
`WdfRequestCompleteWithInformation` is intact.** No change was needed in that path.

### Application patterns a probe must reproduce

* One read at a time — the driver keeps a single `CurrentRequest`; a second `ReadFile` waits until the
  first completes.
* With all-zero `COMMTIMEOUTS` a read completes **only** when the full requested length has arrived
  (`NumberNeededForRead` reaches 0). Ask for exactly what the peer sends, or set timeouts.
* Overlapped I/O only, with native `OVERLAPPED` + pinned buffer (F6: `.NET SerialPort`/`FileStream`
  refuse the device path).

## 4. The real driver defect: a re-configure kills the read thread

`CleanupNetwork()` (`ComPort/network.cpp`) stops the running thread with

```c
deviceContext->TerminateThread = true;
SetEvent(deviceContext->ThreadEvent);        // manual-reset, never reset
```

and nothing ever clears either one. `ConfigureClient()`/`ConfigureService()` then create a new thread
whose loop is `while (!deviceContext->TerminateThread)` — it exits immediately, so from that moment
`WdfIoQueueRetrieveNextRequest` is never called again: every subsequent read hangs in the manual queue
forever, and `readDequeues`/`readQueueEvents`/`totalSocketEvents` stay frozen. This is triggered by
*any* second `IOCTL_HTSVSP_CONFIGURE`, and by any configure after the peer disconnected (the thread
exits on `client socket closed` and nothing restarts it).

Instrumented trace, `probe2-driver-trace-1.0.0.88.log`:

```
CleanupNetwork: terminate flag SET thread=…0408 threadEvent=…03F8
ConfigureClient: connected thread=…0410 err=0 terminateFlag=1
ClientThread ENTER … terminate=1 sock=1032
ClientThread EXIT terminate=1 cur=0 sock=1032
```

and every later `EvtIoRead` shows `forward status=0` + `SetEvent=1` with no dequeue — exactly the
"zeroed counters" the card reported.

Related, same area (`F9` below): the manual `ReadQueue` is never drained on file cleanup, so a read
whose handle closed is never completed and is handed back by the next
`WdfIoQueueRetrieveNextRequest`, which is why the counters can look "frozen but dequeuing" after a
sequence of crashed probe runs.

### Fix (written, built, **not yet verified on hardware**)

`fix-reconfigure-thread-state.patch` in the evidence directory adds `resetThreadState()` (clears
`TerminateThread`, resets `ThreadEvent`) and calls it immediately before both `CreateThread` calls. It
builds clean as `1.0.0.92` (`HtsVsp.dll` `9117f232…`, 0 warnings / 0 errors). Verification needs a
driver reload, which the DUT could not perform — see §5.

## 5. Why this stopped short of a 13/13 smoke run

In-place installs of `1.0.0.88 … 1.0.0.92` without a guest reboot left the DUT in a deferred state:

```
pnputil /add-driver … /install → "System reboot is needed to complete install operations!"
pnputil /restart-device       → "Device is pending system reboot…"; "not supported on this OS product"
pnputil /disable-device       → same refusal (so no forced devnode stop/start)
HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\PendingFileRenameOperations = 2 entries
loaded: pid=5612 ver=1.0.0.90-14f7ecb sha256=13d2d30ca1…      (devnode claims 1.0.0.92)
```

Nothing new loads until the guest reboots, and this agent session cannot reboot it. Consequence: the
*last* full smoke run (`smoke90-console.txt`) proves the harness fix (write `transferred=17`, read
probe gating) but fails DUT-11 on the stale `1.0.0.90` binary in a state where its read queue still
holds requests from earlier crashed probes. Post-reboot steps are in the follow-up card.

## 6. Reproducing

```powershell
# build a package that will actually land (never reuse a build number)
.\scripts\dut-smoke\build-package.ps1 -BuildNumber <N>
.\scripts\dut-smoke\stage-package.ps1
.\scripts\dut-smoke\Run-Smoke.ps1 -Tag recheck          # 13 checks, DUT-11 now gates the read path
```

```bat
:: the native oracle (needs a VS developer prompt), stage probe-read.exe next to the package
scripts\dut-smoke\build-probe.cmd
probe-read.exe \\.\COM3 7403 && echo read path OK
```

Re-applying the file trace for a future investigation: `diag-instrumentation.patch` in the evidence
directory (adds `DiagLog()`, writes to `C:\ProgramData\HtsVsp-diag.log` whenever the driver trace
level is ≥ 1; silent by default). **Trap discovered while using it:** `DiagLog()` issues Win32 calls,
so anything that reads `WSAGetLastError()` *after* a log call gets a clobbered error — capture
`WSAGetLastError()` immediately after `recv()` (the 1.0.0.88 trace shows the driver treating
`WSAEWOULDBLOCK` as a dead connection for exactly this reason, closing the socket).
