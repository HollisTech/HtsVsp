# M0b — the `rust/` workspace, built through the framework

Evidence for PLAN.md §3 **M0b**, on branch `feature-rust`. M0a (the framework's
cargo path) is a separate change in the `BuildTools` repository on branch
`feature-rust-build`; this document only records what M0b's own definition of
done asks for, with the commands and the observed output.

## 1. Built through the framework, no Visual Studio environment

```
.\BuildTools\build.ps1 -buildSystem cargo -configurations Release -platforms x64 -buildNumber 84
```

(`-buildNumber 84` pins the number, because `feature-rust` is not a protected
branch and `buildNumber` therefore returns `0` there — §2.4.)

Observed: `Release x64 Build Complete Status 0`, and

```
cargo wdk build --target-arch amd64 --profile release
INFO Packaging driver htsvsp (amd64)
INFO Copying files to package folder: ...\rust\target\x86_64-pc-windows-msvc\release\htsvsp_package
INFO Running stampinf
INFO Running inf2cat
INFO Running infverif
INFO Signing htsvsp.dll using signtool
INFO Signing htsvsp.cat using signtool
INFO Exporting WDRLocalTestCert from WDRTestCertStore using certmgr
staged htsvsp_package to ...\bin\Release\x64\htsvsp
```

The three log files are the ones the MSBuild path writes
(`logs/Build_Release_x64.log`, `..._errors.log`, `..._warnings.log`), produced by
`-buildSystem cargo` through the same `filterWarnings` policy: the two rustc
warnings the first build produced (`struct DeviceContext is never constructed`,
`crate HtsVsp should have a snake case name`) **failed the run** until they were
fixed or allow-reasoned, which is C5 doing its job rather than a promise.

## 2. Package

| file | bytes | sha256 (first 16) |
|---|---|---|
| `htsvsp.dll` | 228864 | `006d6aad511e6585` |
| `htsvsp.inf` | 6278 | `e69b88dc51ddae3e` |
| `htsvsp.cat` | 8110 | `6ceb5b0ab9049407` |
| `WDRLocalTestCert.cer` | 809 | `0778aed026878d47` |

`grep -c VCRUNTIME140 htsvsp.dll` → **0**: `+crt-static` holds, so `WUDFHost`
cannot require the VC++ redistributable to load the driver.

**D5, the DLL-name question, settled on evidence:** the package contains
`htsvsp.dll` (cargo-wdk names the copy after the package), not `HtsVsp.dll`.
That is compatible with the INF as it stands: `ComPort/htsvsp.inx` says
`HtsVsp.dll=1` in `[SourceDisksFiles]` and `ServiceBinary=%13%\HtsVsp.dll`,
Windows file names are case-insensitive, and the DUT install below proves the
file is found and loaded. The crate's `[lib] name` stays `HtsVsp` so the binary's
own `VERSIONINFO` (`VER_INTERNALNAME_STR "HtsVsp"`, from the shared
`ComPort/htsvsp.rc`) is unchanged. No INF edit is needed, so the D5 fallback is
not exercised.

**`htsvsp.inx` behaves as a build product:** `cmp ComPort/htsvsp.inx
rust/htsvsp/htsvsp.inx` is clean after a build, and the copy is gitignored, so
`git status` stays clean.

## 3. INF, decoded, and side by side with the C++ package

Rust package, decoded (`UmdfLibraryVersion` comes from stampinf via cargo-wdk's
WDK metadata):

| field | value |
|---|---|
| `Class` | `Ports` |
| `ClassGuid` | `{4D36E978-E325-11CE-BFC1-08002BE10318}` |
| `Provider` | `%ProviderString%` → `"Hollis Technology Solutions"` |
| `DriverVer` | `12/23/2026,1.0.0.84` |
| `UmdfLibraryVersion` | `2.33.0` |
| hardware id | `UMDF\HtsVsp` |
| `Include` | `WUDFRD.inf` |
| `ServiceBinary` | `%13%\HtsVsp.dll` |
| `CatalogFile` | `htsvsp.cat` |

Side by side with `bin/Release/x64/htsVsp/htsvsp.inf` (built from the same tree
at `-buildNumber 84`), the **only** difference in the whole file is:

```
< CatalogFile=htsvsp.cat        (C++)
> CatalogFile = htsvsp.cat      (Rust)
```

`stampinf` rewrites the directive with spaces around `=`. Everything else —
every class, hardware id, service, `UmdfServiceOrder`, `UmdfKernelModeClientPolicy`,
`UmdfFileObjectPolicy`, `UmdfFsContextUsePolicy`, `UmdfHostProcessSharing`,
`DriverVer` and `UmdfLibraryVersion` — is byte-for-byte the same text. Nothing
is unexplained, so nothing is raised as a question.

## 4. Strict `infverif` and `inf2cat`

Run by hand against the staged package, in the strict mode (`--sample` is a
rule-class for sample INFs and is not evidence here):

