# 05 — Parity report: the Rust port measured against the C++ driver

**Status 2026-12-26 (M7): the three parity layers are measured and green except one open
performance bullet. M8 — parity sign-off on a clean install, and retirement of the C++
driver — has not started.** This report is the roll-up PLAN.md §3 M7 asks for; the primary
evidence stays in the per-milestone transcripts under `docs/w11test-baseline/`, and every
number below is quoted from one of them rather than re-asserted here.

Parity is demonstrated in three independent layers (PLAN.md §7.2), because none of them alone
is convincing: the **interface** (what the package declares), the **contract** (what the driver
answers), and the **behaviour** (what it does end to end). §4 adds the performance gate, §5 the
build gates, §6 the test inventory, §7 what is deliberately different, and §8 what M8 still owes.

---

## 1. Interface parity (static) — the INF

Generated, not hand-written: `scripts/parity/inf_parity.py` decodes both staged INFs and
compares them field by field; its output is [`inf-parity.md`](inf-parity.md). Both packages
were built at **build number 98** through the same framework script, on the same day, with the
same `.inx` (`ComPort/htsvsp.inx` — the Rust one is a byte copy, D5).

| Platform | Fields compared | Identical | Justified differences | Unexplained |
|---|---|---|---|---|
| Release x64 | 47 | **47** | 0 | 0 |
| Release ARM64 | 47 | 46 | 1 — `UmdfLibraryVersion` | 0 |
| n = 0 (the recorded exception) | 47 | 46 | 1 — `DriverVer` | 0 |

* **`DriverVer` is not an accepted difference.** At `n = 98` both packages declare
  `12/26/2026,1.0.0.98` — date and `M.m.p.<n>` — on **x64 and ARM64**. This is the DoD's
  "not an accepted difference any more", measured rather than argued.
* **`UmdfLibraryVersion` is the one intended difference, and it is on ARM64 only.** The Rust
  package declares `2.33.0` on both platforms (D7/D8, §2.1). The C++ **x64** package also
  declares `2.33.0`; the C++ **ARM64** package still declares `2.15.0` — its ARM64
  configuration never got the UMDF-minor bump the x64 one did. That is a property of the C++
  tree being retired at M8, not a Rust deviation, and it is a row in the table rather than a
  footnote.
* **`n = 0`, measured (and the plan corrected).** §2.4 predicted that at `n = 0` the C++ build
  leaves the `.inx` placeholder and only the Rust build clock-stamps. Measured on 2026-12-26:
  **both** clock-stamp, in the same `h.m.s.millis` shape — C++ `12/26/2026,7.26.2.742`, Rust
  `12/26/2026,7.26.30.128` — so the two runs cannot agree and the row is excluded from the
  equality claim. `n = 0` is a development build; the framework emits no `STAMPINF_VERSION` for
  it (C7).
* **Byte-identical is not the bar; field-identical is.** The two x64 INFs differ in 2,268 bytes
  of whitespace and line layout (`CatalogFile = htsvsp.cat` vs `CatalogFile=htsvsp.cat`) because
  `stampinf`/`msbuild` and `cargo-wdk` format what they emit differently. Every field decodes to
  the same value, which is what `infverif` and PnP consume.

## 2. Contract parity (differential) — the IOCTL matrix

The fixture is P0's capture from the **C++ driver**:
`docs/rust-conversion/parity/baseline-ioctl.json` (sha256 `d5d62b1a…`), 44 records covering
**30 implemented codes + 4 must-fail codes** (PLAN.md §7.3), captured against module
`777957de…` `1.0.0.84-35bf7c9`, with two consecutive runs byte-identical.

* **M4, G5: zero deltas.** `htsvsp-probe` replayed all 44 records against the Rust package and
  the diff was empty — status code, information/bytes-returned and output bytes, including the
  cases that are wrong today and were preserved on purpose (`GET_TIMEOUTS` zeros, the `GET_*`
  no-ops, `STATUS_INVALID_PARAMETER` for everything unimplemented). Evidence:
  `docs/w11test-baseline/2026-12-24/m4/parity-diff.txt` and `dut-run-m4-2.log`.
* The one case that *was* fixed — `IOCTL_SERIAL_CLR_DTR` returning `"IOCTL_SERIAL_SET_DTR"` in
  the trace name — was fixed in **both** trees on review, so the traces still match (M4
  deviation 7).
* `cargo test` keeps the matrix honest without a DUT: the case list, the 30 codes, the 4
  must-fail codes and the `STATUS_INVALID_PARAMETER` default are asserted in
  `rust/htsvsp-probe/src/cases.rs` and `rust/htsvsp/src/ioctl/`.

## 3. Behavioural parity (end-to-end) — the data path and the teardown

