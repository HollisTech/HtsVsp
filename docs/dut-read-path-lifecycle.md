# The read path's two lifecycle holes: draining the manual queues, surviving a peer close

**Scope.** Follow-up to [`dut-read-path-diagnosis.md`](dut-read-path-diagnosis.md) (`t_cc824765`), which
established that the TCP→COM read path itself works and that what looked like a dead read path was
thread and queue lifetime. This document is the design record for `t_3a240c30`: what F9 and F8
(second half) actually are, the policy chosen for each, the code that implements it, the counters that
make it measurable, and the measured evidence.

| Item | Value |
|---|---|
| Branch / tree | `feature-rust`, worktree `localdocs/git/gitHub/VirtualSerial` |
| Driver package measured | **`1.0.0.97`** (`DriverVer=12/22/2026,1.0.0.97`, `HtsVsp.dll` sha256 `e1ac92d7…`, published `oem22.inf`) |
| Build | Release\|x64, `Build succeeded`, `0 Warning(s) 0 Error(s)`, `Stamping … 1.0.0.97` — `…/dut-read-path-lifecycle/build-1.0.0.97-msbuild.log` |
| Probe | `scripts/dut-smoke/probe-lifecycle.c` (L0–L4), `probe-read.c` as the control, `payload-stop-read.ps1` for the F11 reproduction |
| Evidence | `docs/w11test-baseline/2026-12-22/dut-read-path-lifecycle/` |
| Version note | **1.0.0.93 belongs to `t_8ec40006`** (its F8-patch verification build) and 96 was the uninstalled intermediate; **97 is the build that landed** (`pnputil` keys on INF name + `DriverVer`, runbook F2). |

---

## 1. What was actually broken

### 1.1 F9 — a read whose handle closes is never completed

`EvtIoRead` copies the request into the manual `ReadQueue`:

```c
status = WdfRequestForwardToIoQueue(Request, queueContext->ReadQueue);
```

The queue was created for exactly one reason — so "the framework takes care of cancelling them if the
app exits" — but that is not what the framework does for a **manual** queue. On handle close the
I/O manager cancels the IRP; for a manual queue the framework only *marks* the request cancelled and
leaves it **in the queue**. Nothing completes it, and because the driver registered no
`EvtFileCleanup`, nothing removed it either. Consequences, all observed on the DUT:

* the read never completes — the application sees a handle that closes with a request outstanding and
  a completion that never arrives;
* the request is still the oldest entry in `ReadQueue`, so the **next** `ClientThread` retrieves the
  dead request first (`readDequeue` climbs, `sockRecvData`/socket-event counters stay flat) and the
  fresh request behind it is never looked at. That is the contradictory counter picture in
  `dut-read-path/probe4-console.txt` and `reload-console.txt`.

### 1.2 F8 (second half) — nothing restarts the read thread

`ClientThread` packs up whenever the transport goes away:

```c
if (deviceContext->ClientSocket == INVALID_SOCKET) { ... break; }   // old code
```

`processRequest` closes the socket when `recv` returns 0 or fails, the thread breaks out, and **no one
recreates it**: reads that arrive afterwards are forwarded to `ReadQueue` and sit there until the
application re-issues `IOCTL_HTSVSP_CONFIGURE`. In service mode it was worse than that — `ServiceThread`
kept the *dead* thread handle in its wait array (`eventArray[2]`) and `ClientSocket` non-`INVALID`, so
the accept loop could never accept the next peer even if one arrived.

The first half of F8 (sticky `TerminateThread` + never-reset manual-reset `ThreadEvent` killing the
*next* thread) is fixed by `resetThreadState()` before every `CreateThread` — the same logic as
`dut-read-path/fix-reconfigure-thread-state.patch`, re-derived here; `t_8ec40006` verifies that half
separately.

### 1.3 F11 — the read path died after a transport stop (found by `t_8ec40006`, fixed here)

`CloseNetwork()` — the path behind `IOCTL_HTSVSP_CONFIGURE{closeConnections}`, which is exactly what
`vspControl --stop` (and therefore the end of `payload-smoke.ps1`) sends — closed the cross-thread events:

