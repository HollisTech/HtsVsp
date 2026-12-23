# The IOCTL parity fixtures

Two artefacts live here, and they answer different questions:

| File | Question it answers | Volatile? |
|---|---|---|
| `baseline-ioctl.json` | What does the **C++ driver** answer to each case of the parity matrix (`PLAN.md` §7.3)? | No - two consecutive runs are byte-identical, and that is asserted |
| `baseline-ioctl.meta.json` | When and against what was that capture taken? Absolute counters the transcript's deltas are relative to. | Yes |

`dut-serial-baseline.json` carries the measured DUT/OS/driver header (VM UUID,
build, `oem*.inf`, store-file hash, COM3, checkpoint) and `baseline-perf.json`
the throughput/CPU fixture; both are from P0 and are not produced by the probe.

## The capture this repository ships

Captured 2026-12-23 on `w11test` (Windows 11 Enterprise 22631), against the
**C++ driver**, which is still the shipping artifact:

| Fact | Value |
|---|---|
| Device | `ROOT\PORTS\0000`, `CM_PROB_NONE`, **COM3**, `\Device\00000012` |
| Loaded module | `c:\windows\system32\driverstore\filerepository\htsvsp.inf_amd64_2a7497561546f05a\htsvsp.dll` |
| Module version | `1.0.0.84-35bf7c9` |
| Module sha256 | `777957de8fb952e9a26341cfd36cea67485a8cf370955a73e0c486dc633d025d` |
| Probe binary | `htsvsp-probe.exe` sha256 `ba01c03c75fb58b1772e00867a5dfa1543093e03b26e03c6e25adceb72204560` |
| Transcript sha256 | `3eed196b83626f38e9fff78b2a7b50484df24530f6af4a4783c9180a4176ff57` |
| Cases | 44 records covering 30 implemented codes + 4 must-fail codes |
| Determinism | two runs, same sha256; the second copy is `../../w11test-baseline/2026-12-23/m2-parity/baseline-ioctl.run2.json` |

The console transcript of that run - driver identity, both hashes, byte-identical
verdict - is `docs/w11test-baseline/2026-12-23/m2-parity/dut-run-m2baseline4.log`.

### How that module was identified as the C++ driver

The module's `FileVersion` (`1.0.0.84-35bf7c9`) **cannot** identify the language:
`ComPort/htsvsp.rc` plus the generated `inc/ntverp.h` stamp `M.m.p.<n>-<sha>` into
both builds, so a Rust and a C++ build of the same commit read identically. Three
checks do discriminate, and all three were run:

| Check | C++ driver | the M0b Rust skeleton |
|---|---|---|
| Import table | `WS2_32.dll` + ~15 `api-ms-win-core-*` sets + `KERNEL32`/`ntdll` | `KERNEL32`, `ntdll`, `dbghelp`, `api-ms-win-core-synch-l1-2-0` only; **no `WS2_32`** |
| Queues / IOCTLs | the full switch (M4 is the Rust port of it) | `rust/htsvsp/src/lib.rs` registers **no queue** - every IOCTL would come back `STATUS_INVALID_DEVICE_REQUEST` |
| Observed replies | `GET_MODEMSTATUS` = `0xb0`, `GET_TIMEOUTS` zeroed, `WAIT_ON_MASK` parks, `REPORT` 144 B, the 4 must-fail codes `STATUS_INVALID_PARAMETER` | cannot produce any of them |

The loaded module was copied off the DUT and its import table inspected; it is a C++
build, from the tree at `35bf7c9` (the `dut(P0)` tip - `git diff 35bf7c9 -- ComPort inc`
against `e215ede` is empty, so this is the C++ source `dut(P0)` commits).

**It is not the same *binary* as the one the P0.3 header names.**
`parity/dut-serial-baseline.json` records an in-place install of `oem22.inf`
(`12/22/2026,1.0.0.97`, store `HtsVsp.dll` `e1ac92d7…`). That package has since been
superseded on the DUT by a later C++ build (`12/23/2026,1.0.0.84`, `777957de…`) - the
same source tree, a different build number, the §2.4 "the version string is not the
identity" case in practice. Putting `oem22` back was attempted and refused: `pnputil
/add-driver htsvsp.inf /install` answered *"Driver package is up-to-date on device"*
because the installed one is dated later, and forcing it would mean a delete/reinstall,
which the runbook's R-16/R-17 forbid (it renumbers the port). The attempt is recorded
in `dut-run-m2recapture-pin-attempt.log`; the transcript above is therefore attributed
by **module sha256** (`777957de…`), which is what the R-11 rule asks for, and not by
the devnode's version string.

## Reproducing it

```bash
# 1. build (needs libclang for bindgen, plus the MSVC/SDK headers; the lab uses
#    LIBCLANG_PATH pointing at the clang wheel's native directory)
cd rust && cargo build --release -p htsvsp-probe

