# F8/F9/F11 lifecycle verification — measured on `1.0.0.97` (2026-12-22 23:31–23:55)

The evidence this card's acceptance asks for lives in **`docs/w11test-baseline/2026-12-22/dut-read-path-lifecycle/`**
(`lc-console.txt`, `lc-result.json`, `stoprd-console.txt`, `smoke-consecutive-*-13of13.txt`, both build
logs). This file is the one-screen summary, kept next to the earlier F8 evidence so the two read together.

**Build measured:** `1.0.0.97`, `HtsVsp.dll` sha256 `e1ac92d7765ee2089dbc79120e2ae5358d8608624b92a3cec24d20c0f07a3c78`,
published `oem22.inf`, loaded module hash **equal to the staged DLL**, `ROOT\PORTS\0000` Started on `COM3`,
`PendingFileRenameOperations = 0`. Commit `5a20817` (code at `98f0bcc` + the F11 fix).

## Acceptance criteria → measured result

| Acceptance | Measured |
|---|---|
| a probe run that kills its process mid-read followed by a fresh `CONFIGURE` + read completes (no stale request consumed, counters monotonic) | `probe-lifecycle` **L1**: child `TerminateProcess`ed with a 64-byte read pending → `file cleanups 17 → 18`, `read de-queues 24 → 25`, then a fresh `CONFIGURE` + **19-byte read completed** |
| a peer disconnect either recovers automatically or makes the next read fail with a named status within a bounded time — never a silent forever-pending read | **L2**: peer closed the connected socket → next read **failed fast with err 1236 (`ERROR_CONNECTION_ABORTED`)** inside the 6 s bound; the port re-dialled on its own (`peer disconnects 1 → 2`, `reconnects 1 → 2`) and the following read got the **20 bytes** the new peer sent |
| measured evidence archived under `docs/w11test-baseline/<date>/dut-read-path/` | see the directory pointer above; the F11 reproduction is `stoprd-console.txt` (`--stop` → transport state 0 → `probe-read` **5/5**, `sockEvents 43 → 51`), which failed as exit 5 with frozen socket events on `1.0.0.93` |
| the write path keeps working (control) | **L3** 21 bytes after all the churn, **L0** 18 bytes byte-identical, and two consecutive `payload-smoke` runs **13/13 + 13/13** with `DUT-11` (the read gate) PASS both times |

Whole payload: **`VERDICT=PASS passed=9/9`**, exit 0, twice on one device instance, no reboot and no
`pnputil /restart-device`.

## What was actually broken (F11, the last one)

`CloseNetwork()` — driven by `IOCTL_HTSVSP_CONFIGURE{closeConnections}`, i.e. `vspControl --stop` and the
end of `payload-smoke.ps1` — did `CloseHandle(ThreadEvent); ThreadEvent = NULL` and nothing recreated it.
The next `CONFIGURE` recreated only `ClientSocketEvent`, dialled out, and started a `ClientThread` whose
wait array contained that **NULL** handle: `WSAWaitForMultipleEvents()` returned `WAIT_FAILED` on every
iteration, `default:` swallowed it, the thread spun, reads were dequeued and never completed, and no
socket event was ever counted. That is why the device looked dead after a `--stop` and why
`pnputil /restart-device` "fixed" it (a new device instance recreated the events).

Fix: thread primitives are device-lifetime (`EnsureThreadPrimitives()` before each thread start,
`DestroyThreadPrimitives()` in device cleanup), `ClientThread` refuses to start on an invalid wait array,
and `WSA_WAIT_FAILED` now completes the in-flight read with `STATUS_CONNECTION_ABORTED`, drains the manual
queues and leaves the loop.