Measured on `w11test`, one boot, **both builds, one payload**, with a positive control each
phase (`probe-read.exe`, the C++ client from `scripts/dut-smoke/`, must move bytes before any
comparison counts — M5 review round 1's defect was a harness that could not tell "driver broken"
from "probe broken").

| DoD | C++ reference | Rust port | Evidence |
|---|---|---|---|
| 10 MB transfer, byte-identical | 3 × 10 MB, **31,457,280 of 31,457,280 bytes** back, 0 mismatching | same | `m5/dut-run-m5-9.log` |
| B1 read, no timeouts | `STATUS_TIMEOUT` in **1502 ms** (3 × 500 ms) | `STATUS_TIMEOUT` in **1504 ms** | same |
| B2 read + interval timer | `STATUS_SUCCESS`, **8 bytes**, 601 ms | `STATUS_SUCCESS`, **8 bytes**, 599 ms | same |
| B3 read + total timer | `STATUS_CANCELLED`, **8 bytes**, 401 ms | `STATUS_CANCELLED`, **8 bytes**, 401 ms | same |
| B5 cancel a pending read | 1000/1000 cancelled, exactly once | 1000/1000 cancelled | same |
| Server mode, one client at a time | flow **5/7** (`HANDOVER`, `HANDOVER-UP` fail on both) | flow **5/7**, identical per-check outcomes | `m6/dut-run-m6-9.log` |
| Uninstall with a pending read and a connected peer | **154 ms**, no crash | **45 ms**, no crash (bar 5000) | same |
| 10 install/uninstall cycles | `WUDFHost` handles 253 ×10 (spread 0), `\KernelObjects` 23→23, `WSACleanup` 10/10 | same | same |

The server-mode row is graded as **parity**, not as an absolute pass count: `HANDOVER` and
`HANDOVER-UP` fail on the C++ reference too, and the check compares the two builds' seven
per-check outcomes in the same boot (M6 deviation 3 records the form). The unload row is the
app-closes-500 ms form; the strict synchronous form is 25.6 s on **both** builds, which is PnP
waiting for the application, not the driver.

## 4. Performance (§7.4) — the one open shortfall

Instrument per §7.4: 10 MB pushes through the port, CPU of `WUDFHost.exe` with a read pending
and idle, `REPORT` counters as the cross-check. Same DUT, same link, same file, in one boot so
the machine's state is common to both builds.

| Metric | C++ (early) | C++ (late, same boot) | Rust | Ratio |
|---|---|---|---|---|
| 4096-byte reads, window 8 | 7.862 MB/s | 7.311 MB/s | **5.370 MB/s** | **0.683** vs early, **0.735** vs late |
| 64 KB chunk push (diagnostic) | 67.059 MB/s | 63.738 MB/s | 66.098 MB/s | 0.986 / 1.037 |
| `WUDFHost` CPU per 3 × 10 MB | 1.734 s | — | 1.672 s | 0.96 (Rust lower) |

**Verdict: below the bar, and §7.4 says a shortfall "is a blocker for M8, not a note".** The
64 KB row is the informative part: at 64 KB the ratio is ~1.0, so the cost is **per request,
not per byte** — the reference's 4096-byte path completes faster per request than the port's.
The measurement is stable in both directions: re-measuring the C++ baseline *late* in the same
boot (7.311 MB/s, 0.93 of its own early figure) moves the ratio from 0.683 to 0.735, which is
still far short of 0.95, and the drift is the machine, not the driver (M5 deviation 11).

Idle CPU: no regression — `0.0578` CPU-s per MB (C++) vs `0.0557` (Rust).

What has already been ruled out (M5 round 4): the per-request trace gate. `trace_at!` now
implements `internal.h:65-71`'s `level <= TraceLevel` filter with the same level values, and
the data path's per-request lines sit behind `TRACE_LEVEL_VERBOSE`, so a release build at level
0 pays one atomic load and no formatting. The gate is not the cost.

## 5. Build gates (PLAN.md §7.1)