```c
if (deviceContext->ThreadEvent != NULL) {
    CloseHandle(deviceContext->ThreadEvent);
    deviceContext->ThreadEvent = NULL;          // <- and nothing ever recreated it
}
```

The next `CONFIGURE` recreated only `ClientSocketEvent`, dialled out successfully and started a
`ClientThread` whose wait array contained **`NULL`** for `ThreadEvent`:

```c
HANDLE eventArray[] = { ClientSocketEvent, ThreadEvent /* NULL */, ReadQueueEvent, ... };
WSAWaitForMultipleEvents(nEvents, eventArray, false, timeout, true);   // WAIT_FAILED, every time
```

`WaitForMultipleObjects` rejects an array with an invalid handle, so the call returned `WAIT_FAILED`
immediately; the `default:` arm of the switch swallowed it and the loop spun. Net effect — the exact
signature `t_8ec40006` measured twice: the peer accepts, `WriteFile` completes, `read de-queues` climbs
(the thread does retrieve requests), **`total sock events` and `recv data success` freeze**, and the reads
never complete. `pnputil /restart-device` "fixed" it only because a new device instance recreated the
events.

The same class of bug is possible in the other direction: a socket event left signalled by the previous
connection, and a non-`WAIT_FAILED`-handling wait loop.

---

## 2. Decisions

A serial port has two honest postures when its peer disappears. Both are implemented, one per mode,
because the two modes mean different things:

| Mode | What the port is | Peer close → | A read issued while there is no peer |
|---|---|---|---|
| **client** (`clientMode = true`, the driver dialled out) | a connection to a known server | the read thread **re-dials the saved target** with a bounded backoff (10 attempts, 200 ms → 2 s, ≈15 s total); on success it keeps its loop, so no application action is needed | **fails immediately** with `STATUS_DEVICE_NOT_CONNECTED` while the attempt series runs, and again once the budget is spent (`TRANSPORT_NONE`) |
| **service** (`clientMode = false`, the driver listens) | a socket a peer may connect to at any time | the in-flight read fails with `STATUS_CONNECTION_ABORTED`; the read thread exits and `ServiceThread` goes **back to accept**, so the next peer is served | stays queued — that is what a listening port is for — and is bounded by the application's serial timeouts and by the F9 drain on handle close |

The in-flight read is never left pending in either mode: peer close and broken connection both complete
it with `STATUS_CONNECTION_ABORTED` before the thread does anything else.

Why "fail fast" and not "hang until the peer comes back" in client mode: a read that cannot be served
is indistinguishable from a hung driver to every application and to every probe, and the diagnosis that
produced this card spent a day on exactly that ambiguity. A named, immediate `ERROR_DEVICE_NOT_CONNECTED`
is a fact the caller can act on; a silent pending IRP is not. The re-dial still happens underneath, so
the common case (server restart) heals without the application noticing.

---

## 3. Implementation

### 3.1 F9 — drain, on both lifecycle edges

* `DeviceCreate()` registers a file-object callback:
  `WdfDeviceInitSetFileObjectConfig(DeviceInit, &cfg, &attrs)` with `EvtCleanupCallback = EvtFileCleanupDevice`.
* `EvtFileCleanupDevice()` (`ComPort/device.cpp`) calls `QueueCancelPendingReads(deviceContext, FileObject, "file cleanup")`:
  a `WdfIoQueueRetrieveRequestByFileObject` loop over `ReadQueue` **and** `WaitMaskQueue`, completing
  each retrieved request with `STATUS_CANCELLED`. Retrieval transfers ownership, so completing is the
  only way the IRP ever completes; a request the framework already marked cancelled is completed here
  too, for the same reason (it is still in the queue and still ours).
* If no read thread is left (`ClientThreadActive == 0`) the rest of both queues is drained as well
  (`"orphaned queue"`), because nothing could ever serve those requests.
* `CleanupNetwork()` — the path behind `IOCTL_HTSVSP_CONFIGURE`, `CONFIGURE closeConnections`, and
  device teardown — drains **everything** (`QueueCancelPendingReads(deviceContext, NULL, "network teardown")`)
  after the thread is stopped and the sockets closed, and completes any request the thread left behind.
  A re-configure therefore always starts on an empty queue.
