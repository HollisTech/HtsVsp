# 02a — Toolchain smoke test: building `examples/sample-umdf-driver` on tryst

**Purpose.** Prove the `windows-drivers-rs` toolchain actually works on this machine before `PLAN.md` commits to it, and record the exact working setup (versions, commands, artifacts).

**Verdict (see [§8](#8-verdict)): PASS.** Both front-ends build and package a UMDF driver here, `cargo wdk` with no workarounds and `cargo make` after a one-line `rust-script` patch; a published-crates-only UMDF driver also builds. One environment defect was found and root-caused ([§5](#5-front-end-a--cargo-make-fails-as-shipped-lnk1104)).

**Run date / host.** 2026-12-22, `tryst` (Windows 11 `10.0.26300.10251`), non-elevated user shell, no admin rights used at any point.

**Where things live (all outside the VirtualSerial repo, per the card):**

| Path | What |
|---|---|
| `C:\Users\markr\localdocs\scratch\windows-drivers-rs` | clone of `microsoft/windows-drivers-rs` @ `f8d9020` |
| `C:\Users\markr\localdocs\scratch\tools\` | LLVM 17.0.6 (extracted) + the three WDK/SDK NuGet packages |
| `C:\Users\markr\localdocs\scratch\cratesio-umdf-sample\` | the crates.io experiment ([§6](#6-experiment-a--published-crates-only-umdf-driver)) |
| `C:\Users\markr\localdocs\scratch\rust-script-patched\` | patched `rust-script` ([§5.4](#54-fix-verified)) |
| `C:\Users\markr\localdocs\scratch\env.sh` | the environment block from [§2](#2-environment) |
| `C:\Users\markr\localdocs\scratch\smoke-*.log` | raw logs quoted below |

---

## 1. Installed versions

Nothing here was "latest" by accident: Rust is whatever `stable` resolved to on 2026-11-27, LLVM is CI's pinned 17.0.6, and the WDK is the NuGet build of the version that pairs with the VS 2026 already on the box.

| Component | Version installed | How it was obtained |
|---|---|---|
| Windows | 11 `10.0.26300.10251` | pre-existing |
| rustup | **1.29.4** (was 1.21.1) | `rustup self update` |
| rustc / cargo | **1.100.1** (`20ddd0171 2026-11-25`), host `x86_64-pc-windows-msvc` | `rustup default stable-x86_64-pc-windows-msvc` |
| Rust target | `x86_64-pc-windows-msvc` (only target installed) | part of the toolchain |
| LLVM / clang / libclang | **17.0.6** | `LLVM-17.0.6-win64.exe` extracted with `7z x` (no installer, no admin); `LIBCLANG_PATH=<...>\llvm17\bin` |
| cargo-make | **0.37.24** | `cargo install --locked cargo-make --no-default-features --features tls-native` |
| rust-script | **0.30.0** (auto-installed by cargo-make) | patched, see [§5.4](#54-fix-verified) |
| cargo-wdk | **0.2.0** | `cargo install --path crates/cargo-wdk` |
| WDK | **10.0.28000.3231** (`Microsoft.Windows.WDK.x64`) | NuGet package, unzipped; **no WDK installer, no admin** |
| Windows SDK (CPP) | **10.0.28000.3231** (`Microsoft.Windows.SDK.cpp`, `Microsoft.Windows.SDK.cpp.x64`) | same NuGet route (dependency of the WDK package) |
| MSVC toolset / linker | **14.52.37025** (`link.exe` 14.52.37029) | pre-existing VS Professional 2026 `18.12.12412.261` |
| git | 2.56.1.windows.1 | pre-existing |

Four facts worth carrying into the plan:

* **The `x86` trap from the previous notes is real and fatal** — the machine's default toolchain was `stable-i686-pc-windows-msvc` with `rustc 1.41.0`. Note that `rustup toolchain install` under rustup **1.21.1 fails** with `error: File too big … rustc_driver-*.dll 210349056`; the old rustup cannot download a 210 MB component. `rustup self update` first, then install: two commands, no admin.
* **A usable WDK was already installed** — the pre-run audit in `02-toolchain-and-api-notes.md` Appendix A concluded "WDK not installed" because it looked for `Include\<sdkver>\wdf\`. The kit actually keeps WDF *beside* the SDK directories: `Include\wdf\{kmdf,umdf}` (UMDF `1.9 … 2.33`, including 2.31), `Lib\wdf\umdf\<ver>\x64`, plus `bin\10.0.26100.0\x86\Inf2Cat.exe`, `tools\10.0.26100.0\x64\infverif.exe`, `stampinf.exe`, `signtool.exe`, `MakeCert.exe`. Verified with a forced clean rebuild: **`cargo build` succeeds with no WDK environment variables at all** — `WDKContentRoot` falls back to `HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots\KitsRoot10` — in 39.7 s, producing the same 253,440-byte DLL. The NuGet route in [§1.1](#11-exact-prerequisite-commands-reproducible-from-a-clean-shell) is therefore a **fallback** (machines without the kit, or when a specific WDK build such as 28000 is required), not a prerequisite.
* **No WDK installer is required, either way.** The NuGet packages CI uses (`.github/actions/install-wdk/action.yaml`) are plain zips with `c/Include`, `c/Lib`, `c/bin`, `c/tools`; unzipping three of them into a user-writable directory and pointing `WDKContentRoot` at that directory is sufficient. Build agents stay unprivileged either way.

### 1.1 Exact prerequisite commands (reproducible from a clean shell)

```bash
# 1. Rust: old rustup cannot fetch today's rustc, self-update first
rustup self update                                   # 1.21.1 -> 1.29.4
rustup default stable-x86_64-pc-windows-msvc         # rustc 1.100.1

# 2. LLVM 17.0.6 (libclang for bindgen) — installer is NSIS, 7z extracts it without admin
curl -L -o LLVM-17.0.6-win64.exe \
  https://github.com/llvm/llvm-project/releases/download/llvmorg-17.0.6/LLVM-17.0.6-win64.exe
"/c/Program Files/7-Zip/7z.exe" x -y -o./llvm17 LLVM-17.0.6-win64.exe
./llvm17/bin/clang.exe --version                     # clang version 17.0.6

# 3. WDK + SDK 10.0.28000.3231 from NuGet — OPTIONAL on this host (the installed
#    Windows Kits 10 already satisfies wdk-build); use this for machines without the kit
#    or to pin a specific WDK build.
for p in microsoft.windows.wdk.x64 microsoft.windows.sdk.cpp microsoft.windows.sdk.cpp.x64; do
  v=10.0.28000.3231
  curl -o "$p.nupkg" "https://api.nuget.org/v3-flatcontainer/$p/$v/$p.$v.nupkg"
  "/c/Program Files/7-Zip/7z.exe" x -y -o"packages/$p" "$p.nupkg"
done

# 4. Packaging tooling
cargo install --locked cargo-make --no-default-features --features tls-native
cargo install --path crates/cargo-wdk               # cargo wdk 0.2.0

# 5. Clone the project under test (NOT into the VirtualSerial repo)
git clone https://github.com/microsoft/windows-drivers-rs.git
cd windows-drivers-rs && git checkout f8d9020bcd2b3be5581b6f42b29481f6e294a5a0
```

`cargo make` also pulled in `rust-script 0.30.0` automatically on first use (it is declared as `install_crate` in `rust-driver-makefile.toml`).

---

## 2. Environment

The variables below are exactly the ones CI's `install-wdk` action sets for the NuGet layout; `wdk-build` resolves everything else (SDK version, WDF include/lib dirs, `stampinf`/`inf2cat`/`infverif`/`signtool`/`makecert`) from `WDKContentRoot`. **None of them is needed when a WDK is installed system-wide** — the registry fallback (`KitsRoot10`) covers it, verified in [§1](#1-installed-versions). Use this block only for the NuGet kit, or to force a specific WDK build.

```bash
PKGS="C:/Users/markr/localdocs/scratch/tools/packages"
export WDKContentRoot="$PKGS/microsoft.windows.wdk.x64/c/"
export WDKBinRoot="$PKGS/microsoft.windows.wdk.x64/c/bin/10.0.28000.0"
export WDKToolRoot="$PKGS/microsoft.windows.wdk.x64/c/tools/10.0.28000.0"
export WindowsSdkBinPath="$PKGS/microsoft.windows.sdk.cpp/c/bin"
export NugetPackagesRoot="$PKGS"
export Version_Number="10.0.28000.0"
export FullVersionNumber="10.0.28000.3231"
export LIBCLANG_PATH="C:/Users/markr/localdocs/scratch/tools/llvm17/bin"
```

**Do not put MSYS paths (`/c/...`) in these variables** — they are read by native Rust code and become `PathBuf`s; `WDKContentRoot=/c/...` resolves to nothing. Forward-slash Windows paths (`C:/...`) work everywhere.

`$(WDKContentRoot)/Include/wdf/umdf/` lists `1.9 … 2.35`, including **2.31** (the sample's pin) and **2.33** (the `cargo wdk new --umdf` template's pin).

> Correction to `02-toolchain-and-api-notes.md` §1.1/§1.3: the WDF include directory is `<WDKContentRoot>\Include\wdf\umdf\<major>.<minor>`, **not** `<…>\Include\<sdkver>\wdf\umdf\…`. `crates/wdk-build/src/lib.rs:586-591` joins `Include/wdf/umdf/{major}.{minor}` directly, and the 10.0.28000 tree has no `Include/10.0.28000.0/wdf` at all. Fixed in that document.

---

## 3. Build 1 — `cargo build` (path dependencies)

Sanity check that compiler + libclang + WDK headers + linker all work, without the packaging layer:

```bash
cd windows-drivers-rs/examples/sample-umdf-driver
cargo build
```

```
   Compiling wdk-sys v0.5.2 (…\crates\wdk-sys)
   Compiling wdk v0.5.0 (…\crates\wdk)
   Compiling wdk-panic v0.5.0 (…\crates\wdk-panic)
   Compiling sample-umdf-driver v0.1.0 (…\examples\sample-umdf-driver)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2m 37s
```

Artifact: `examples/sample-umdf-driver/target/debug/sample_umdf_driver.dll` (253,440 bytes) + `.pdb`.
`bindgen` ran successfully against the WDK 28000 headers (this is the step that needs LLVM 17.0.6 and is where a missing `libclang` fails). Run twice: 2m37s cold against the NuGet WDK 28000.3231, and 39.7s cold against the installed Windows Kits 10 with **no WDK environment variables at all** ([§1](#1-installed-versions)).

> **Trap found:** `CARGO_TARGET_DIR` must stay inside the repo tree. `wdk-build` locates the driver manifest by walking up from `OUT_DIR` to the first directory holding `Cargo.toml` + `Cargo.lock`; with `CARGO_TARGET_DIR=C:\…\scratch\kt-target` the build script panics with `a Cargo.lock file should exist in the same directory as the top-level Cargo.toml` (`crates/wdk-build/src/lib.rs:1481`). CI passes no such override; don't add one.

---

## 4. Front-end B — `cargo wdk build` (works out of the box)

```bash
cd windows-drivers-rs/examples
cargo wdk build --sample --target-arch amd64
```

`--sample` selects the *sample* rule class for `infverif` only (`is_sample_class` → `package_task.rs:595-627`, which appends `/samples` or `/msft`, or skips `infverif` on the buggy WDK build range); it is not what makes three packages appear here — the run was started in `examples/` (log line 1: `Building packages in …\examples`). The UMDF driver is packaged in the middle of the run:

```
 INFO Packaging driver sample-umdf-driver (amd64)
 INFO Copying files to package folder: C:\Users\markr\localdocs\scratch\windows-drivers-rs\examples\sample-umdf-driver\target\x86_64-pc-windows-msvc\debug\sample_umdf_driver_package
 INFO Running stampinf
 INFO Running inf2cat
 INFO Running infverif
 INFO Signing sample_umdf_driver.dll using signtool
 INFO Signing sample_umdf_driver.cat using signtool
 INFO Exporting WDRLocalTestCert from WDRTestCertStore using certmgr
 INFO Finished packaging driver sample-umdf-driver (amd64)
 INFO Build completed successfully for packages in C:\Users\markr\localdocs\scratch\windows-drivers-rs\examples
```

(exit code 0; `sample-kmdf-driver` and `sample-wdm-driver` packaged too, so the same toolchain covers KMDF/WDM for comparison).

---

## 5. Front-end A — `cargo make` fails as shipped (LNK1104)

This is the documented command (`02-toolchain-and-api-notes.md` §2.5, `README.md`, and what CI runs), and on this host it **fails before any driver code is compiled**:

```bash
cd windows-drivers-rs/examples/sample-umdf-driver
cargo make
```

```
[cargo-make] INFO - cargo make 0.37.24
[cargo-make] INFO - Task: default
[cargo-make] INFO - Running Task: build
[cargo-make] INFO - Execute Command: "cargo" "build"
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.86s
[cargo-make] INFO - Execute Command: "rust-script" "--base-path" "…\crates\wdk-build" "…\target\_cargo_make_temp\persisted_scripts\17e13b71….rs"
error: linking with `link.exe` failed: exit code: 1104
  = note: "C:\Program Files\Microsoft Visual Studio\18\Professional\VC\Tools\MSVC\14.52.37025\bin\HostX64\x64\link.exe" "/NOLOGO" "…\_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6/8b816bd1a9f25d46\out\rustckYWiaG\symbols.o" …<52 rlib arguments omitted>… "/OUT:C:\Users\markr\AppData\Local\rust-script\binaries\release\build\_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6/8b816bd1a9f25d46\out\_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6.exe" …
  = note: LINK : fatal error LNK1104: cannot open file 'C:\Users\markr\AppData\Local\rust-script\binaries\release\build\_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6\8b816bd1a9f25d46\out\_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6.exe'
error: could not compile `_17e13b71c055e95c396eae910e34fefaa3892b2d42f3d0bc9da8ab6eb439b818_e2ed8992f0db9db850665da6` (bin "…") due to 1 previous error
error: Could not execute cargo
[cargo-make] INFO - Skipping Task: default
[cargo-make] INFO - Build Done in 203.72 seconds.
```

Note `cargo make` still exits **0** (`Skipping Task: default`) — a build system that reports success for a failed build is itself a hazard worth knowing about in CI.

### 5.1 Root cause

`rust-script` compiles the `load_script` that `rust-driver-makefile.toml` uses to compute the WDK environment, and caches that compiled script at

```
%LOCALAPPDATA%\rust-script\binaries\release\build\
  _<64 hex>_<24 hex>\<16 hex>\out\_<64 hex>_<24 hex>.exe
```

`rust-script 0.30.0` derives the package name from two full hex digests (`src/consts.rs`: `ID_DIGEST_LEN_MAX = 24`, plus a 64-hex file hash), and puts cargo's target dir one level deeper still. On this host that output path is **270 characters**, and MSVC `link.exe` still enforces the 260-character `MAX_PATH` limit for its `/OUT:` file — even though `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled = 0x1` is already set (link.exe is not long-path-aware).

Proved directly with the same linker at three path lengths (no rust-script involved):

```
outlen=256 : OK          # 1-char name under a deep dir
outlen=306 : LINK : fatal error LNK1104: cannot open file '…\oooo….exe'
outlen=326 : LINK : fatal error LNK1104: cannot open file '…\oooo….exe'
```

So this is a **path-length** failure, not a permissions, antivirus or WDK problem. The tail below `%LOCALAPPDATA%` is fixed at 206 characters (90-char package dir + 22 + 94-char exe name) plus `\rust-script\binaries\release\build\` (36), so the whole thing fits only if `%LOCALAPPDATA%` is ≤ 18 characters — no realistic Windows profile qualifies. Upgrading does not help: `rust-script` 0.36.0 (the current release) still uses the same `ID_DIGEST_LEN_MAX = 24` naming and the same `dirs::cache_dir()` root (inspected), and `rust-driver-makefile.toml` pins the install to `--version 0.30.0` anyway. `LOCALAPPDATA` is also not an escape hatch: `rust-script` resolves its cache dir through the Windows *known folder* API, so setting the environment variable changes nothing (verified).

One caveat for the reader: upstream CI runs `cargo make` and is green, so the trigger is environment-dependent (runner profile path, MSVC toolset, or a different `rust-script` build). What is established here is narrower and sufficient: **on this host the geometry above is what fails, and it fails deterministically** (three runs, identical error).

### 5.2 Why the driver itself is unaffected

Everything above happens in a build-time helper script. The driver's own build graph (`cargo build`, and `cargo wdk`, which never uses `rust-script`) resolves its output under `<repo>\target\…`, nowhere near the limit.

### 5.3 Fix considered and rejected

Moving/renaming `%LOCALAPPDATA%` is a machine-wide change (user profile relocation) and needs a re-login; not acceptable for a smoke test.

### 5.4 Fix verified

Patch `rust-script`'s cache root to a short path and install it as the normal `rust-script` (5 lines, `src/platform.rs`):

```rust
pub fn cache_dir() -> PathBuf {
    #[cfg(not(test))]
    {
        // LOCAL PATCH: rust-script caches compiled scripts under
        // %LOCALAPPDATA%\rust-script\binaries\release\build\_<64 hex>_<24 hex>\<16 hex>\out\
        // _<64 hex>_<24 hex>.exe  — 270 chars, over MSVC link.exe's 260-char MAX_PATH.
        if let Some(dir) = std::env::var_os("RUST_SCRIPT_SHORT_CACHE") {
            return PathBuf::from(dir);
        }
        PathBuf::from(r"C:\rs\rscr")
    }
    …
}
```

```bash
cp -r ~/.cargo/registry/src/index.crates.io-*/rust-script-0.30.0 ~/localdocs/scratch/rust-script-patched
# …edit src/platform.rs as above…
cd ~/localdocs/scratch/rust-script-patched
cargo install --path . --root "C:/rs/rsbin" --force
cp ~/.cargo/bin/rust-script.exe ~/.cargo/bin/rust-script.exe.orig-0.30.0   # keep the stock binary
cp /c/rs/rsbin/bin/rust-script.exe ~/.cargo/bin/rust-script.exe
```

After that, the exact documented command succeeds (exit 0, 142 s):

```bash
cd windows-drivers-rs/examples/sample-umdf-driver && cargo make
```

```
[cargo-make] INFO - Running Task: copy-inx-to-output
[cargo-make] INFO - Running Task: stampinf
[cargo-make] INFO - Execute Command: "stampinf" "-f" "…\target\debug\sample_umdf_driver.inf" "-d" "*" "-a" "amd64" "-c" "sample_umdf_driver.cat" "-v" "*" "-u" "2.31.0"
Error: "Non-Kernel Mode Driver detected. Skipping generate-driver-binary-file task."
[cargo-make] INFO - Running Task: copy-driver-binary-to-package
[cargo-make] INFO - Running Task: inf2cat
[cargo-make] INFO - Execute Command: "inf2cat" "/driver:…\target\debug\sample_umdf_driver_package" "/os:10_x64" "/uselocaltime"
Signability test complete.

Errors:
None

Warnings:
None

Catalog generation complete.
…\sample_umdf_driver_package\sample_umdf_driver.cat
[cargo-make] INFO - Running Task: signtool-sign
[cargo-make] INFO - Execute Command: "signtool" "sign" "/v" "/s" "WDRTestCertStore" "/n" "WDRLocalTestCert" "/t" "http://timestamp.digicert.com" "/fd" "SHA256" "…\sample_umdf_driver.cat"
The following certificate was selected:
    Issued to: WDRLocalTestCert
    Issued by: WDRLocalTestCert
    SHA1 hash: 6FEAAC5FBA6B5DF7BA3D4A42C820102532970B75
Successfully signed: …\sample_umdf_driver_package\sample_umdf_driver.cat
Number of errors: 0
Error: Skipping InfVerif. InfVerif in WDK Build 28000 is bugged and does not contain the /samples flag.
[cargo-make] INFO - Running Task: package-driver
[cargo-make] INFO - Build Done in 142.42 seconds.
```

Two behaviours visible in that log, both matching `02-toolchain-and-api-notes.md` §2.3: the UMDF binary keeps its `.dll` name (no `.sys` copy) and `stampinf` is passed `-u 2.31.0`. A third is new: with **WDK 28000** the sample makefile deliberately **skips `infverif`** ("does not contain the `/samples` flag"). `cargo wdk` does run `infverif` on the same package and reports no error, so INF validation is not lost — but a `cargo make` build on WDK 28000 is *not* INF-verified. Two caveats on the `cargo wdk` side: it ran with `--sample`, i.e. the permissive `/samples` rule set rather than the strict default a non-sample INF faces; and the gate is the process exit code (`package_task.rs:631` turns a failed run into `InfVerificationCommand`), so the evidence for a strict pass has to be the run's own output on our INF, not this sample run. Worth a line in the plan's verification matrix.

---

## 6. Experiment (a) — published crates only, UMDF

`README.md` L18 claims "the crates available on crates.io only support KMDF v1.33". Tested directly: a minimal UMDF 2.31 driver with `cargo wdk new --umdf`-equivalent metadata and **only crates.io dependencies** (`wdk 0.5.0`, `wdk-sys 0.5.2`, `wdk-build 0.6.0`), no path deps, no repo checkout:

```toml
[package]
name = "cratesio-umdf-sample"
version = "0.1.0"
edition = "2024"
rust-version = "1.91.0"

[package.metadata.wdk.driver-model]
driver-type = "UMDF"
umdf-version-major = 2
target-umdf-version-minor = 31

[lib]
crate-type = ["cdylib"]

[build-dependencies]
wdk-build = "0.6.0"

[dependencies]
wdk = "0.5.0"
wdk-panic = "0.5.0"
wdk-sys = "0.5.2"
```

```bash
cd ~/localdocs/scratch/cratesio-umdf-sample && cargo build
```

```
   Compiling wdk-macros v0.5.2
   Compiling wdk-sys v0.5.2
   Compiling wdk v0.5.0
   Compiling wdk-panic v0.5.0
   Compiling cratesio-umdf-sample v0.1.0 (…\cratesio-umdf-sample)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2m 46s
```
→ `target/debug/cratesio_umdf_sample.dll`, 235,520 bytes.

**Result: UMDF builds from published crates.** `README.md` L18 is stale; risk **R4** in `02-toolchain-and-api-notes.md` is resolved in favour of published versions, and the plan does not need a vendored/pinned-git dependency on `f8d9020` for the build path. (Pinning a git SHA is still a legitimate choice for reproducibility, but it is no longer a *requirement*.)

### 6.1 Experiment (b) — what needs the network

| Step | Network? |
|---|---|
| toolchain install (rustup, LLVM, WDK NuGet, cargo-make, cargo-wdk) | yes, one-time |
| `cargo build` / `cargo make` dependency resolution | yes on first build (crates.io index + downloads); offline afterwards |
| INF stamping, `inf2cat`, `certmgr`, `makecert` | no |
| `signtool sign … /t http://timestamp.digicert.com` | **yes — RFC 3161 timestamp over HTTP**; an air-gapped or HTTP-egress-restricted agent fails the signing step unless `/t` is dropped or a local TSA is used (confirms R10) |
| `signtool verify /pa` | no |

---

## 7. Artifacts and how they'd be installed

`cargo make` (no `--target`, so the profile-only path):

```
examples\sample-umdf-driver\target\debug\sample_umdf_driver_package\
  sample_umdf_driver.dll    260,608   COFF-x86-64 (IMAGE_FILE_MACHINE_AMD64)
  sample_umdf_driver.inf      5,212   UTF-16LE, stamped
  sample_umdf_driver.cat      8,231   signed
  sample_umdf_driver.pdb  5,050,368
  WDRLocalTestCert.cer          809   self-signed test cert
```

`cargo wdk build --sample --target-arch amd64` puts the same five files in
`examples\<crate>\target\x86_64-pc-windows-msvc\debug\<crate>_package\`.
Both layouts confirm `02-toolchain-and-api-notes.md` §2.4 (`<target dir>[/<triple>]/<profile>/<crate>_package`); the README's `target/<profile>/package` is indeed stale.

Verification performed on the artifact (not just "it built"):

* `llvm-readobj --file-headers` → `Format: COFF-x86-64`, `Machine: IMAGE_FILE_MACHINE_AMD64`
* `llvm-readobj --coff-exports` → `DriverEntry`, `FxDriverEntryUm` (from `WdfDriverStubUm`), `_fltused`
* `llvm-readobj --coff-imports` → only `KERNEL32.dll`, `ntdll.dll`, `api-ms-win-core-synch-l1-2-0.dll` — **no `VCRUNTIME140.dll`/`ucrtbase.dll`**, i.e. `+crt-static` really is in effect (the hard gate from §1.2)
* INF (decoded from UTF-16LE): `UmdfLibraryVersion=2.31.0`, `DriverVer = 12/22/2026,14.39.43.705`, `CatalogFile = sample_umdf_driver.cat`, `UmdfService`/`UmdfServiceOrder` present
* `inf2cat` signability test: `Errors: None / Warnings: None`
* `signtool verify /pa sample_umdf_driver.cat` → **fails** with `A certificate chain processed, but terminated in a root certificate which is not trusted by the trust provider.` This is *expected and correct*: the chain is `WDRLocalTestCert` (self-signed, expires 2039-12-31), timestamped by `DigiCert SHA256 RSA4096 Timestamp Responder 2026 1`. `verify /pa` only passes once the cert is in **Trusted Root Certification Authorities** on the verifier (R10, §2.7 of the notes).

**Install/test path** (from `examples/sample-umdf-driver/README.md`, not executed here — it needs elevation and a DUT):

1. Copy the `_package` folder + a matching `devgen.exe` (WDK `tools\<sdkver>\<arch>`) to the DUT.
2. Import `WDRLocalTestCert.cer` into *Local Machine → Trusted Root Certification Authorities* **and** *Trusted Publishers*.
3. `pnputil.exe /add-driver sample_umdf_driver.inf /install`
4. `devgen.exe /add /hardwareid "root\SAMPLE_UMDF_HW_ID"`
5. Prints: DebugView with **Capture Global Win32** + Capture Events, or WinDbg attached to `WUDFHost.exe`.

Steps 2–4 need an elevated prompt; that is why the smoke test stops at "package is signed and signable", and why the DUT procedure stays a manual/scripted step in the plan.

### 7.1 Sanity check — `cargo test`

```bash
cd examples/sample-umdf-driver && cargo test
```
```
     Running unittests src\lib.rs (…\out\sample_umdf_driver-….exe)
running 1 test
test tests::test_driver_exit ... ok
test result: ok. 1 passed; 0 failed; 0 ignored
```

Confirms the `wdk-sys` `test-stubs` story in the notes (§2.7): the driver crate compiles and runs as an ordinary host test binary; the single upstream test exercises the unload callback.

---

## 8. Verdict

**PASS.** A UMDF driver builds, packages (INF stamped for UMDF 2.31, catalog generated, DLL and CAT signed) on this machine with the pinned toolchain, from both front-ends, and from published crates only. No admin rights are needed for any of it.

Per-path status, so the plan can pick without re-testing:

| Path | Status | Notes |
|---|---|---|
| `cargo build` (path deps) | **PASS** | 2m37s cold; needs LLVM + WDK headers only |
| `cargo wdk build --sample --target-arch amd64` | **PASS, no workarounds** | recommended front-end on this host |
| `cargo make` (documented, CI) | **FAIL as shipped → PASS after [§5.4](#54-fix-verified) patch** | 270-char `rust-script` cache path vs `link.exe` 260-char limit |
| `cargo test` | **PASS** | 1 host-side test; no WDF-level harness (as documented) |
| crates.io-only UMDF build | **PASS** | README L18 stale (R4 resolved) |

**Risks to add to `PLAN.md`:**

* **R15 — `cargo make` breaks on long `%LOCALAPPDATA%` paths.** `rust-script` 0.30 caches its compiled load-script under a ~270-char path; MSVC `link.exe` refuses `/OUT` paths > 260 chars (proved: 256 OK, 306 LNK1104) regardless of `LongPathsEnabled`. Mitigation: use `cargo wdk build`, or apply the 5-line `rust-script` cache-root patch; and never trust `cargo make`'s exit code (it returns 0 after skipping the failed task).
* **R16 — WDK 28000 `infverif` gap in `cargo make`.** The sample makefile skips `infverif` because the WDK 28000 build lacks the `/samples` flag; `cargo wdk` runs it. If INF validation is part of the acceptance criteria, either build with WDK 26100.6584 + `cargo make`, or use `cargo wdk` on 28000.
* **R17 — build agents need HTTP egress** for crates.io (first build) and for `timestamp.digicert.com` (every signed build).
* **R11 update** — the earlier precondition audit is now closed, and one of its rows was wrong: a WDK **was** installed (Windows Kits 10 build 26100: `Include\wdf\umdf` through 2.33, `Lib\wdf`, `Inf2Cat`, `infverif`, `stampinf`, `signtool`, `makecert`); the audit looked under `Include\<sdkver>\wdf`, where the kit does not put it. Minimal setup on a machine like this is therefore **rustup (x86_64 stable) + LLVM 17.0.6 + cargo-wdk**, with no WDK env vars and no NuGet downloads; the NuGet WDK is only for hosts without the kit or to pin a specific WDK build. Also: `%LOCALAPPDATA%`-based tools and `CARGO_TARGET_DIR` overrides are the two path traps found.

**Correction carried back into `02-toolchain-and-api-notes.md`:** the WDF include path is `<WDKContentRoot>\Include\wdf\umdf\<major>.<minor>` (not `Include\<sdkver>\wdf\umdf\…`), and `UMDFVERSION`/`UmdfLibraryVersion` really is stamped as `2.31.0` from `target-umdf-version-minor = 31`.