| Gate | What it requires | Status 2026-12-26 |
|---|---|---|
| **G1** | `build.ps1 -buildSystem cargo` succeeds; clippy + fmt clean | **green** — build number 98, `Release x64 Build Complete Status 0` (`m7/framework-build-rust-x64.log`); clippy `-D warnings` and `fmt --check` exit 0. **Restated at M8 review round 2 (2026-12-27):** the gate's substance is "the framework builds the signed package", and it is now measured through the *one* build — `rust/htsvsp.vcxproj` in `htsvsp.sln`, so `build.ps1` (MSBuild mode) builds the applications and the driver together. Build number 112 → `Release x64 Build Complete Status 0`, staged `bin/Release/x64/htsvsp/htsvsp.dll` (316,416 bytes), INF `DriverVer = 12/27/2026,1.0.0.112`. `-buildSystem cargo` remains available and unchanged (`PLAN.md` §3 M8 deviation 5); it is no longer how this repository is built. |
| **G2** | package without `--sample`, strict `infverif`, `inf2cat` signability `Errors: None`, staged under `bin/<config>/<platform>/`, no `VCRUNTIME140.dll` in the imports | **green** — `cargo wdk build` runs `stampinf`, `inf2cat`, `infverif` and signs both files; staged to `bin/Release/x64/htsvsp/` |
| **G3** | `cargo test --workspace` green (includes the ABI size assertions) | **green** — 72 tests, 0 failed, 1 ignored doctest |
| **G4** | install on the DUT, device Started, uninstall clean, no `WUDFHost` crash | **green at M6** — `dut-run-m6-9.log`, 21/21 checks, ten cycles |
| **G5** | probe diff against the golden transcript: zero unexplained deltas | **green at M4** — 44/44 records |
| **G6** | throughput ≥ 95 % of baseline and no idle-CPU regression | **OPEN — throughput 0.683/0.735, idle CPU fine (§4). A blocker for M8.** |

## 6. Test inventory (M7's "test suite consolidated")

One command, `cargo test --workspace`, covers all four crates. The 72 tests and what each suite
is responsible for:

| Crate / module | Tests | What it pins |
|---|---|---|
| `htsvsp::serial` | 7 | LCR encode/decode, the 3×2×5 stop-bit/parity/word-length matrix |
| `htsvsp::ioctl::mod` | 3 | the 30-code dispatch, the must-fail set, `STATUS_INVALID_PARAMETER` default |
| `htsvsp::network::timers` | 4 | `calculateReadTimers` against the C++ table |
| `htsvsp::network::client` | 5 | the reader-thread state machine, F8's bounded re-dial |
| `htsvsp::network::service` | 3 | the accept loop's one-client-at-a-time rules |
| `htsvsp::network::shutdown` | 6 | teardown ordering: wake every event, bounded join, no `TerminateThread`, the 5 s bound |
| `htsvsp::queue` | 3 | queue creation, the read manual queue, cancel ownership |
| `htsvsp::device` | 3 | the device context, interface/PDO naming, `REPORT` snapshot |
| `htsvsp::log` | 5 | the level table, "0 is errors only", `a_higher_level_admits_more_lines`, the `SET_LOGLEVEL` range rule (B8), the sink's path budget |
| `htsvsp::contract` | 3 | **D5** the INF is a byte copy of the `.inx`; **D11** the placeholder `DriverVer` and `$UMDFVERSION$` token survive; the binary name agrees across INF, `UmdfService` and `[lib] name` |
| `htsvsp-wdf` | 20 | the raw layer: contexts, request ownership (double completion is a compile error), registry key close-on-drop, unicode string limits, queue/`WDFMEMORY` wrappers, the SDK layout assertions |
| `htsvsp-abi` | 7 | ABI sizes/offsets: `HTS_VSP_CONFIG` 260, `address` at offset 4, `HTS_VSP_REPORT` 144 with the 88-byte legacy prefix, `SERIAL_TIMEOUTS` 20, `SERIAL_LINE_CONTROL` 3 |
| `htsvsp-probe` | 3 | the case list against the fixture's schema |

Deliberately not unit-tested, and why: anything that needs a loaded driver (WDF requires a
host), which is what the DUT payloads measure instead; and the probe's Win32 surface, which is
exercised on the DUT rather than mocked.

## 7. Deliberately different — the deviations a reviewer should know