* The in-flight request is not in a queue, so it is handled separately: `EvtFileCleanupDevice` takes it
  with an atomic exchange and, when the still-running thread owns it, signals `CancelEvent` so the
  thread completes it (`STATUS_CANCELLED`) rather than completing it under the thread's feet.
* **Ownership is now atomic everywhere.** `CurrentRequest` is cleared with
  `InterlockedExchangePointer` (`CompleteCurrentRequest` / `CompleteCurrentRequestWithInformation`), so a
  teardown racing the thread cannot complete one request twice; the loser sees `NULL`/another pointer and
  does nothing. The `RequestProcessing`/`CompleteCanceledReq` verifier rule is the reason this matters.

### 3.2 F8 — re-dial in client mode, re-accept in service mode

* `ClientThread`'s loop head no longer `break`s on `INVALID_SOCKET`. It completes the in-flight read
  with `STATUS_CONNECTION_ABORTED`, counts `peerDisconnects`, and then either re-dials
  (`ReconnectClient`, client mode) or leaves the loop so `ServiceThread` can accept again.
* `ConnectClientSocket()` is factored out of `ConfigureClient()` so the first connect and every
  re-connect share one implementation; `deviceContext->Config` now actually holds the target
  (`HTS_VSP_CONFIG` was declared but never filled before).
* `ReconnectClient()` waits on `ThreadEvent` between attempts, so a `CONFIGURE`/teardown interrupts the
  backoff immediately instead of waiting up to 2 s.
* `EvtIoRead` fails fast on a port that cannot deliver: `TransportState` is `TRANSPORT_NONE` (never
  configured, or re-connect budget spent) or `TRANSPORT_CLIENT_DOWN` (dialling) → complete the request
  immediately with `STATUS_DEVICE_NOT_CONNECTED` and count `readsNoTransport`. Service mode
  (`TRANSPORT_SERVICE`) still queues.
* `ServiceThread` handles the client thread's handle becoming signalled: close it, clear
  `eventArray[2]`, drop the client socket, and go back to `FD_ACCEPT`.

### 3.3 Two service-mode bugs found on the way

Both were dead code paths that had never been exercised (everything measured so far used client mode),
but F8's service-mode half is untestable without them:

1. `ConfigureService()` never created `ServiceSocket` — it was `INVALID_SOCKET` from the device
   configure on, so `bind()` always failed and service mode could never come up. It now calls
   `WinSockCreate(&ServiceSocket)` first.
2. `processRequest` only closed the socket on a `recv` *error*, not on `recv == 0` (graceful close), so
   a peer that closed cleanly left the thread waiting on a dead connection. Both paths now close the
   socket and let the loop do the mode-specific thing.

### 3.4 ABI: `HTS_VSP_REPORT` grew

Seven counters were appended after the original twelve fields:
`peerDisconnects`, `reconnects`, `reconnectGiveUps`, `readsNoTransport`, `queueDrains`, `fileCleanups`,
`transportState`. The first twelve stay byte-identical; **a client built against the old header now gets
`STATUS_BUFFER_TOO_SMALL` from `IOCTL_HTSVSP_REPORT` instead of a truncated read**, so `vspControl.exe`
has to be rebuilt and staged with the driver (it is, from the same build). `vspControl --report` prints
the new fields.

### 3.5 F11 — the thread primitives are device lifetime (and the wait never spins)

* `CloseNetwork()` no longer closes `ThreadEvent`, `ClientSocketEvent` or `ServiceSocketEvent`. They are
  device-lifetime objects: `EnsureThreadPrimitives()` (re)creates whichever of the seven wait objects is
  missing, and `ConfigureClient()`/`ConfigureService()` call it before creating a thread. Device cleanup
  (`EvtDeviceCleanup`) calls `DestroyThreadPrimitives()` once, after `CloseNetwork()`.
* `ConnectClientSocket()` resets `ClientSocketEvent` *before* `WSAEventSelect()` (which itself records and
  signals a pending `FD_READ`), so a signal left by the previous connection can never be read as an event
  on the new one.
* `ClientThread()` validates its wait array first and returns immediately (transport `NONE`) rather than
  starting a thread that cannot wait.
