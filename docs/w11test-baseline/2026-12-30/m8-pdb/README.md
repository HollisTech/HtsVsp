# M8 review round 4 — the symbol file (2026-12-30)

Evidence for PLAN.md M8 **deviation 6**: the driver package now carries full debug information,
and the build fails if it does not.

## What was wrong

`htsvsp.pdb` was already packaged, so the package *had* a symbol file — but rustc's release profile
emits no debug information, so it held public symbols only. The driver's own functions appeared
mangled and no driver source was named, which is why a stack from the shipped package resolved to
addresses and `+0x…` offsets instead of `device.rs:544`.

| Measurement | Before (`[profile.release]` default) | After (`debug = "full"`) |
|---|---|---|
| staged `htsvsp.pdb` | 4,542,464 bytes | 5,378,048 bytes |
| driver source files named in the PDB | **0** | **6** (`device.rs`, `driver.rs`, `lib.rs`, `log.rs`, `queue.rs`, `serial.rs`) |
| `x htsvsp!*device*` | `RNvNtCsdfJGulZoK4j_6HtsVsp6device21evt_driver_device_add` | `HtsVsp::device::evt_driver_device_add (struct wdk_sys::types::bindings::WDFDRIVER__ *, …)` |
| `u htsvsp!HtsVsp::device::evt_driver_device_add` | no source, no line | `…\rust\htsvsp\src\device.rs @ 544` |
| `cargo wdk build` footer | `Finished release profile [optimized]` | `Finished release profile [optimized + debuginfo]` |

Debugger sessions: `cdb -z bin\Release\x64\htsvsp\htsvsp.dll` with `.sympath` on the staged
directory, `.reload /f`, then `lm l` / `x` / `u`.

* `cdb-before-release-x64.txt` — the session on the package built before this change: `.sympath`,
  `.reload /f`, `lm l` — the PDB is found and loaded by name (`(private pdb symbols) …
  \HtsVsp.pdb`), so a symbol file *was* packaged; this transcript runs no `u`
* `cdb-before-symbols.txt` — `x htsvsp!*` on the same package: 1,282 symbols, every driver function
  mangled (`RNvNtCsdfJGulZoK4j_6HtsVsp6device21evt_driver_device_add`), so there is no demangled
  driver name to look up
* `cdb-before-source-line.txt` — the `u` attempt on that package, run against the pre-change build
  still in the cargo target directory (`…\release\build\htsvsp\a162033aef24f50a\out\HtsVsp.dll`,
  310,272 bytes, with its 4,542,464-byte `HtsVsp.pdb` — the "before" row above): the symbol is
  echoed back mangled with **no** `[file @ line]` annotation, and only instructions follow
* `cdb-after-symbols.txt` — `lm l` reports `(private pdb symbols) …\htsvsp\HtsVsp.pdb`; `x htsvsp!*device*` demangled
* `cdb-after-source-line.txt` — `u` opens at `device.rs @ 544`

Which source files each PDB names, counted out of the files themselves (five for the probe crate,
six for the driver, zero before the profile change): `pdb-sources.txt`.

The packaged file is `htsvsp.pdb` while the DLL's debug record names `HtsVsp.pdb`; the local lookup
is case-insensitive and resolved it in the sessions above (recorded for a future case-sensitive
symbol server).

## DUT runs

Both runs are `scripts/dut-smoke/payload-m8.ps1` staged by `stage-m8.sh` (which now carries the PDB
to the test machine) and started by `run-lc.sh` as SYSTEM.

| Run | Package | DoD 1 | DoD 2 | Note |
|---|---|---|---|---|
| `dut-run-m8-pdb-1.log` | `1.0.0.130-ec9e37f` | PASS | FAIL | built from the working tree before the commit; kept because it measured the pty **reachable** |
| `dut-run-m8-pdb-2.log` | `1.0.0.131-d12433a` | PASS | FAIL | the package built from the committed change; this is the one that counts |

DoD 1 on run 2, quoted from the log:

```
M8-CLEAN PASS packages=0 devnode_gone=True
M8-INSTALL PASS devcon exit=0
M8-HOSTLOAD PASS mappings=1 loaded_version=1.0.0.131-d12433a staged=c62c7224… loaded=c62c7224…
M8-PROBE1 PASS exit=0 / M8-PROBE2 PASS exit=0 / M8-DETERMINISM PASS byte-identical=True
M8-CLEANUP PASS packages=0 devnode_gone=True
M8-DOD1 PASS (clean install, staged module loaded, 44-record matrix byte-identical)
```

`scripts/parity/compare_run.py --fixture docs/rust-conversion/parity/baseline-ioctl.json --run
m8-131-ioctl.run1.json` → `VERDICT=PASS deltas=0 cases=44 expected_deltas=0`; both run JSONs hash to
`3eed196b83626f38e9fff78b2a7b50484df24530f6af4a4783c9180a4176ff57`, the committed fixture blob's
own sha256.

## DoD 2: the pty serves one client

DoD 2 (WinDbg over a Xen/XCP-ng pty) is still not met, and this cycle measured a second, precise
reason beside the missing guest login:

* The run whose log opens at 08:18:06 EST — `M8-KD-REACH PASS tcp=192.168.1.4:7002`, driver
  `transport state: 2`, kd writes 544 bytes, nothing comes back (the guest is not configured for
  serial kernel debugging).
* The run whose log opens at 08:24:34 EST — `M8-KD-REACH FAIL reachable=False`, `transport
  state: 0`, `bytes_written=0`, while `ss -ltn` on `xentest2` still shows qemu listening on
  `0.0.0.0:7002` and `iptables -S | grep 7001:7010` still shows the accept rule.

`ss -tnp` on `xentest2` explains it: the listener has exactly one accepted connection and it belongs
to `192.168.1.59` (`CavWin11.home.coneroddy.com`), not to the DUT (`192.168.1.33`). A second
debugger cannot attach while another machine holds the pty, so "the pty is free" is a precondition
of the DoD 2 re-run. `scripts/dut-smoke/payload-kdprobe.ps1` is the two-question check for it: which
`kd`/`vspControl` processes are alive on the guest, and does a TCP connect to the pty succeed.
