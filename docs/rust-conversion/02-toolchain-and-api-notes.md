# 02 — UMDF drivers in Rust with `windows-drivers-rs`: toolchain and API notes

**Purpose.** Establish exactly how a UMDF driver is written, built, packaged and signed with Microsoft's Rust-for-Windows-drivers project, so `PLAN.md` can commit to a concrete target structure and toolchain for converting VirtualSerial.

**Basis.** Everything below was read from source at pinned commits (see [§5 References](#5-references) for the permalinks):

| Upstream | Commit | Read on |
|---|---|---|
| `microsoft/windows-drivers-rs` | `f8d9020bcd2b3be5581b6f42b29481f6e294a5a0` ("fix(cargo-wdk): export test certificate directly to package folder after signing (#780)", 2026-12-21) | 2026-12-22 |
| `microsoft/Windows-rust-driver-samples` | `0badf9127c172ad00bb674bef9786942b3eddf0f` (2026-11-04) | 2026-12-22 |
| `HollisTech/VirtualSerial` | `1ae1077` (branch `feature-rust` base) | 2026-12-22 |

**What this document is not.** No driver was compiled while writing it: this machine had no WDK, no LLVM and a Rust 1.41.0 default toolchain (see [Appendix A](#appendix-a--local-preconditions-observed-on-tryst-2026-12-22)). Code sketches are therefore *derived from upstream source and the official samples*. **The build proof now exists**: [`02a-smoke-test.md`](02a-smoke-test.md) records the toolchain actually installed on this host and the verbatim result of building `examples/sample-umdf-driver` (verdict: PASS — `cargo wdk` clean, `cargo make` after a `rust-script` path-length patch, crates.io-only UMDF build clean). Where the two documents disagree on an environment fact, 02a measured it and wins.

Upstream has **no `docs/` directory** at this commit — the documentation surfaces are `README.md`, `AGENTS.md`, the per-crate `CHANGELOG.md`s, `crates/cargo-wdk/README.md`, the rustdoc in `crates/wdk*/src`, and the `.github/` CI definitions.

---

## 1. Toolchain

### 1.1 Version matrix (all pinned, nothing "latest")

| Component | Required version | Where that is pinned | Notes |
|---|---|---|---|
| Rust compiler | **stable**, edition **2024**, MSRV **1.91.0**, `resolver = "3"` | `Cargo.toml` `[workspace.package]` `edition`/`rust-version`; `AGENTS.md` L90 | Nightly is **not** required to build drivers. CI builds with `stable`, `beta` *and* `nightly` (`.github/workflows/build.yaml` L44-47) |
| Rust target | `x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc` | `build.yaml` L53-57; `CpuArchitecture::try_from_cargo_str` accepts only `x86_64`/`aarch64` | `x86`/i686 builds **panic**: `"The target architecture, x86, is currently not supported."` (`crates/wdk-build/src/lib.rs` L1440-1449, L151-153) |
| LLVM / clang (`libclang` for `bindgen`) | **17.0.6** | `README.md` L32-35 (`winget install -i LLVM.LLVM --version 17.0.6 --force`); `build.yaml` L41-42 `llvm: 17.0.6`; `AGENTS.md` L27 | LLVM 18 has a bug that breaks ARM64 binding generation. LLVM ≥ 20 is needed for `ufxclient.h` to be included at all (USB/UFX API subset only — `crates/wdk-build/src/lib.rs` L1012-1027) |
| WDK | **10.0.22621** (Ni/22H2), **10.0.26100** (Ge), **10.0.28000** (Br) are the tested releases; "WDK 22H2 and newer" is the support statement | `build.yaml` L33-39; `README.md` L18 | The configured UMDF minor version must exist as `<WDKContentRoot>\Include\wdf\umdf\<major>.<minor>` (`crates/wdk-build/src/lib.rs` L586-591 joins `Include/wdf/umdf/{major}.{minor}` directly — verified in the smoke test, see `02a-smoke-test.md` §2; this is **not** under `Include\<sdkver>\`) |
| Windows SDK | build number **must match** the WDK | MS Learn, *Download the WDK* ("The provided links for the SDK and the WDK have matching build numbers, which is always required for the kits to work together") | |
| Visual Studio | **2026** for WDK 28000.x, **2022** for WDK 26100.6584; needs *Desktop development with C++* + the *Windows Driver Kit* individual component | MS Learn, *Download the WDK* | Cargo never invokes MSBuild; VS supplies the MSVC toolchain/linker and installs the WDK. The eWDK (ISO + `LaunchBuildEnv.cmd`) is the no-install alternative (`AGENTS.md` L27) |
| `cargo-make` | **≥ 0.37.16** | `crates/wdk-build/rust-driver-makefile.toml` L5 (`min_version = "0.37.16"`) | Install with `--no-default-features --features tls-native` (`README.md` L37) |
| `rust-script` | **≥ 0.30.0** | `rust-driver-makefile.toml` L118, L140 (`install_crate = { crate_name = "rust-script", min_version = "0.30.0" }`) | Installed automatically by cargo-make on first task run |
| `cargo-wdk` (alternative front-end) | **0.2.0** (published 2026-10-26) | `crates/cargo-wdk/Cargo.toml` L11; crates.io `max_stable_version = 0.2.0` | README calls it a **preview** that "will replace `cargo-make`" (L181) |
| Driver crates | `wdk` **0.5.0**, `wdk-sys` **0.5.2**, `wdk-macros` **=0.5.2**, `wdk-build` **0.6.0**, `wdk-alloc` **0.4.2**, `wdk-panic` **0.5.0** | `Cargo.toml` `[workspace.dependencies]`; all published on crates.io (`wdk-build` 0.6.0 on 2026-10-26) | `wdk-macros` must be pinned with `=` to `wdk-sys` (CI `version-checks.yaml`) |

### 1.2 Rust channel — the answer is "stable"

There is no nightly requirement. The repo needs nightly only for its own `rustfmt` unstable options and for the optional `nightly` feature flag (`AGENTS.md` L90; `examples/sample-umdf-driver/Cargo.toml` `nightly = ["wdk-sys/nightly", "wdk/nightly"]`). Build the driver on stable:

```powershell
rustup default stable
rustup target add x86_64-pc-windows-msvc   # or aarch64-pc-windows-msvc
rustc --version                            # must be >= 1.91.0 (edition 2024)
```

Two hard gates live in `build.rs` and fail the build rather than warn:

1. **Static CRT is mandatory.** `configure_wdk_binary_build()` returns `ConfigError::StaticCrtNotEnabled` unless `-C target-feature=+crt-static` is in effect (`crates/wdk-build/src/lib.rs` L1216-1222). The repo sets it in `.cargo/config.toml`; `cargo wdk new` writes the same file (`crates/cargo-wdk/templates/config.toml.tmp`).
2. **Exactly one WDK configuration per Cargo build graph.** Bindings are generated per configuration, so two crates with different `metadata.wdk` values in one graph is an error (`Config::from_env_auto` documents "multiple conflicting `metadata::Wdk` configurations are detected"; `Cargo.toml` excludes each example/test from the root workspace for this reason).

### 1.3 Environment and PATH

`wdk-build` does **not** require a developer prompt if the WDK is installed system-wide, because it resolves the kit root itself (`crates/wdk-build/src/utils.rs` L32-97):

1. `WDKContentRoot` env var (set by an eWDK prompt → `D:\EWDK\...`),
2. `MicrosoftKitRoot` + optional `WDKKitVersion`,
3. registry `HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots\KitsRoot10`,
4. registry `HKLM\SOFTWARE\Wow6432Node\...\KitsRoot10`.

The `cargo make` `wdk-build-init` task then **prepends to `PATH`** the WDK build and tool directories (`crates/wdk-build/src/cargo_make.rs` L541-597): `<KitsRoot10>\bin\<sdkver>\<hostarch>`, `<KitsRoot10>\bin\<sdkver>\x86`, and `<KitsRoot10>\tools\<sdkver>\<hostarch>` — which is how `stampinf`, `inf2cat`, `signtool`, `certmgr`, `makecert` are found. It also honours `WindowsSdkBinPath` and `WDKToolRoot`/`WDKBinRoot` (the env vars the NuGet WDK layout uses — see `.github/actions/install-wdk/action.yaml`).

Practical consequence: **build through `cargo make` (or `cargo wdk`), not bare `cargo build`,** or `stampinf`/`inf2cat`/`signtool` will not be on `PATH` and the packaging flow will fail.

### 1.4 Bootstrap from a clean machine (PowerShell)

```powershell
# 1. Visual Studio 2026 (or 2022) with "Desktop development with C++" + the WDK component,
#    or mount the eWDK ISO and run LaunchBuildEnv.cmd
# 2. LLVM 17.0.6 (libclang for bindgen) — pick the "add to PATH" option
winget install -i LLVM.LLVM --version 17.0.6 --force
clang --version                       # expect 17.0.6

# 3. Rust stable + MSVC target
rustup default stable
rustup target add x86_64-pc-windows-msvc
rustc --version                       # >= 1.91.0

# 4. Packaging tooling
cargo install --locked cargo-make --no-default-features --features tls-native
cargo make --version                  # >= 0.37.16

# 5. Optional: the preview front-end
cargo install cargo-wdk               # 0.2.0
```

Verification that the WDK is visible to the build (no `cargo make` task prints this, so check directly):

```powershell
reg query "HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots" /v KitsRoot10
Get-ChildItem "$((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10)\Include" | Select-Object Name
Get-ChildItem "$((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10)\Include\wdf\umdf"
```

The second-to-last command lists SDK/WDK versions; the last must list the UMDF minor versions available (e.g. `2.31`, `2.33`, `2.35`) — those directory names are exactly what `target-umdf-version-minor` must match. Note the `wdf\umdf` directory sits directly under `Include`, next to the `10.0.<build>` SDK directories, **not** inside them (verified against WDK 10.0.28000.3231 in the smoke test).

---

## 2. Crate & build layout

### 2.1 Upstream crate layering

| Crate | Role | Why it matters for conversion |
|---|---|---|
| `wdk-build` | build-time: bindgen configuration, linker settings, `cargo-make` task generation (`rust-driver-makefile.toml`) | This is what makes `cargo make` produce an INF/CAT/signed DLL |
| `wdk-sys` | raw FFI (`#![no_std]`, `links = "wdk"`): bindgen output + hand-written macros | **All real WDF work happens here** |
| `wdk-macros` | proc-macros; consumed only via `wdk-sys` re-export | provides `call_unsafe_wdf_function_binding!` |
| `wdk` | safe wrappers — currently only `println!`/`print!`/`fmt`, `nt_success`, `paged_code` (kernel only), `wdf::{Timer, SpinLock}`, `dbg_break` | **the whole safe surface**; nothing for queues/requests/registry/strings |
| `wdk-alloc` | `WdkAllocator` global allocator | kernel only; not needed for UMDF (sample uses `std`) |
| `wdk-panic` | panic handlers, `install_panic_hook()` | used by the UMDF sample to make panics readable |
| `cargo-wdk` | `cargo wdk new` / `cargo wdk build` (preview) | scaffolding + one-command packaging |

`wdk-sys` selects the driver model via custom `cfg` flags emitted by `wdk-build` (`driver_model__driver_type`, `driver_model__umdf_version_major`, …), not Cargo features. For UMDF the crate exposes `wdk_sys::windows` (Win32 APIs: `OutputDebugStringA`, …) instead of `wdk_sys::ntddk` (`crates/wdk-sys/src/lib.rs` L20-31):

```rust
#[cfg(any(driver_model__driver_type = "WDM", driver_model__driver_type = "KMDF"))]
pub mod ntddk;

#[cfg(driver_model__driver_type = "UMDF")]
pub mod windows;

#[cfg(any(driver_model__driver_type = "KMDF", driver_model__driver_type = "UMDF"))]
pub mod wdf;
```

That is the mechanical reason `DbgPrint`, `PAGED_CODE`, `ExAllocatePool*` and friends are unavailable in a UMDF crate: they are not generated.

### 2.2 The sample crate, file by file

`examples/sample-umdf-driver` (`f8d9020`):

```
examples/sample-umdf-driver/
├── Cargo.toml                 # package + metadata.wdk.driver-model + cdylib
├── Cargo.lock
├── Makefile.toml              # 2-line extend of wdk-build's makefiles
├── README.md                  # build + install + test-to-capture-prints steps
├── build.rs                   # one call into wdk-build
├── sample_umdf_driver.inx     # INF template (UTF-16LE in repo)
└── src/lib.rs                 # DriverEntry + EvtDriverDeviceAdd + EvtDriverUnload
```

**`Cargo.toml`** — the four things that make it a driver crate (L13-33 of the file):

```toml
[package.metadata.wdk.driver-model]
driver-type = "UMDF"
target-umdf-version-minor = 31      # sample pins UMDF 2.31
umdf-version-major = 2

[lib]
crate-type = ["cdylib"]

[build-dependencies]
wdk-build.path = "../../crates/wdk-build"

[dependencies]
wdk.path = "../../crates/wdk"
wdk-panic.path = "../../crates/wdk-panic"
wdk-sys.path = "../../crates/wdk-sys"

[dev-dependencies]
wdk-sys = { features = ["test-stubs"], path = "../../crates/wdk-sys" }
```

Note what is **absent** compared to a KMDF driver: no `[profile.*] panic = "abort"`, no `#![no_std]`, no `wdk-alloc`. UMDF crates are ordinary `std` cdylibs — `src/lib.rs` starts with `use std::{ffi::CString, slice, string::String};`.

**`build.rs`** — three lines plus a doc comment:

```rust
fn main() -> Result<(), wdk_build::ConfigError> {
    wdk_build::configure_wdk_binary_build()
}
```

This parses `[package.metadata.wdk.driver-model]` out of the build tree (`Config::from_env_auto` → `find_top_level_cargo_manifest`, which walks up from `OUT_DIR` to the first directory containing `Cargo.lock`), generates bindings for that configuration, and emits the linker directives: for UMDF 2.x it links `OneCoreUAP`, plus `WdfDriverStubUm` and `ntdll` when major ≥ 2 (`crates/wdk-build/src/lib.rs` L1140-1152), and builds the import name `WdfFunctions_02031` for UMDF 2.31 (`compute_wdffunctions_symbol_name`, L1181-1195).

**`Makefile.toml`**:

```toml
extend = [
  { path = "../../crates/wdk-build/rust-driver-makefile.toml" },
  { path = "../../crates/wdk-build/rust-driver-sample-makefile.toml" },
]
```

The second file only adds the `infverif` sample-exemption task for WDK builds ≥ 25798. A *downstream* driver (VirtualSerial) instead uses the README form that symlinks the makefile into `target/` and loads `wdk-build` from crates.io (`README.md` L143-158):

```toml
extend = "target/rust-driver-makefile.toml"

[config]
load_script = '''
#!@rust
//! ```cargo
//! [dependencies]
//! wdk-build = "0.6.0"
//! ```
#![allow(unused_doc_comments)]

wdk_build::cargo_make::load_rust_driver_makefile()?
'''
```

### 2.3 `.inx` → INF → package: the exact pipeline

`cargo make` == `cargo make default` == the `package-driver-flow` task (`rust-driver-makefile.toml` L542: `[tasks.default] alias = "package-driver-flow"`). The flow is a dependency graph of `cargo-make` tasks; each step is a real tool invocation:

| Step | Task (line in `rust-driver-makefile.toml`) | What it runs | UMDF-specific behaviour |
|---|---|---|---|
| 1 | `build` (inherited from cargo-make) | `cargo build` with forwarded args | outputs `<crate>.dll` in the target profile dir |
| 2 | `copy-inx-to-output` (L181) | file copy | `<crate>.inx` → `<out>/<crate>.inf`; **the `.inx` filename must equal the Cargo package name** |
| 3 | `stampinf` (L281) | `stampinf -f <crate>.inf -d * -a <arch> -c <crate>.cat -v * -u 2.31.0` | `-u <major>.<minor>.0` is emitted only for UMDF (env mapping `"UMDF" = "-u …"`); converts `$UMDFVERSION$` in the INF |
| 4 | `generate-driver-binary-file` (L225) | **skipped for UMDF** — condition script returns `Err("Non-Kernel Mode Driver detected")` for anything that is not `WDM`/`KMDF` | the DLL keeps its `.dll` name; no `.sys` copy |
| 5 | `copy-driver-binary-to-package` (L312) | copies `<crate>.dll` | extension mapping `"UMDF" = "dll"` |
| 6 | `copy-pdb-to-package` (L337) | copies `.pdb` | |
| 7 | `copy-inf-to-package` (L360) | copies stamped `.inf` | |
| 8 | `infverif` (L300) | `infverif /v /u <crate>.inf` | `/u` for UMDF (vs `/w`), i.e. user-mode INF validation |
| 9 | `generate-certificate` / `copy-certificate-to-package` (L394/L429) | `makecert -r -pe -a SHA256 -eku 1.3.6.1.5.5.7.3.3 -ss WDRTestCertStore -n CN=WDRLocalTestCert <out>\WDRLocalTestCert.cer` | skipped if `certmgr` finds the cert already in `WDRTestCertStore` |
| 10 | `sign-driver-binary` (L467) → `signtool-sign` (L449) | `signtool sign /v /s WDRTestCertStore /n WDRLocalTestCert /t http://timestamp.digicert.com /fd SHA256 <pkg>\<crate>.dll` | |
| 11 | `inf2cat` (L383) | `inf2cat /driver:<out>\<crate>_package /os:10_x64 /uselocaltime` | `10_x64` for x86_64, `Server10_arm64` for ARM64 |
| 12 | `sign-cat` (L473) | same `signtool sign` on `<crate>.cat` | |
| 13 | `verify-signature-*` (L485/L491) | `signtool verify /v /pa <file>` | only when `WDK_BUILD_ENABLE_SIGTOOL_VERIFY=true` |

The package folder therefore ends up containing: `<crate>.dll`, `<crate>.inf`, `<crate>.pdb`, `<crate>.cat`, `WDRLocalTestCert.cer`.

### 2.4 Where artifacts land (README is wrong here)

Actual code: `WDK_BUILD_OUTPUT_DIRECTORY` = `<crate-target-dir>[/<triple>]/<debug|profile>` (`cargo_make.rs` L1161-1186), and the package folder is `<that>/<crate>_package` (`copy_to_driver_package_folder`, L779-798). Concretely:

```
<repo>\target\x86_64-pc-windows-msvc\debug\sample-umdf-driver_package\
<repo>\target\release\sample-umdf-driver_package\
```

`README.md` L175 says `target/<Cargo profile>/package` and the sample README says `...\debug\package`; both are **stale** — neither matches `target/<triple|profile>/<crate>_package`. `crates/cargo-wdk/README.md` states it correctly for `cargo wdk build`: `target\<profile>\<project-name>_package`.

### 2.5 Exact commands

All three forms are exercised by CI (`.github/workflows/build.yaml` L90-122):

```powershell
# A. build just the UMDF sample (from the clone)
git clone https://github.com/microsoft/windows-drivers-rs.git
cd windows-drivers-rs\examples\sample-umdf-driver
cargo make                       # == cargo make default == package-driver-flow
cargo make default --release
cargo make default --target x86_64-pc-windows-msvc --release

# B. build all three examples through the emulated workspace
cd windows-drivers-rs\examples
cargo make package-driver-flow --profile dev --target x86_64-pc-windows-msvc

# C. the preview front-end (same output, no cargo-make)
cargo install --path crates\cargo-wdk
cd windows-drivers-rs\examples
cargo wdk build --sample --target-arch amd64
```

Notes that bite:
* Arguments must come **after** an explicit task name (`README.md` L193: "omitting the name for the `default` task is not supported").
* `cargo make help` lists the forwardable Cargo args.
* `cargo wdk build` requires `--sample` for sample drivers; mixed sample/non-sample workspaces are unsupported (`crates/cargo-wdk/README.md`).

### 2.6 Scaffolding a new UMDF crate (`cargo wdk new --umdf`, 0.2.0)

Generates `Cargo.toml`, `build.rs`, `.cargo/config.toml`, `src/lib.rs`, `<name>.inx` (`crates/cargo-wdk/templates/umdf/*`):

```toml
[package.metadata.wdk.driver-model]
driver-type = "UMDF"
umdf-version-major = 2
target-umdf-version-minor = 33          # template pins 2.33, the sample pins 2.31

[lib]
crate-type = ["cdylib"]

[build-dependencies]
wdk-build = "0.6.0"

[dependencies]
wdk = "0.5.0"
wdk-panic = "0.5.0"
wdk-sys = "0.5.2"
```

**This proves UMDF works from crates.io releases**, contradicting `README.md` L18 ("the crates available on crates.io only support KMDF v1.33"). The mechanism is metadata-driven and version-agnostic: `wdk-sys`'s `build.rs` locates the consuming workspace root and reads *its* `[package.metadata.wdk.driver-model]`. Treat the README sentence as stale, but confirm in the smoke test.

The scaffolded `lib.rs` is only a `DriverEntry` returning `0` with `wdk_panic::install_panic_hook()` — no device, no queue. The hand-rolled README recipe (`README.md` L68-74) contains a **bug**: it pairs `umdf-version-major = 1` with `target-umdf-version-minor = 33`, which resolves to the non-existent `<KitsRoot10>\Include\<ver>\wdf\umdf\1.33`. Use `2` + `31`/`33` like the sample, template and `tests/config-umdf`.

### 2.7 Tests, logging/tracing, signing in the Rust workflow

**Tests.** `cargo test` compiles the crate as a normal host test binary; there is no WUDFHost/VM harness and no WDF mock. The `wdk-sys` `test-stubs` feature supplies the symbols a driver normally gets from the framework (`DriverEntry`, `DRIVER_OBJECT`, `NTSTATUS`, `PCUNICODE_STRING`) with linking suppressed ("Any library dependency that depends on `wdk-sys` requires these stubs to provide symbols to successfully compile and run tests", `crates/wdk-sys/src/test_stubs.rs` L1-36). The sample shows the contract: `#[cfg_attr(not(test), unsafe(export_name = "DriverEntry"))]` so the stub's entry point does not collide, plus a placeholder test that calls `evt_driver_unload(null_mut())`. Consequences for the plan:

* Unit-testable in Rust: pure logic (framing, ring buffer, IOCTL validation, state machines) — the bulk of VirtualSerial's risk.
* Not unit-testable without mocks: anything that calls a WDF function, because `WdfDriverGlobals`/the function table do not exist off-target. `test_stubs.rs` warns that if `test-stubs` is enabled the linker may legitimately complain about missing `WdfDriverGlobals`, and that fat LTO in the dev profile can pull in ungated WDF wrappers.
* Integration testing stays where it is today: install the package on a DUT and drive IOCTLs from a user-mode app.

**Logging / tracing.** `wdk::println!` is the only logging facility upstream. For UMDF it is compiled to `OutputDebugStringA` (`crates/wdk/src/print.rs` L20-30): "The output is routed to the debugger via `wdk_sys::windows::OutputDebugStringA`. If there is no debugger attached to WUDFHost ... the output will be routed to the system debugger". Capture per the sample README: DebugView with **Capture Global Win32** + Capture Events, or WinDbg attached to WUDFHost. There is **no ETW/WPP/TraceLogging provider support** — no `WPP_CLEANUP` equivalent, no `.tmh`/`WPP_CONTROL_GUIDS` generation. VirtualSerial's current `Trace(...)` macro wraps `DbgPrintEx` with `DPFLTR_IHVDRIVER_ID` (`ComPort/internal.h` L40-70), a kernel-mode API that does not exist in a UMDF binding; the conversion must replace it with `wdk::println!` (or a real ETW provider via `windows` crate calls) and accept that filtering moves from `TraceLevel`/`DPFLTR_*` masks to compile-time/level selection in the driver.

**Signing.** Two supported modes, both test-oriented:

* default: self-signed `CN=WDRLocalTestCert` created with `makecert` into store `WDRTestCertStore`, then `signtool sign /fd SHA256 /t http://timestamp.digicert.com` on DLL and CAT; the `.cer` is copied into the package for installation on the DUT.
* `cargo wdk build --sign-mode off` (skip signing) or `--signtool-args "…"` for your own cert; `--signtool-args` suppresses the auto-generated test cert. `--verify-signature` additionally runs `signtool verify /pa` and requires the cert in `Trusted Root Certification Authorities` (never done automatically — `crates/cargo-wdk/README.md`, `README.md` L217-225).

Nothing upstream covers production signing (attestation/WHQL/EV). That remains an out-of-band step and a deployment risk, not a build feature.

---

## 3. API mapping table

### 3.1 How a WDF call works from Rust

`wdk-sys` generates bindings for the configured WDF version and exports the function table as a symbol named `WdfFunctions_<MM><mm>` (UMDF 2.31 → `WdfFunctions_02031`; for UMDF 2.33 the unit test asserts `WdfFunctions_02033` — `crates/wdk-build/src/lib.rs` L1181-1195, L2155-2157). Calls go through the macro, which indexes that table and calls the C prototype:

```rust
unsafe {
    call_unsafe_wdf_function_binding!(
        WdfDriverCreate,
        driver, registry_path, WDF_NO_OBJECT_ATTRIBUTES,
        &mut driver_config, driver_handle_output,
    );
}
```

Rules that show up in every example:

* every struct needs its `Size` field set, typically via a `const ... : ULONG = size_of::<T>()` with a compile-time truncation assert (`example lib.rs` L60-81; upstream issue #242 tracks a proper `WDF_STRUCTURE_SIZE` macro);
* `WDF_NO_OBJECT_ATTRIBUTES` / `WDF_NO_HANDLE` constants are used verbatim;
* enums surface with a leading underscore: `_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchSequential`, `_WDF_TRI_STATE::WdfUseDefault`, `_WDF_EXECUTION_LEVEL::…`;
* `bindgen` preserves C field names, so a WDF struct literal in Rust looks like the C struct minus the `_INIT` macros (which do not exist as Rust macros — the fields are `..T::default()`-filled instead);
* object context types are **not** provided by `wdk`/`wdk-sys`. The samples repo hand-rolls `wdf_declare_context_type!` / `wdf_get_context_type_info!` macros around `WDF_OBJECT_CONTEXT_TYPE_INFO` + `WdfObjectGetTypedContextWorker` (`wrd-samples` `DriverSync/src/wdf_object_context.rs`). VirtualSerial will need its own copy (or a shared crate) for `DEVICE_CONTEXT`, `QUEUE_CONTEXT`, `REQUEST_CONTEXT`.

### 3.2 Mapping table

Safe = provided as a `wdk` wrapper. Everything marked "raw" must be written by hand with `unsafe` + `// SAFETY:` comments (upstream's lints forbid undocumented unsafe blocks; VirtualSerial's Rust crate should adopt the same rule).

| WDF concept | C API | Rust item | Safe? | Sketch / notes |
|---|---|---|---|---|
| Driver entry | `DriverEntry` | `#[unsafe(export_name = "DriverEntry")] pub unsafe extern "system" fn driver_entry(driver: PDRIVER_OBJECT, registry_path: PCUNICODE_STRING) -> NTSTATUS` | n/a | Sample L43-48. `extern "system"`, must `wdk_panic::install_panic_hook()` first |
| Driver object creation | `WdfDriverCreate` | `wdk_sys::call_unsafe_wdf_function_binding!(WdfDriverCreate, …)` + `WDF_DRIVER_CONFIG` | raw | Sample L60-102; `EvtDriverDeviceAdd`/`EvtDriverUnload` set as `Some(fn)` |
| Driver cleanup | `EvtCleanupCallback` | `WDF_OBJECT_ATTRIBUTES { EvtCleanupCallback: Some(evt_driver_context_cleanup), .. }` | raw | Replaces `EvtDriverContextCleanup` in `driver.cpp` |
| Device add | `EvtDriverDeviceAdd` / `WdfDeviceCreate` | `extern "C" fn evt_driver_device_add(driver: WDFDRIVER, device_init: *mut WDFDEVICE_INIT) -> NTSTATUS`; `WdfDeviceCreate(&mut device_init, WDF_NO_OBJECT_ATTRIBUTES, &mut device)` | raw | Sample L150-175 |
| Device init tweaks | `WdfDeviceInitSetRequestAttributes`, `WdfDeviceInitSetIoType`, `WdfDeviceInitAssignName` | `call_unsafe_wdf_function_binding!(WdfDeviceInitSetRequestAttributes, device_init, &mut attributes)` | raw | `*mut WDFDEVICE_INIT` is passed by pointer-to-pointer (`&mut device_init`) because WDF consumes it |
| Queue creation | `WdfIoQueueCreate` + `WDF_IO_QUEUE_CONFIG` | `WDF_IO_QUEUE_CONFIG { Size, PowerManaged: _WDF_TRI_STATE::WdfUseDefault, DefaultQueue: u8, DispatchType: _WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchSequential, EvtIoRead/EvtIoWrite/EvtIoDeviceControl: Some(fn), ..Default::default() }` then `call_unsafe_wdf_function_binding!(WdfIoQueueCreate, device, &raw mut cfg, &raw mut attrs, &raw mut queue)` | raw | Real, compiling example: `wrd-samples` `general/echo/kmdf/driver/DriverSync/src/queue.rs` L143-186. For VirtualSerial's manual queue set `DispatchType: _WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchManual` and call `WdfIoQueueRetrieveNextRequest` later |
| Request dispatch (IOCTL) | `EvtIoDeviceControl` | `extern "C" fn evt_io_device_control(queue: WDFQUEUE, request: WDFREQUEST, out_len: usize, in_len: usize, ioctl: ULONG)`; `WdfRequestGetParameters` → `WDF_REQUEST_PARAMETERS.Parameters.DeviceIoControl.IoControlCode` | raw | VirtualSerial currently switches on `IoControlCode` in `queue.cpp`; mapping is 1:1 |
| Buffer access (memory) | `WdfRequestRetrieveInputMemory` / `WdfRequestRetrieveOutputMemory` + `WdfMemoryGetBuffer` | `let mut mem: WDFMEMORY = WDF_NO_HANDLE; WdfRequestRetrieveInputMemory(request, &raw mut mem)` then `WdfMemoryGetBuffer(mem, &raw mut len)` | raw | What VirtualSerial uses today (`queue.cpp`); keeps large IOCTL buffers out of the stack |
| Buffer access (buffer) | `WdfRequestRetrieveInputBuffer` / `WdfRequestRetrieveOutputBuffer` | same shape, returns `*mut c_void` + length | raw | `queue.cpp` L679 uses `WdfRequestRetrieveOutputBuffer` for the small out-buffer path; the input side is memory-based |
| Request completion | `WdfRequestComplete`, `…WithInformation`, `WdfRequestSetInformation` | `call_unsafe_wdf_function_binding!(WdfRequestComplete, request, status)`; `…(WdfRequestCompleteWithInformation, request, status, bytes)` | raw | Always exactly one completion path; Rust has no Drop guard for this — a `Request` RAII wrapper is worth building |
| Request forwarding / manual queue | `WdfRequestForwardToIoQueue`, `WdfIoQueueDispatchManual`, `WdfIoQueueReadyNotify`, `WdfIoQueueRetrieveNextRequest` | same names via the macro | raw | Core of VirtualSerial's read/write flow; highest-risk area to get ownership right |
| Cancellation | `WdfRequestMarkCancelableEx`, `WdfRequestUnmarkCancelable`, `EvtRequestCancel` | macro calls + `extern "C" fn` callback | raw | Pair with a cancel-safe state machine (see `echo` sample's ownership-count pattern) |
| Timers | `WdfTimerCreate` / `WdfTimerStart` / `WdfTimerStop` | `wdk::wdf::Timer::create(&mut WDF_TIMER_CONFIG, &mut WDF_OBJECT_ATTRIBUTES)` → `timer.start(due_time: i64)`, `timer.stop(wait: bool)`; `WdfTimerGetParentObject` for the owning object | **yes** (creation/start/stop only) | `crates/wdk/src/wdf/timer.rs` L15-90 |
| Spin locks | `WdfSpinLockCreate` / Acquire / Release | `wdk::wdf::SpinLock::create(&mut attributes)`, `.acquire()`, `.release()` | **yes** | `crates/wdk/src/wdf/spinlock.rs` |
| Object context | `WDF_OBJECT_CONTEXT_TYPE_INFO`, `WdfObjectAllocateContext`, `WdfObjectGetTypedContextWorker` | `WDF_OBJECT_CONTEXT_TYPE_INFO { Size, ContextName, ContextSize, UniqueType, EvtDriverGetUniqueContextType: None }` + `WdfObjectGetTypedContextWorker(handle, unique_type).cast::<T>()` | raw + macro | Not shipped by upstream; copy `wdf_object_context.rs` from the samples repo |
| Registry | `WdfDeviceOpenRegistryKey`, `WdfDeviceOpenDevicemapKey`, `WdfRegistryQueryUnicodeString`, `WdfRegistryAssignUnicodeString`, `WdfRegistryRemoveValue`, `WdfRegistryClose` | all via the macro with `WDFKEY`/`WDFSTRING` handles | raw | VirtualSerial reads `Hardware\DeviceMap\...` and per-instance values; each call needs an explicit `WdfRegistryClose` |
| Strings | `UNICODE_STRING`, `WdfStringCreate`, `WdfStringGetUnicodeString` | `wdk_sys::{UNICODE_STRING, WCHAR, PCUNICODE_STRING}`; conversion is hand-written (`String::from_utf16_lossy(slice::from_raw_parts(u.Buffer, u.Length/2))`) | raw, manual | Sample L104-139 is the canonical (verbose, unsafe) conversion; **no helper exists** — a `unicode_string` module is on the critical path |
| Tracing | `OutputDebugStringA` (UMDF), `DbgPrint`/`DbgPrintEx` (kernel only) | `wdk::println!` / `print!` | **yes** | No ETW/WPP provider support; see §2.7 |
| Device interface | `WdfDeviceCreateDeviceInterface` | macro + `GUID` literal (`GUID { Data1: …, Data4: […] }`) | raw | Needed for the DOS/COM port interface |
| Symbolic link | `WdfDeviceCreateSymbolicLink` | macro + `UNICODE_STRING` | raw | Used by `device.cpp` |
| Device property query | `WdfDeviceAllocAndQueryProperty` | macro + `WDF_DEVICE_PROPERTY_DATA` + `WDFMEMORY` | raw | |
| Panic handling | — | `wdk_panic::install_panic_hook()` | **yes** | Sample calls it first thing in `DriverEntry` |
| Dev-time assertion | `NT_ASSERT` | `wdk::dbg_break()` or `assert!` (std available in UMDF) | **yes** | |

### 3.3 Skipped/absent APIs worth knowing

* `paged_code!()` — KMDF/WDM only; `PAGED_CODE()` in `driver.cpp`/`device.cpp` has no UMDF equivalent and is simply dropped.
* `ExAllocatePool2`/`ExFreePool` — kernel only. UMDF Rust uses `std` collections/`Vec`/`String` (the sample does), or `WdfMemoryCreate` for framework-owned buffers.
* `WdfDriverWdmGetDriverObject` — present in `driver.cpp` only inside a commented-out `WPP_CLEANUP`; no Rust equivalent needed.
* `WMI`, `DMA`, `interrupts` — bindings exist (`wdk-sys` features `usb`, `storage`, `hid`, `gpio`, `spb`, `parallel-ports`), but nothing safe; not relevant to VirtualSerial.

---

## 4. Limitations & risks

Ordered by how much they threaten the conversion. "Evidence" is the link/quotation that establishes the fact; "Mitigation" is what `PLAN.md` should say.

| # | Risk | Evidence | Mitigation / decision needed |
|---|---|---|---|
| **R1** | Project self-describes as **not production-ready** | `README.md` L14: "This project is still in early stages of development and is not yet recommended for production use." | Accept: this is an evaluation/experiment branch (`feature-rust`), C++ driver remains the shipping artifact until parity is proven |
| **R2** | The "safe" API surface is tiny — no safe queue/request/registry/string/device wrappers | `crates/wdk/src/` contains exactly `print.rs`, `fmt.rs`, `wdf/{spinlock,timer}.rs`, plus `nt_success`/`paged_code`/`dbg_break`. VirtualSerial calls **34 distinct `Wdf*` functions** (plus 3 `WDF_*` enum constants): `WdfIoQueueCreate`, `WdfRequestRetrieveInput/OutputMemory`, `WdfRequestForwardToIoQueue`, `WdfRegistryQueryUnicodeString`, `WdfDeviceOpenDevicemapKey`, … — **none** have safe wrappers | Budget for a thin internal `wdf-umdf` helper crate (contexts, UNICODE_STRING, RAII request/queue, registry key guard) as milestone 0 — otherwise the conversion is thousands of lines of hand-written `unsafe` |
| **R3** | **No worked UMDF example with a queue or IOCTL** exists upstream. The `sample-umdf-driver` only does `DriverEntry` + `EvtDriverDeviceAdd`; the official samples repo is KMDF-only (`general/echo/kmdf`, `tools/dv/kmdf`) | `examples/sample-umdf-driver/src/lib.rs` (no `WdfIoQueueCreate` anywhere); `wrd-samples` tree | First spike must prove `WdfIoQueueCreate` + IOCTL + buffer retrieval under UMDF 2.x specifically (the queue example I cite is KMDF source — same structs, different link/INF/`DbgPrint` semantics) |
| **R4** | README claim "crates.io only support KMDF v1.33" is stale and would mislead a reader into vendoring the repo | `README.md` L18 vs. metadata-driven `Config::from_env_auto`/`find_top_level_cargo_manifest` (`crates/wdk-build/src/lib.rs` L413-460, L1472-1483) and the `cargo wdk new --umdf` template pinning `wdk 0.5.0`/`wdk-build 0.6.0` from crates.io with UMDF 2.33 | **Settled by the smoke test: a UMDF 2.31 driver depending only on published `wdk 0.5.0`/`wdk-sys 0.5.2`/`wdk-build 0.6.0` builds** (`02a-smoke-test.md` §6) — VirtualSerial can depend on published versions; no vendoring needed |
| **R5** | One WDK configuration per build graph: examples/tests are excluded from the root workspace, and conflicting `metadata.wdk` values are a hard error | `Cargo.toml` `[workspace] exclude = [...]`; `Config::from_env_auto` errors on "multiple conflicting WDK configurations" | The Rust driver must be its own workspace root (or excluded member), not a member of a workspace that also builds KMDF/WDM crates |
| **R6** | Static CRT is mandatory and untouched by the sample | `ConfigError::StaticCrtNotEnabled` (`crates/wdk-build/src/lib.rs` L1216-1222); `.cargo/config.toml` sets `+crt-static` | Fine for a self-contained driver; **but** VirtualSerial links Winsock (`network.cpp`, `ws2tcpip.h`). Adding `#[link(name = "ws2_32")]` under `+crt-static` in a UMDF DLL is **unvalidated here** — explicit spike item, with fallback = keep networking in a helper service or user-mode companion |
| **R7** | README's UMDF metadata snippet is wrong (`umdf-version-major = 1` + `minor = 33`) | `README.md` L68-74 vs. `examples/sample-umdf-driver/Cargo.toml` L13-16, `crates/cargo-wdk/templates/umdf/Cargo.toml.tmp`, `tests/config-umdf/Cargo.toml` | Use `2` + a minor version that exists under `<WDKContentRoot>\Include\wdf\umdf\`. 2.31 (sample) and 2.33 (template/CI) are known-good; WDK 28000 also ships 2.35 |
| **R8** | Open upstream defects that touch UMDF | #331 `cargo clippy` failure when a crate-level UMDF config is uncommented in the root manifest; #333 UMDF `DbgPrint` auto-linkage blocks mocking the print path; #355 missing `hidport.h` for UMDF builds; #242 no `WDF_STRUCTURE_SIZE` macro; #276 no `cfg` on WDF version ranges | Pin the toolchain; keep UMDF metadata in the *driver* manifest (not the root workspace manifest) to dodge #331; hand-roll size constants (#242) |
| **R9** | Two parallel front-ends during a migration | `cargo-make` is "recommended" today; `cargo-wdk` is a preview that "will replace" it (`README.md` L181); CI runs both (`build.yaml` L98-122) | Pick **one** in the plan and state it. Smoke-test evidence (`02a-smoke-test.md` §5, §7): on this host `cargo wdk build` works cleanly while `cargo make` needs a `rust-script` path-length patch, and on WDK 28000 `cargo make` silently skips `infverif` — **recommend `cargo wdk`** as primary, `cargo make` as fallback |
| **R10** | Signing: test cert only; `makecert` is legacy; timestamping needs network to `timestamp.digicert.com` | `rust-driver-makefile.toml` L394-465; `crates/cargo-wdk/src/actions/build/package_task.rs` L474-489 (`makecert`), L39 (`DEFAULT_TIMESTAMP_URL`); `README.md` L217-225 (verify needs the cert in *Trusted Root*) | Offline/air-gapped builds must pass a local TSA or drop `/t`; production signing stays out-of-band; the DUT needs the test cert installed or test-signing enabled |
| **R11** | ~~Toolchain is absent on this machine~~ **RESOLVED by the smoke test** — see [`02a-smoke-test.md`](02a-smoke-test.md) | Appendix A (pre-run audit) vs. 02a §1 (post-install versions) | Installed without admin: rustup self-updated to 1.29.4, `stable-x86_64-pc-windows-msvc` (rustc 1.100.1) made default, LLVM 17.0.6 extracted to a user dir, cargo-make 0.37.24 + cargo-wdk 0.2.0 compiled, WDK/SDK 10.0.28000.3231 unzipped from NuGet and wired via `WDKContentRoot`/`WDKBinRoot`/`WDKToolRoot`/`WindowsSdkBinPath` |
| **R12** | No test harness at WDF level; anyone expecting `cargo test` to exercise a queue will be misled | `crates/wdk-sys/src/test_stubs.rs` L1-36; the sample's only test calls the unload callback | Plan tests as: pure-Rust unit tests + DUT integration (existing IOCTL scripts), not framework-level mocks |
| **R13** | Diagnostics/tracing regress vs. current driver | Current `Trace()` uses `DbgPrintEx` + `DPFLTR_*` masks (`ComPort/internal.h` L40-70), kernel-only; replacement is `OutputDebugStringA` with no filtering and no ETW | Accept for the experiment; if production tracing matters, build an ETW provider via the `windows` crate (adds risk) |
| **R14** | Documentation gaps upstream | No `docs/` dir; `rust-driver-makefile.toml` full of `FIXME: this should be a parameter` (cert store/name); README output paths stale (§2.4) | Treat source as the spec (as this doc does); re-check paths in the smoke test |

---

## 5. References

All URLs pinned to the commit read (`f8d9020…` for windows-drivers-rs, `0badf91…` for the samples repo) so line numbers stay valid.

### 5.1 `microsoft/windows-drivers-rs` @ `f8d9020bcd2b3be5581b6f42b29481f6e294a5a0`

| What it establishes | Permalink |
|---|---|
| Crates + tested configs (NI eWDK, KMDF 1.33, UMDF 2.33); "not recommended for production"; crates.io/KMDF-only claim; examples excluded from workspace | `https://github.com/microsoft/windows-drivers-rs/blob/f8d9020bcd2b3be5581b6f42b29481f6e294a5a0/README.md#L1-L26` |
| Build requirements: LLVM 17.0.6 via winget, `cargo install --locked cargo-make --no-default-features --features tls-native`, eWDK dev prompt | `…/README.md#L28-L40` |
| UMDF metadata snippet (buggy), `cdylib`, `build.rs`, `Makefile.toml` template, `.inx` naming, `+crt-static`, `cargo make` | `…/README.md#L66-L177` |
| `cargo-wdk` preview callout; argument forwarding; `signtool verify` guidance | `…/README.md#L179-L225` |
| Repo conventions: edition 2024, MSRV 1.91.0, eWDK prompt + LLVM 17, single WDK config per graph | `…/AGENTS.md#L1-L90` |
| Workspace: members/excludes, `rust-version = "1.91.0"`, crate versions, resolver 3 | `…/Cargo.toml#L1-L40` |
| `.cargo/config.toml` forces `+crt-static` | `…/.cargo/config.toml` |
| CI matrix: WDK 10.0.22621 / 10.0.26100 / 10.0.28000, LLVM 17.0.6, stable/beta/nightly, x86_64 + aarch64, build/package/`cargo wdk` commands | `…/.github/workflows/build.yaml#L21-L123` |
| WDK NuGet vs winget install, `WDKContentRoot`/`WDKBinRoot`/`WDKToolRoot` layout | `…/.github/actions/install-wdk/action.yaml` |
| `cargo-make` min 0.37.16, `rust-script` 0.30.0, full packaging task graph (`copy-inx-to-output` → `stampinf` → `infverif` → `inf2cat` → `makecert` → `signtool`), UMDF `/u` + `-u` + `dll` mappings | `…/crates/wdk-build/rust-driver-makefile.toml` (tasks at L117, L181, L225, L281, L300, L312, L383, L394, L449, L467, L497, L511, L542) |
| Sample-exemption `infverif` task for WDK ≥ 25798 | `…/crates/wdk-build/rust-driver-sample-makefile.toml` |
| `Config`/`UmdfConfig` (default 2.33), UMDF include/library/define wiring, `WdfFunctions_<MM><mm>` naming, UMDF link libs, static-CRT gate, x86/aarch64-only | `…/crates/wdk-build/src/lib.rs` (L88-L154, L391-L460, L586-L591, L653-L660, L732-L760, L1140-L1152, L1181-L1195, L1216-L1222, L1407-L1415, L1472-L1483) |
| `setup_path` PATH prepending, output-directory computation, package folder naming | `…/crates/wdk-build/src/cargo_make.rs` (L541-L597, L748-L798, L1161-L1186) |
| `WDKContentRoot` detection chain (env → MicrosoftKitRoot → KitsRoot10 → Wow6432Node) | `…/crates/wdk-build/src/utils.rs#L32-L97` |
| `wdk-sys` is `no_std`, `ntddk` vs `windows` vs `wdf` modules, `test-stubs`/`suppress-wdk-linking` features | `…/crates/wdk-sys/src/lib.rs#L1-L95`, `…/crates/wdk-sys/Cargo.toml` |
| `test-stubs` purpose and limits | `…/crates/wdk-sys/src/test_stubs.rs#L1-L36` |
| The **entire** safe `wdk` surface (`print`/`fmt`/`wdf::{Timer,SpinLock}`/`nt_success`/`paged_code`/`dbg_break`) | `…/crates/wdk/src/lib.rs`, `…/crates/wdk/src/print.rs`, `…/crates/wdk/src/wdf/mod.rs`, `…/crates/wdk/src/wdf/timer.rs`, `…/crates/wdk/src/wdf/spinlock.rs` |
| UMDF `println!` → `OutputDebugStringA` semantics | `…/crates/wdk/src/print.rs#L15-L50` |
| Sample crate: metadata (UMDF 2.31), `cdylib`, `test-stubs` dev-dep, `lto` | `…/examples/sample-umdf-driver/Cargo.toml#L13-L47` |
| Sample `build.rs` | `…/examples/sample-umdf-driver/build.rs` |
| Sample `Makefile.toml` (extends both wdk-build makefiles) | `…/examples/sample-umdf-driver/Makefile.toml` |
| Sample `DriverEntry`/`EvtDriverDeviceAdd`/`EvtDriverUnload`, `WdfDriverCreate`, UNICODE_STRING conversion | `…/examples/sample-umdf-driver/src/lib.rs#L39-L193` |
| Sample INF template (`UmdfService`, `UmdfServiceOrder`, `$UMDFVERSION$`, WUDFRd, `root\SAMPLE_UMDF_HW_ID`) | `…/examples/sample-umdf-driver/sample_umdf_driver.inx` |
| Sample install/test procedure (pnputil, devgen, DebugView "Capture Global Win32") | `…/examples/sample-umdf-driver/README.md` |
| `cargo wdk new`/`build` CLI, `--sign-mode`, `--signtool-args`, `--verify-signature`, output path `target\<profile>\<name>_package` | `…/crates/cargo-wdk/README.md` |
| UMDF scaffold template (UMDF 2.33, crates.io dep versions, INF template) | `…/crates/cargo-wdk/templates/umdf/Cargo.toml.tmp`, `…/crates/cargo-wdk/templates/umdf/lib.rs.tmp`, `…/crates/cargo-wdk/templates/umdf/driver_name.inx.tmp`, `…/crates/cargo-wdk/templates/config.toml.tmp` |
| Test-cert creation + signtool flow in `cargo wdk` | `…/crates/cargo-wdk/src/actions/build/package_task.rs#L420-L500` |
| Reference UMDF/WDM config-only packages | `…/tests/config-umdf/Cargo.toml` |

### 5.2 `microsoft/Windows-rust-driver-samples` @ `0badf9127c172ad00bb674bef9786942b3eddf0f`

| What it establishes | Permalink |
|---|---|
| Real, compiling WDF usage: `WDF_IO_QUEUE_CONFIG` fields, `WdfIoQueueCreate`, `WdfRequestRetrieveInput/OutputMemory`, cancel-safe ownership counting | `https://github.com/microsoft/Windows-rust-driver-samples/blob/0badf9127c172ad00bb674bef9786942b3eddf0f/general/echo/kmdf/driver/DriverSync/src/queue.rs#L143-L330` |
| Object-context macros (`wdf_declare_context_type!`, `WdfObjectGetTypedContextWorker`) that upstream does **not** ship | `…/general/echo/kmdf/driver/DriverSync/src/wdf_object_context.rs` |
| Context declarations + `WDF_*_SIZE` constants pattern | `…/general/echo/kmdf/driver/DriverSync/src/lib.rs#L1-L120` |
| Repository is KMDF-only (no UMDF sample) | `…/general/`, `…/tools/` |

### 5.3 Microsoft documentation

| Topic | Link |
|---|---|
| WDK/VS pairing: WDK 28000.3231 + VS 2026 (or WDK 26100.6584 with VS 2022); SDK and WDK build numbers must match; ARM64 support from 10.0.26100.1 | https://learn.microsoft.com/en-us/windows-hardware/drivers/download-the-wdk |
| eWDK: ISO + `LaunchBuildEnv.cmd`, no installation | https://learn.microsoft.com/en-us/windows-hardware/drivers/develop/using-the-enterprise-wdk |
| WDF API reference (the semantics behind every raw binding) | https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/_wdf/ |

### 5.4 Issue tracker (UMDF-relevant, state as of 2026-12-22)

| # | State | Title | Link |
|---|---|---|---|
| 331 | open | `cargo clippy` failure for crate-level UMDF config | https://github.com/microsoft/windows-drivers-rs/issues/331 |
| 333 | open | Prevent auto-linkage of UMDF DbgPrint | https://github.com/microsoft/windows-drivers-rs/issues/333 |
| 355 | open | HID `hidport.h` headers missing for UMDF build | https://github.com/microsoft/windows-drivers-rs/issues/355 |
| 242 | open | `WDF_STRUCTURE_SIZE` macro (hand-written size constants) | https://github.com/microsoft/windows-drivers-rs/issues/242 |
| 276 | open | Conditional compilation on WDF version ranges | https://github.com/microsoft/windows-drivers-rs/issues/276 |
| 646 | closed | UMDF panic registration in the `cargo-wdk` UMDF template | https://github.com/microsoft/windows-drivers-rs/issues/646 |

### 5.5 VirtualSerial sources read (`1ae1077`)

`ComPort/driver.cpp`, `ComPort/device.cpp`, `ComPort/queue.cpp`, `ComPort/internal.h` (`Trace`/`DbgPrintEx`, `CTX_GLOBAL_DATA`), `inc/Logger.h`, `ComPort/htsvsp.inx`, `ComPort/*.vcxproj`. API census (reproduce with `grep -rhoE '\bWdf[A-Za-z]+' ComPort/*.cpp ComPort/*.h inc/*.h | sort -u | wc -l` → 37): **34 distinct `Wdf*` functions + 3 `WDF_*` enum constants** (`WdfIoQueueDispatchManual`, `WdfIoQueueDispatchParallel`, `WdfSynchronizationScopeDevice`). Counts of individual names in that grep are occurrences, not call sites — several appear only inside `DbgPrintEx` error-message strings. Concrete call sites checked in `queue.cpp`: `WdfRequestRetrieveOutputMemory` (L183), `WdfRequestRetrieveInputMemory` (L213, L629), `WdfRequestRetrieveOutputBuffer` (L679). One function, `WdfDriverWdmGetDriverObject`, appears only inside a commented-out `WPP_CLEANUP` block.

---

## Appendix A — Local preconditions observed on tryst (2026-12-22)

Recorded **before** the smoke test ran (it was a precondition audit for card `t_bb06f4d3`), because two of these facts are traps. The post-install state is in [`02a-smoke-test.md`](02a-smoke-test.md) §1 — this table is kept as the "before" snapshot.

| Check | Observed | Consequence |
|---|---|---|
| `rustc --version` | `1.41.0 (5e1a79984 2020-01-27)` | far below MSRV **1.91.0**; edition 2024 unusable |
| `rustup toolchain list` | `stable-i686-pc-windows-msvc (default)` only | **32-bit default host**; `detect_cpu_architecture_in_build_script` panics for `x86` → must install/select an x86_64 toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and `rustup target add x86_64-pc-windows-msvc` |
| `clang --version` | not found | `bindgen`/`libclang` missing → install LLVM 17.0.6 |
| `cargo make --version` | not installed | install `cargo-make` ≥ 0.37.16 |
| `cargo wdk --version` | not installed | optional |
| Windows Kits | `C:\Program Files (x86)\Windows Kits\10\Include\{10.0.22621.0, 10.0.26100.0}` present, but **no `wdf` subdirectory** and no `Include\...\wdf\umdf\*` | **This row was wrong** (corrected in [`02a-smoke-test.md`](02a-smoke-test.md) §1): the WDK *is* installed — WDF headers live at `Include\wdf\{kmdf,umdf}` (UMDF 1.9–2.33, incl. 2.31/2.33), with `Lib\wdf`, `bin\10.0.26100.0\x86\Inf2Cat.exe`, `tools\10.0.26100.0\x64\infverif.exe`, `stampinf`, `signtool`, `makecert` all present. Only 10.0.28000 and `Include\<sdkver>\wdf` are absent |
| Registry / env | `KitsRoot10` not queried yet; `WDKContentRoot` unset | `detect_wdk_content_root()` will fall through to the registry; confirm after WDK install |
| Visual Studio | `vswhere -latest` → `18.12.12412.261`, "Visual Studio Professional 2026" | matches the VS 2026 + WDK 28000.x pairing rule; the *other* supported pair is VS 2022 + WDK 26100.6584 |
| Machine | Windows 11 host, bash/MSYS shell | upstream expects a Windows host; `wdk-build` also `compile_error!`s on non-Windows hosts for the metadata task |

---

## Appendix B — Questions `PLAN.md` must answer explicitly

1. **Dependency source:** published crates (`wdk 0.5.0` / `wdk-sys 0.5.2` / `wdk-build 0.6.0`) or a pinned git/path dependency on `f8d9020`? (R4 — confirm crates.io UMDF in the smoke test first.)
2. **Front-end:** `cargo make` (documented, CI-proven) or `cargo wdk build` (preview, simpler)? (R9)
3. **UMDF version:** 2.31 (upstream sample) or 2.33 (upstream template + tests)? What does the current C++ INF declare (`UmdfLibraryVersion`, currently `$UMDFVERSION$` → stamped)? Parity argues for matching today's deployed value.
4. **Helper crate:** build an internal safe wrapper crate (contexts, `UNICODE_STRING`, request RAII, queue guard, registry key guard) before porting driver logic? (R2 — recommended milestone 0.)
5. **Winsock:** does `#[link(name = "ws2_32")]` + `+crt-static` work inside a UMDF 2.x DLL? (R6 — spike; has no upstream precedent.)
6. **Tracing:** plain `OutputDebugStringA` via `wdk::println!`, or invest in an ETW provider to keep observability? (R13)
7. **Signing/deployment:** is test-signing on the DUT acceptable for the experiment, or is an attestation-signed package required per milestone? (R10)
8. **Test strategy:** which modules are pure-Rust unit-testable without WDF, and what DUT IOCTL script demonstrates parity per milestone? (R12)