# 2. stage the binary and run it on the DUT as SYSTEM (the harness in
#    scripts/dut-smoke/ does this over SMB+SCM); the payload is
#    scripts/dut-smoke/payload-m2-parity.ps1
./scripts/dut-smoke/run-lc.sh scripts/dut-smoke/payload-m2-parity.ps1 m2parity 600

# 3. check the invariants this fixture claims
python3 scripts/parity/check_transcripts.py docs/rust-conversion/parity \
    --second docs/w11test-baseline/2026-12-23/m2-parity/baseline-ioctl.run2.json
```

`check_transcripts.py` asserts: both runs parse, they are byte-identical, the
case ids are unique, every must-fail case returns `STATUS_INVALID_PARAMETER`,
every other case returns what the matrix says it should, the REPORT reply is 144
bytes and the 88-byte legacy request is refused, and no transcript field carries
a timestamp or a duration.

## The transcript's schema

```json
{
  "schema": "htsvsp.parity.ioctl/1",
  "probe_version": "0.1.0",
  "port": "COM3",
  "matrix": "PLAN.md 7.3",
  "codes_covered": 30,
  "must_fail_codes": 4,
  "case_count": 44,
  "normalization": "...",
  "environment": "see the matching .meta.json for the run stamp",
  "cases": [
    {
      "id": "vendor.report",
      "code": "0x001b0330",
      "input_len": 0,
      "output_len": 144,
      "note": "144 bytes: the original 12 fields (88) plus the F8/F9 lifecycle counters",
      "status": "0x00000000",
      "information": 144,
      "pending": 0,
      "output": "0000...",
      "report_counters_delta": { "bytesRead": 0, "...": 0 }
    }
  ]
}
```

* `status` is the driver's **NTSTATUS**, not a Win32 error: the probe calls
  `NtDeviceIoControlFile` so `STATUS_INVALID_PARAMETER` stays distinguishable
  from `STATUS_INVALID_DEVICE_REQUEST` and `STATUS_BUFFER_TOO_SMALL` from
  `STATUS_INVALID_BUFFER_SIZE`. A `DeviceIoControl`-based probe could not record
  that.
* `information` is the `IoStatusBlock.Information` the driver completed with -
  the bytes-returned figure `PLAN.md` M4 compares.
* `output` is the caller's buffer after the request, lowercase hex. On a failed
  case the buffer is whatever the caller passed in (zeros), because the driver
  wrote nothing; the status says so.
* `pending` is 1 only if the request was still outstanding when its bounded wait
  expired. In this capture every case completed.

### Why the REPORT case is normalized

`IOCTL_HTSVSP_REPORT` returns absolute counters, and some of them
(`fileCleanups`, and any byte counters on a port that has been used) change per
process, so a raw copy could never be byte-identical across runs. The probe
therefore records each counter as **its delta from the snapshot taken before the
first case**, and publishes the deltas again as named fields
(`report_counters_delta`) so a diff names the counter that moved instead of
printing a 288-character hex string. `traceLevel` and `waitUnits` are absolute -
the driver stamps them into the reply and the case list sets them explicitly
before reading them.

That is also the comparison M4 wants: at M4 both drivers are run by the same
probe, so both sides are normalized the same way and a non-zero delta is a real
behaviour difference, not a counter that happened to start higher.

## What this fixture does **not** contain

* **The 8 behavioural cases** (`PLAN.md` §7.3 B1-B8). B1-B5 need the read path
  (M5) and B7 changes the transport, so they are not IOCTL transcripts; B6 and
  B8 are already covered here as `serial.wait_on_mask` / `serial.set_wait_mask`
  and the two `set_loglevel` variants.
* **Timings.** No duration is recorded anywhere, on purpose.
* **Absolute counters.** See above; the `.meta.json` has the three that matter
  for attribution.

## Deviations from `PLAN.md` M2 worth knowing

1. `PLAN.md` M2's definition of done says
   `size_of::<HTS_VSP_REPORT>() == 88`. That was true when the plan was
   written. `inc/htsvsp.h` has since grown the seven F8/F9 transport-lifecycle
   counters, appended after the original twelve fields so that the first 88
   bytes stay byte-identical. The struct is **144** bytes; `htsvsp-abi` asserts
   144 *and* asserts that `peerDisconnects` starts at offset 88, which is the
   property the plan actually cares about (an old client's struct still lines
   up).
2. The matrix is 34 *slots* (30 implemented codes + 4 must-fail), but the
   transcript has 44 *records*: the vendor codes carry the valid/invalid/missing
   buffer variants the plan asks for, the line-control code carries an
   accept/reject pair, and the parked `WAIT_ON_MASK` and its completing
   `SET_WAIT_MASK` are two records. `codes_covered` and `must_fail_codes` in the
   header say so explicitly.
3. `SERIAL_LINE_CONTROL.WordLength` is the **bit count** (5..8), not the two-bit
   LCR mask - the driver's `QueueProcessSetLineControl` switches on 5/6/7/8.
   The first draft of the case list sent 3 (the mask for 8 bits) and the driver
   correctly rejected it; the transcript now records 8 as the accepted value and
   4 as the rejected one.