```
infverif /v /u htsvsp.inf
Running in Verbose
Running Universal INF check
Validating htsvsp.inf
INF is VALID
Checked 1 INF(s) in 0 m 0 s 11 ms

inf2cat /driver:. /os:10_X64 /verbose
Signability test complete.
Errors:   None
Warnings: None
```

## 5. Version data equal to the C++ build's, field for field

Probed with the checked-in `scripts/probe-rust-package-version.ps1`, both builds
at `-buildNumber 84` from the same commit:

| field | Rust (`bin/Release/x64/htsvsp`) | C++ (`bin/Release/x64/htsVsp`) |
|---|---|---|
| DLL `FileVersion` | `1.0.0.84-35bf7c9` | `1.0.0.84-35bf7c9` |
| `ProductVersion` | `1.0.0.84` | `1.0.0.84` |
| fixed version | `1.0.0.84` | `1.0.0.84` |
| `ProductName` | `HTS Build Samples 1.0.0.84-35bf7c9` | `HTS Build Samples 1.0.0.84-35bf7c9` |
| INF `DriverVer` | `12/23/2026,1.0.0.84` | `12/23/2026,1.0.0.84` |
| `UmdfLibraryVersion` | `2.33.0` | `2.33.0` |

Identical in every cell, including the `-35bf7c9` build string, which comes from
the framework's `headSha` — not from anything in `rust/`.

**The `n = 0` case, recorded per side as §2.4 requires** (the two builds differ
there and the difference is accepted, not fake-matched):

| | C++ at `n = 0` | Rust at `n = 0` |
|---|---|---|
| `STAMPINF_VERSION` | not set | not set (asserted: `tests/test-rust.ps1` C7) |
| what stampinf does | no `-v` reaches it, exits 0, leaves the `.inx` placeholder | cargo-wdk appends `-v *` itself, so the INF is clock-stamped |
| resulting `DriverVer` | `03/25/2005,0.0.0.1` | `<date>,<HH.MM.SS.mmm>` |

## 6. `cargo build` on a clean checkout

`inc/ntverp.h` is gitignored (`.gitignore:6`), so a fresh clone has none. With
it absent, a bare `cargo build` fails **at `htsvsp`'s build script** with one
line naming the framework script rather than an `rc.exe`/`embed-resource` error:

```
error: failed to run custom build command for `htsvsp v1.0.0 (...)`
Caused by:
  inc/ntverp.h is missing, and it is a gitignored build product: run
  BuildTools\build.ps1 -buildSystem cargo from the repository root, which
  creates it with versionfiles.ps1. A bare cargo build cannot.
```

After the framework build the same `cargo build` succeeds
(`Finished dev profile [unoptimized + debuginfo] target(s)`).

## 7. On the DUT (w11test, 192.168.1.33)

Run as `NT AUTHORITY\SYSTEM` through `scripts/dut-smoke/run-lc.sh` with
`scripts/dut-smoke/payload-m0b.ps1`, which installs the **framework-built
package with the shipped INF and the shipped hardware id** — not a renamed test
INF — and then puts the DUT back as it found it.

| step | observed |
|---|---|
| `pnputil /add-driver rust\htsvsp.inf /install` | exit 0, `Published Name: oem29.inf`, `Driver package installed on device: ROOT\PORTS\0000` |
| device state | `Status: Started`, `HTS Virtual Serial Port (COM3)`, `Class: Ports` |
| `WUDFHost` maps the driver | `WUDFHost pid 6676 maps c:\windows\system32\driverstore\filerepository\htsvsp.inf_amd64_da956e5ee88b1493\htsvsp.dll` |
| `vspControl --listDevices` | `COM3` |
| `pnputil /delete-driver oem29.inf /uninstall /force` | `Driver package uninstalled.` / `Driver package deleted successfully.`; device and package both gone |
| restore the C++ baseline | `pnputil /add-driver cpp\htsvsp.inf /install` exit 0; device back to `Status: Started` |

The pre-state was the C++ package bound as `oem22.inf`; the device is left
Started on the freshly added C++ package `oem29.inf`. Both packages have the same
original name and content, so the DUT's behaviour is unchanged, but the driver
store now holds two copies of the C++ INF — recorded here rather than silently
tidied, because deleting the wrong one would unbind the device.

## 8. Decisions and deviations the reviewer should see

1. **No `htsvsp-wdf` crate yet.** M0b's file list does not include it; the
   skeleton calls `wdk-sys` directly through `call_unsafe_wdf_function_binding!`
   the way the M1 spike proved. The safe layer is M2's.
2. **`DeviceContext` is declared but not allocated.** Allocating a zero-sized
   context would mean inventing the `WDF_OBJECT_CONTEXT_TYPE_INFO` plumbing ahead
   of the first field that needs it; M3 adds the field and the declaration.
