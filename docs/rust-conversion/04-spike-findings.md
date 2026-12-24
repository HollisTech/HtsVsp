# M1 spike findings — queue, IOCTL, Winsock and unload under UMDF 2.33

**Status: all five demonstrations PASS on the DUT.** Final run `m1spike7`:
`VERDICT=PASS passed=23 failed=0 clientExit=0` (23 assertions, 2.6 s wall).
`docs/w11test-baseline/2026-12-23/m1-spike/` holds the transcript
(`dut-run-m1spike7.log`), the driver's own log (`driver.log`) and the client's
JSON (`spike-result.json`).

Three of the four findings below are bugs **in this spike's own harness**, not in
the driver: the driver completed every request with the right `Information` from
the first run, and the earlier "the Information field arrives as 0" conclusion
was a measurement bug (§5). What the milestone buys is that the *test* is now
trustworthy and the WDF/Winsock rules the port must follow are written down.

## 1. What was built

| Path | What it is |
|---|---|
| `rust/spikes/spike-abi` | The IOCTL contract (codes, `SpikeStats`, size assertions). Plain Rust, no WDK, so `cargo test` can run it. |
| `rust/spikes/umdf-probe` | Throwaway UMDF 2.33 driver: parallel default queue with `EvtIoDeviceControl`, manual park queue, `WdfTimer`, one `std::thread` running a six-handle `WSAWaitForMultipleEvents`. |
| `rust/spikes/spike-client` | User-mode exerciser: one scenario per DoD item, `CHECK <name> PASS\|FAIL <detail>` plus a JSON summary. |
| `rust/spikes/Cargo.toml` | **Nested workspace.** `rust/Cargo.toml` keeps `members = ["htsvsp"]` and `exclude = ["spikes"]`, so the shipped workspace never carries a second `[package.metadata.wdk]` crate (R5). |

Deleting `rust/spikes/` at M2 removes the whole spike; nothing in `rust/htsvsp`
depends on it.

## 2. How to reproduce

```bash
# host (tryst): build + package + stage into the card's private guest namespace
cargo build -p spike-client --release            # in rust/spikes
cargo wdk build --target-arch amd64 --profile release
bash scripts/dut-smoke/stage-m1-spike.sh
bash scripts/dut-smoke/run-lc.sh scripts/dut-smoke/payload-m1-spike.ps1 m1spike7 900
```

The payload purges every published `umdf_probe.inf`, installs the package,
asserts `loaded_matches_staged=True` (driver-store DLL sha256 == staged DLL),
runs the client, and then collects the post-conditions.

Package under test: `umdf_probe.dll` sha256 `17262D56…12BDD7`, device
`Started`, `loaded_matches_staged=True`, `unload_remove_device …
elapsed_ms=306 … 1 device(s) were removed`, `WUDFHost ids created by this run
and still alive:` *(none)*, `wer_events=0`.

## 3. The five demonstrations (final run)