Each is recorded in full in `PLAN.md` (§3's per-milestone deviation lists, 40+ rows by now).
The ones that change how this report should be read:

1. **UMDF 2.33, minimum 2.31** (D7/D8). The one INF field the port changes; the C++ ARM64
   package is the one still at 2.15.
2. **The strict unload form.** The DoD's "uninstall with a pending read" is measured in the
   app-closes-500 ms form; the synchronous form is PnP waiting, and it is 25.6 s on both builds.
3. **`WSACleanup` is proven by a marker file.** A session-0 `OutputDebugStringA` listener
   records **zero** driver lines from a UMDF host on this guest, so the driver also appends the
   line to `C:\ProgramData\HtsVsp\wsacleanup.log` (M6 deviation 1).
4. **Server mode is graded on parity**, not on an absolute count, because two of the seven
   checks fail on the reference too (M6 deviation 3).
5. **ARM64 is build-only** (R20, Q5). No support claim, and no DUT run.

## 8. The ARM64 build gate (M7's fourth bullet)

`cargo wdk build --target-arch arm64` **produces a package**: PE machine `0xaa64` (ARM64),
**312,320 bytes** — the signed DLL at
`rust/target/aarch64-pc-windows-msvc/release/htsvsp_package/htsvsp.dll`, sha256 `54673e31…`
(the raw pre-signing `release/HtsVsp.dll` is 305,152 bytes; the earlier 310,272 figure in this
report matched neither file and is corrected here) — INF `UmdfLibraryVersion=2.33.0`,
`DriverVer 12/26/2026,1.0.0.98`, signed with the same test certificate.

Getting there exposed a real toolchain defect, which is why the framework invocation is recorded
as **failed** rather than quietly replaced:

* `build.ps1 -buildSystem cargo -platforms ARM64` fails in `wdk-sys 0.5.2`'s build script:
  bindgen for `aarch64-pc-windows-msvc` reports `conflicting types for '__prefetch'` from
  `C:\Program Files (x86)\Windows Kits\10\Include\10.0.26100.0\km\crt\intrin.h:413`.
* Cause: the **installed** kit is `10.0.26100.0`, whose `km/crt/intrin.h` declares
  `void __cdecl __prefetch(const void *)` unguarded. The WDK **NuGet** packages
  (`Microsoft.Windows.WDK.ARM64.10.0.26100.3323`, `…28000.2526`) carry a servicing fix: a
  `// Clang 18 has an incorrect definition of __prefetch` branch with a `void *` overload for
  clang. `wdk-build` prefers the installed kit when it exists.
* Workaround used for the evidence, and its shape is the recommendation: a content root whose
  `Include`/`Lib`/`build` come from the NuGet ARM64 package and whose `Tools`/`bin`/`Redist`
  come from the installed kit (`scripts/parity/m7-wdk-root.py`), then
  `cargo wdk build --target-arch arm64` with `WDKContentRoot` pointing at it.
* **Follow-up (framework, Q11):** the cargo path does not export
  `WDKContentRoot`/`WDKBinRoot`/`WDKToolRoot` from the project's WDK NuGet package, so x64
  happens to work against the installed kit and ARM64 does not. Pinning the content root — and
  therefore the headers — is what Q11 already asks for; it needs its own card in BuildTools.

## 9. What M8 still owes

* **A clean install** of the Rust package (not an upgrade over the C++ one) with the full parity
  matrix green on the DUT — **done at M8**: `scripts/dut-smoke/payload-m8.ps1` purges the guest and
  gates on being clean (`M8-CLEAN PASS packages=0 devnode_gone=True`), installs the single Rust
  package and reproduces the 44-record matrix byte-identically on two runs —
  `VERDICT=PASS deltas=0 cases=44`, transcript sha256 `3eed196b…`, which is the committed blob's
  hash (line-ending normalised; the worktree copy hashes differently under `core.autocrlf=true`).
  Evidence: `docs/w11test-baseline/2026-12-27/m8/dut-run-m8-{1,2}.log`.
* **The G6 throughput bullet** (§4): the port is at 0.683–0.735 of the C++ baseline on
  4096-byte reads. §7.4 makes that a blocker for sign-off; M5 was merged with the shortfall
  recorded (deviation 10 in the M5 section), so this bullet is **still short** and is the one
  measured parity number the sign-off has to weigh.
* **The WinDbg session against a Xen/XCP-ng pty** (`03` §6.2 step 4) — **measured at M8, not met**.
  The pty exists (`W10LTSC21H2`: `platform:hvm_serial=tcp::7002,server,nodelay,nowait` on
  `xentest2`), the DUT reaches it (`M8-KD-REACH PASS`), the driver's client mode connects to it
  (`transport state 2` = `CLIENT_UP`), and `kd.exe` opens `\\.\COM3` and writes 544 bytes — but the
  guest returns nothing: it is at its Windows lock screen, i.e. booted without serial kernel
  debugging, and enabling that (`bcdedit /debug on`, `bcdedit /dbgsettings serial debugport:1
  baudrate:115200`) needs a login inside the guest. Evidence:
  `docs/w11test-baseline/2026-12-27/m8/{dut-run-m8-2.log,xen-pty-evidence.txt}`.
* **Retirement of `ComPort/*.cpp`**, the solution entry, the CodeQL paths, and the §9 checklist —
  **done at M8** for the deletion, the solution entry (`htsVsp` out of `htsvsp.sln`, and CI still
  builds the solution) and the CodeQL paths (`languages: rust`, `build-mode: none`); the §9
  checklist is the reviewer's. Note the CodeQL job never covered `App/**` — its old
  `projectPath` was `./ComPort` — so no C++-app analysis was lost that ever existed.