3. **The COM-port device interface is registered in the skeleton**, though
   §2.1's file mapping puts device exposure at M3. M0b's own definition of done
   requires `vspControl --listDevices` to find the device, which is impossible
   without the interface vspControl enumerates. The plan is inconsistent here;
   the minimum was taken and nothing else from M3 (no reference string, no COM
   name, no registry) was pulled forward.
4. **`bin/<cfg>/<plat>/htsvsp/` and the C++ package's `bin/<cfg>/<plat>/htsVsp/`
   are the same directory on Windows**, so the two packages overwrite each other
   and cannot be compared in place. Each was copied aside for the tables above
   and for the DUT run. M7's INF parity work needs a decision: either stage the
   Rust package under a distinct directory name or keep one package per run.
5. **libclang is a hard prerequisite, contrary to §2.5.1 C2's parenthetical.**
   `wdk-sys` 0.5.2 runs bindgen in its own build script and aborts with
   `Unable to find libclang` without it; it does not ship pre-generated
   bindings. The framework now *exports* `-libclangPath` as `LIBCLANG_PATH` for
   the build (validating it first), which is what makes C2 useful rather than
   decorative. On this host `LIBCLANG_PATH` points at the pip `libclang`
   package's `clang/native` directory.
6. **The `BuildTools` gitlink is bumped to the M0a commit on
   `feature-rust-build`,** which is not merged. Per §2.5.4 that pointer must be
   re-pointed at the merge commit once the BuildTools PR lands; it is recorded as
   pending rather than pushed.

## 9. Review follow-up: the two questions on the M0a cargo path (Mark, 2026-12-23)

Mark's review of the M0 stop asked two things, and both changed the framework
rather than being explained away.

**1. Should `build.ps1` assume cargo when no MSBuild project is found but a
`Cargo.toml` is?** It now does, but only when the caller did not say and only
when the answer is unambiguous:

| Directory holds | `-buildSystem` not given | Result |
|---|---|---|
| an MSBuild project | any | msbuild, as before |
| no MSBuild project, a `Cargo.toml` | any | cargo, logged as `build system: cargo (inferred: ...)` |
| both | any | msbuild (the mixed case still has to say `-buildSystem cargo`) |
| no MSBuild project, a `Cargo.toml` | `-buildSystem msbuild` | refused: `No msbuild projects found` |

Naming the build system always wins, so an explicit choice is never overridden.
An inferred cargo run goes through the same refusals as an explicit one —
`Assert-CargoParameters` — so `-properties a=b` cannot slip through a default
invocation. The inference also runs *after* `-jsonFile` is applied, which fixed
a latent bug in the M0a landing: a `"buildSystem": "cargo"` from a JSON
parameter file used to be set after the refusal block had already been skipped.

**2. `-platforms all` forcing x64 looked wrong.** Agreed and changed:
`-platforms all` in cargo mode now builds `x64` **then** `ARM64`, both staged.
ARM64 remains a build-only gate (R20) — built, never run against a device, no
support claim — which is the risk Mark accepted explicitly.

Measured after the change on `tryst`, `-buildSystem cargo -configurations
Release -platforms all -buildNumber 84 -libclangPath <llvm17>`:

| Check | Result |
|---|---|
| framework run | `Release x64 Build Complete Status 0`, `Release ARM64 Build Complete Status 0` |
| staging | `bin/Release/x64/htsvsp/` and `bin/Release/ARM64/htsvsp/` each hold dll/inf/cat/pdb + `WDRLocalTestCert.cer` |
| PE machine | x64 dll = `AMD64`, ARM64 dll = `ARM64` |
| CRT | neither dll imports `VCRUNTIME140` (`+crt-static` holds on both) |
| ARM64 toolchain | `aarch64-pc-windows-msvc` std installed and now pinned in `rust/rust-toolchain.toml`, so a fresh host gets it from the toolchain file instead of failing with a missing `std` |
| ARM64 bindgen | LLVM 17 libclang (`-libclangPath`), consistent with R20's pin; LLVM 18 is the documented ARM64 breakage |

**Contract test.** `tests/test-rust.ps1` grew from 26 to 30 assertions: one for
`-platforms all` (two builds, amd64 then arm64, in that order) and three for the
C3 inference (built as cargo with the inference logged; refused when msbuild is
stated; a mixed directory still reported as a stated choice, not an inference).
The inference rows run against a *copy* of the fixture with `Stub.vcxproj`
removed, so there is no second checked-in crate to keep in step by hand.
30/30 pass, and `tests/test1.ps1` (the MSBuild regression) still passes
unchanged: `Release x64 Build Complete Status 0`.

**What later milestones inherit.** The ARM64 package is a build artefact only —
M7's INF parity table must compare it as such, and the ARM64 rows still carry no
device evidence. The CI job in §3/M7 currently passes `-platforms x64`
explicitly; `-platforms all` is available if the CI job should start building
ARM64, at the cost of the aarch64 std target and LLVM 17 on the runner.