* `WSA_WAIT_FAILED` is now a real case in both loops: `ClientThread` completes the in-flight read with
  `STATUS_CONNECTION_ABORTED`, drains the manual queues, sets `TRANSPORT_NONE` and leaves the loop;
  `ServiceThread` leaves the accept loop. A broken wait can no longer mean "silent forever-pending read".
* The write path is untouched.

---

## 4. What to measure

| Counter (`vspControl --report`) | Proves |
|---|---|
| `file cleanups` | `EvtFileCleanup` actually fires for a killed handle |
| `queue drains` | requests were cancelled by a drain rather than consumed by a thread |
| `peer disconnects`, `reconnects`, `reconnect givups` | the client-mode re-dial path ran and how it ended |
| `reads no transport` | reads were failed fast instead of pending |
| `read de-queues`, `recv data success`, `bytes read/written` | the control path (unchanged behaviour) |
| `transport state` | `0` none, `1` service, `2` client-up, `3` client-down at report time |

---

## 5. Reproducing it

```powershell
# on tryst, from the repo root (build 97 is what the evidence below came from)
cmd /c "call \"%ProgramFiles%\Microsoft Visual Studio\18\Professional\Common7\Tools\vsdevcmd.bat\" -arch=amd64 -no_logo && msbuild htsvsp.sln -t:Rebuild -p:Configuration=Release -p:Platform=x64 -p:BuildNumber=97"
# probes (native Win32, no .NET: runbook F6)
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS /I inc scripts\dut-smoke\probe-lifecycle.c /Fe:bin\Release\x64\probe-lifecycle.exe /link ws2_32.lib
cl /nologo /W3 /O2 /D_CRT_SECURE_NO_WARNINGS /I inc scripts\dut-smoke\probe-read.c      /Fe:bin\Release\x64\probe-read.exe      /link ws2_32.lib
```

then, over the SMB+SCM harness in this card's private namespace (`C:\ProgramData\hermes-lc`,
service `hermes-lc` — never the shared `hermes-smoke\boot.cmd` or `hermes-dut`):

```bash
bash stage-lc.sh                       # 4 package files + 2 probes
bash run-lc.sh payload-lifecycle.ps1 lc 900
```

`probe-lifecycle.exe` is self-contained; it spawns *itself* with `--child` for the F9 scenario, so the
`C:\ProgramData\hermes-lc` directory must be readable by the child (it is — the payload runs as SYSTEM
from that directory):

| Scenario | What it does | Pass condition |
|---|---|---|
| **L0** | open `\\.\COM3`, client-mode `CONFIGURE` to a local listener, write 19 bytes | the peer receives them byte-identical |
| **L1** (F9) | child process `CONFIGURE`s, accepts, issues a 64-byte read with no data, then `TerminateProcess`es itself with the read pending → parent issues a **fresh** `CONFIGURE` to a new port and one 19-byte read | `file cleanups` advanced, and the fresh read completes with exactly 19 bytes (a stale request would be consumed first and the fresh read would never be served) |
| **L2** (F8) | healthy read, then the peer closes the connected socket while the listener stays open; the next read is bounded at 6 s; an acceptor thread sends 20 bytes to every re-connection | the bounded read completes (with data after recovery) or fails with a named error — never a timeout; and within 20 attempts the port serves a read again with the 20 bytes the new peer sent |
| **L4** (F11 + F9 teardown drain) | two reads outstanding (one in flight, one queued), then `CONFIGURE{closeConnections}` | both complete with a named error within 6 s (`ERROR_OPERATION_ABORTED`), `queue drains` advances by the number of *queued* requests, and a fresh `CONFIGURE` + read then completes with 19 bytes |
| **L3** | write 24 bytes after all the churn | the write path still works (the control) |

---

## 6. Measured evidence

See `docs/w11test-baseline/2026-12-22/dut-read-path-lifecycle/` — `lc-console.txt` (the whole payload
transcript, LC-00…LC-08, `VERDICT=PASS passed=9/9`, exit 0), `lc-result.json`, `lc.log`,
`stoprd-console.txt` + `stopread-result.json` (the F11 reproduction), the two build logs and the probe
transcripts. Numbers, from `lc-result.json` (`1.0.0.97`, run 23:45):