| # | DoD item | Observed output |
|---|---|---|
| 1 | IOCTL reaches the driver; output buffer read back at 4 and 260 bytes | `CHECK ioctl_echo_4 PASS returned=4 out=[11, 22, 33, 44]`, `CHECK ioctl_echo_260 PASS returned=260 bytes_equal=true`; driver log `EvtIoDeviceControl code=0x832000 in_len=4 out_len=4` / `… in_len=260 out_len=260`, `complete status=0x0 information=4` / `=260`. The transferred count and the bytes both arrive. |
| 2 | Driver thread completes `connect()` + `recv()` against a same-machine listener, `+crt-static` | `CHECK ioctl_connect PASS port 52955`, `CHECK loopback_accept PASS driver connected out`, `CHECK peer_send PASS sent=14`, `CHECK parked_recv_completed_from_thread PASS returned=14 bytes="SPIKE-HELLO-42"`; driver log `connected to 127.0.0.1:…`, `request parked wake=true`, `complete status=0x0 information=14`. PE imports of the packaged DLL: `KERNEL32 ntdll WS2_32 dbghelp api-ms-win-core-synch`; `grep -c VCRUNTIME140 umdf_probe.dll` → **0**. |
| 3 | Parked request retrieved and completed from that thread; user-mode cancel sets the cancel event | `CHECK parked_recv_completed_from_thread PASS …, CHECK cancel_park PASS CancelIoEx=1 err=997 wait=0 GetOverlappedResult=0 err=995` (the parked request completed `STATUS_CANCELLED` → `ERROR_OPERATION_ABORTED`), `CHECK cancel_event_observed PASS cancel_events 0->1 cancel_seen 0->1` (driver `EvtIoCanceledOnQueue` ran and the wait loop observed the cancel event). |
| 4 | `WdfTimer` used only as a `SetEvent` wakeup wakes a six-handle `WSAWaitForMultipleEvents` | `CHECK timer_wakes_six_handle_wait PASS fires 3->4 wakes 3->4 last_index=2` — `last_index=2` is `IDX_TIMER`, i.e. the wait returned *because of* the timer event, and both counters moved. |
| 5 | `std::thread` inside `WUDFHost.exe` survives device unload without hanging the host | `CHECK unload_blocked_recv PASS` (`driver.log` has `recv blocked start (no request held)`), `CHECK unload_remove_device PASS elapsed_ms=306 success=true … 1 device(s) were removed`, `CHECK unload_recv_unblocked PASS` (`recv blocked end received=-1 err=10004`, WSAEINTR from cleanup's `shutdown`), `CHECK unload_bounded_join PASS EvtDeviceCleanup join after 15ms joined=1`, `CHECK unload_cleanup_ran PASS`. |

## 4. What the port must do (the findings that outlive the spike)

1. **Initialise WDF structures to what the C macros produce.** `WDF_FILEOBJECT_CONFIG.FileObjectClass`
   must be `WdfFileObjectWdfCannotUseFsContexts` (4) (`wdfdevice.h:675`); a registered
   `EvtDeviceFileCreate` must complete the create request itself; `WDF_IO_QUEUE_CONFIG.PowerManaged`
   must be `WdfUseDefault` (2) and `Settings.Parallel.NumberOfPresentedRequests` `(ULONG)-1`
   (`wdfio.h:435-440`); device `SynchronizationScope = WdfSynchronizationScopeDevice`.
   `wdk-sys` gives no safe initialisers, so each of these is a silent failure if missed.
2. **`WSAEventSelect` makes the socket non-blocking and keeps it that way.** A bare `recv()`
   after `connect()` returns `WSAEWOULDBLOCK` (10035) — that is what the first run recorded as
   "recv never received the payload". Either wait for `FD_READ` on the event and retry (what the
   spike now does in `drain_parked`, and what the real read path must do), or disable event
   selection first: `FIONBIO 0` alone does **not** restore blocking mode while
   `WSAEventSelect` is active — call `WSAEventSelect(sock, event, 0)` first.
3. **WSA events are manual-reset, and `WSAWaitForMultipleEvents` reports the lowest signalled
   index.** Reset the signalled event before handling it: `WSAEnumNetworkEvents` for an
   event-select socket event (that also clears the recorded network events), `WSAResetEvent` for
   the plain wake/timer/cancel events. Without this the wait reports index 0 for ever and every
   later event is starved — it is why the first measured run never saw the stop event and the
   cleanup join timed out, and why the timer and cancel events went unobserved in run `m1spike6`.
4. **Handle `FD_CLOSE`, or starve the wait.** A socket that has seen `FD_CLOSE` keeps the event
   signalled, which again starves the other slots. The spike closes the socket on `FD_CLOSE`
   (as the real driver's `CloseNetwork` must) and the wake ordering becomes observable.
5. **Unload with a live thread needs no IRP outstanding and a socket `shutdown`.** `devcon remove`
   answered `Removed on reboot` while a parked request held the devnode; with the recv armed by
   `IOCTL_RECV_BLOCK` (no request held) removal completed in 306 ms and `EvtDeviceCleanup`
   unblocked `recv()` with `shutdown(SD_BOTH)` (`err=10004`), then joined the thread in 15 ms.
   The bound must be a poll (`is_finished()` + budget), not a bare `join()`.

## 5. Defect A, root-caused: the transferred count was a client bug

The earlier write-up blamed `WdfRequestCompleteWithInformation` for "Information arrives as 0".
It does not: the driver logged `complete status=0x0 information={4,260,264,14}` on every request
from the first run, and the *bytes* were correct in the caller's buffer.

The bug was in `spike-client`: `overlapped_ioctl()` returned the `OVERLAPPED` **by value**, so the
structure's address changed after `DeviceIoControl` had given the I/O manager a pointer to the old
frame. When the request completed asynchronously the kernel wrote `InternalHigh` (the byte count)
to the stale address, and `GetOverlappedResult` read a zeroed copy. It was invisible in one build
and total in the next, which is what made it look systematic. Fixed by heap-allocating it
(`Box<Overlapped>`), so the address is stable for the life of the request. There is no open
defect: bytes-returned is accurate, which is what PLAN M4's per-case comparison needs.

Harness rules that follow: an `OVERLAPPED` handed to `DeviceIoControl` must live at a stable
address until the operation completes; with a non-NULL `OVERLAPPED`, `lpBytesReturned` is not a
reliable transferred count — `GetOverlappedResult` is.

## 6. Gate read (R3, R6, D9, R23)

* **R6 / D9 — Winsock inside UMDF with `+crt-static`: holds.** `WSAStartup`,
  `socket`/`connect`/`recv`/`send`, `WSAEventSelect` and a six-handle `WSAWaitForMultipleEvents`
  all run inside `WUDFHost.exe`, the packaged DLL has no `VCRUNTIME140.dll` import, and a
  14-byte payload round-trips from the peer through the driver thread back to the client. The
  documented fallback (a companion user-mode service owning the socket) is not needed.
* **R3 — WDF queues, manual queues, timers, forwarding and cancellation are usable from Rust**,
  with §4.1 as the standing caveat.
* **R23 — unload with a live thread: demonstrated.** `EvtDeviceCleanup` ran with the thread
  blocked in `recv()`, completed in 306 ms (`devcon` measured), and joined the thread in 15 ms
  (`EvtDeviceCleanup join after 15ms joined=1`). This is the behaviour M6 must reproduce,
  including the `shutdown()` that unblocks the thread.

## 7. Harness lessons worth keeping

* Purge **every** published `umdf_probe.inf` package before installing, and assert
  `loaded_matches_staged` by sha256: the first runs left five "Outranked" copies, and the devnode
  version string lies after a partial install.
* A devnode that survived a previous run (`Removed on reboot`) still owns `\DosDevices\Global\…`,
  so the next `WdfDeviceCreateSymbolicLink` fails with `0x800700b7` (ERROR_ALREADY_EXISTS) and
  both DOS symlinks are missing for that run (`CreateFile … err 2`). Force-remove the old devnode
  before installing, and re-run once if the symlink check reports `err 2`.
* A stale `WUDFHost.exe` can still map a driver-store copy that has since been deleted; the
  identity check must ignore the "path does not exist" entry and assert on the live process
  (`loaded_matches_staged=True`).
* Bound every client call with overlapped I/O and a timeout: a client thread stuck in an IRP
  cannot be killed, and its devnode then refuses removal.
* `GetOverlappedResult(…, bWait = FALSE)` can report `ERROR_IO_INCOMPLETE` (996) even with the
  event signalled; `bWait = TRUE` after a signalled event is the correct call.

## 8. Handoff to the next milestone (plan M2, lane card 3) — closed at M2

* `docs/rust-conversion/parity/baseline-ioctl.json` did **not** exist when this was written; PLAN §3
  M2 makes it M2's own output and PLAN's P0 table now records it as such. **Done:** M2 captured it
  from the C++ driver with `rust/htsvsp-probe` (sha256 `3eed196b…`, two consecutive runs identical).
  Schema, determinism rule and reproduction steps are in `parity/README.md`.
* The spike's IOCTL contract (`spike-abi`) is throwaway by design — do not promote it. **Followed:**
  the real ABI crate is `rust/htsvsp-abi`, bindgen over `inc/htsvsp.h` + `ComPort/serial.h` (D4), and
  the spike crate itself was deleted at M2 (retrievable at `cccf838`).
* Bytes-returned from `DeviceIoControl` is trustworthy once the `OVERLAPPED` address is stable
  (§5), so the probe can compare it per case as M4 requires. **Refined:** the probe does not use
  `DeviceIoControl` at all — it calls `NtDeviceIoControlFile` with an `IO_STATUS_BLOCK`, so the
  transcript records the driver's exact `NTSTATUS` and `Information` instead of Win32 mappings of
  them (see `parity/README.md`, "The transcript's schema").
* One further trap the probe had to learn: `SERIAL_LINE_CONTROL.WordLength` is the **bit count**
  (5..8), not the two-bit LCR mask. Sending 3 for "8 bits" is rejected by
  `QueueProcessSetLineControl` with `STATUS_INVALID_PARAMETER`; the accepted 8N1 case sends 8.