| Check | Measured |
|---|---|
| LC-00…LC-05 | pending reboot clear (`pfr=0`); `pnputil` exit 259 (same INF+version already present); store `oem22.inf 12/22/2026 1.0.0.97`; `ROOT\PORTS\0000` OK on `COM3`; loaded `1.0.0.97-2af6569` with sha256 `e1ac92d7…` **equal to the staged DLL**; `--report` returns the extended struct |
| L1 (F9, file cleanup) | child killed with a read pending: `file cleanups 17 → 18`, then a fresh `CONFIGURE` + 19-byte read completed (a stale request would have been consumed first) |
| L2 (F8, peer close) | first read after the peer close failed fast with **err 1236 (`ERROR_CONNECTION_ABORTED`)** inside the 6 s bound; the port re-dialled (`peer disconnects 1 → 2`, `reconnects 1 → 2`) and the recovery read got the 20 bytes the new peer sent |
| L4 (F11 + teardown drain) | two reads outstanding → `CONFIGURE{closeConnections}` → **both** completed with **err 995 (`ERROR_OPERATION_ABORTED`)**, `queue drains 2 → 3`, transport `2 → 0`; a fresh `CONFIGURE` then dialled out, transport `0 → 2`, and a 19-byte read completed (`recv data 26 → 34`) |
| L3 / LC-07 | write control 21 bytes after all the churn; `probe-read` **5/5 scenarios, exit 0** |
| LC-08 | `read de-queues 24 → 36` monotonic, `file cleanups 22`, `queue drains 3`, `peer disconnects 2`, `reconnects 2`, `reads no transport 0` |

The F11 reproduction run (`payload-stop-read.ps1`, `stoprd-console.txt`) is the old failing sequence,
now green: `probe-read` 5/5 → `vspControl --stop` exit 0 → transport state **0** → `probe-read` **5/5,
exit 0** → `total sock events 43 → 51`, `recv data 26 → 34`, `read de-queues 37 → 47`.

Two caveats on reading these numbers: the device instance is shared with the other cards' payloads, so
the absolute counters include their traffic (the probe reports deltas *within* a scenario); and `queue
drains` counts only requests that were still *in* the manual queue — the in-flight one is completed by
the read thread's own cancel path, which is why L4 shows `+1` for two outstanding reads.

The regression that started this card is also gone at the payload level: `payload-smoke.ps1` ends with
`vspControl --stop`, and **two consecutive 13/13 runs** on one device instance now pass (38.6 s then
27.5 s, `DUT-11` read gate PASS both times) — `…/smoke-consecutive-1-13of13.txt`,
`…/smoke-consecutive-2-13of13.txt`. On `1.0.0.93` that pair was 13/13 then **12/13**.

---

## 7. Residual risks / not covered

* **Single-reader semantics are unchanged.** One read at a time (`CurrentRequest`); a second `ReadFile`
  waits in `ReadQueue` until the first completes. That is the driver's documented contract, not a
  regression, but it means the drain cancels *every* queued read of the closing file, not "all but one".
* **`WdfRequestGetFileObject` on the in-flight request** is read under an atomic exchange but without a
  lock held across the following use. The window is a few instructions and the request object is not
  freed synchronously, but a spinlock around the hand-off would be the belt-and-braces version.
* **Client-mode re-dial is per-thread, not per-device**: when the budget is spent the thread exits and
  the port stays `TRANSPORT_NONE` (reads fail fast) until the application re-issues `CONFIGURE`. Making
  the retry series endless would hide a genuinely wrong target forever; this trade-off is deliberate.
* **Service mode has no automated peer-less timeout.** A read on a listening port with all-zero
  `COMMTIMEOUTS` blocks as a serial port does; it is bounded by the timeouts the application sets and by
  handle close (F9). Only client mode guarantees "fails within a bounded time" unconditionally.
* **Writes are still fire-and-forget**: `EvtIoWrite` completes with success and the requested length even
  when `WinSockSend` fails, so the write path cannot report "peer gone". Left untouched on purpose — it
  is the control that has worked in every run.
