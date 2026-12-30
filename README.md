# HtsVsp
A windows user mode driver and application that provide a network virtual serial port.  
The intended use case is connecting WinDbg to xenserver and xcp-ng windows vms.  
The driver code is based on the Microsoft windows driver sample [VirtualSerial2](https://github.com/microsoft/Windows-driver-samples/tree/main/serial/VirtualSerial2)

## Building the code
The software was developed using Visual Studio 2022 and WDK 10.0.26100.1  
Other tested tool chains:

### CodeQL static analysis
The driver source is analyzed by `.github/workflows/codeql-driver.yml` using
[CodeQL](https://docs.github.com/en/code-security/code-scanning) with
`build-mode: none`, which is the only build mode CodeQL supports for Rust: the
extractor reads the crate directly instead of building it, so the job needs
neither the WDK nor the framework.

Until M8 the analysis ran as a *build option* of the framework — the same toolset
that builds the binaries, `build.ps1 -codeql`, handed the MSBuild build to the
C/C++ extractor and then ran `dvl.exe` over the results. That path is still
available in `BuildTools` (see `BuildTools/docs/codeql.md`) for C/C++ driver
projects, but this repository no longer has one: the driver is Rust and the
`codeql.build.json` that configured the C++ driver's analysis was removed with
`ComPort/` at M8.

### Building the Rust driver
`rust/` is the Rust port of the driver (`docs/rust-conversion/PLAN.md`); it builds
through the same framework script, so there is one build entry point, one version
input and one `bin/` layout for both packages:

```PowerShell
.\BuildTools\build.ps1 -buildSystem cargo -configurations Release -platforms x64
.\BuildTools\build.ps1 -buildSystem cargo -configurations Release -platforms all   # x64 + ARM64
```

Prerequisites, and why each one is there:

* **The pinned toolchain.** `rust/rust-toolchain.toml` pins the compiler and the
  `aarch64-pc-windows-msvc` target; a fresh host needs `rustup` and nothing else.
* **libclang.** `wdk-sys` and `htsvsp-abi` run bindgen, which aborts without it.
  Pass `-libclangPath 'C:\Program Files\LLVM\bin'` if it is not on `PATH`
  (the CI job sets `LIBCLANG_PATH` the same way).
* **cargo-wdk 0.2.0.** `cargo install cargo-wdk --version 0.2.0 --locked`. The
  framework's cargo path is a vocabulary mapping onto `cargo wdk build` (`-configurations`
  → `--profile`, `-platforms` → `--target-arch`), so that version's packaging behaviour is
  part of the contract — see `BuildTools/docs/build.md`, "Rust (cargo) builds".
* **The WDK NuGet packages.** `nuget restore .\packages.config -PackagesDirectory .\packages\`.
  The Rust package is pinned to the same WDK the C++ build imports (Q11), so two artefacts
  claiming parity are not built by two different WDKs.

The package is staged to `bin/Release/x64/htsvsp/` (`htsvsp.dll`, `htsvsp.inf`,
`htsvsp.cat`), in the same `bin/` layout the applications are staged in. Its INF is
not hand-written: `rust/htsvsp/htsvsp.inx` is the one edit point in the repository
(D5 — `build.rs` generates the package's INF from it), the version is stamped in from
the framework's build number (D11), and `docs/rust-conversion/inf-parity.md` — generated
by `scripts/parity/inf_parity.py` — lists every field that differs from the retired C++
package's INF and why.

Tests, format and lints (after a framework build, because the crate's `build.rs` compiles
the generated `inc/ntverp.h`):

```PowerShell
cd rust
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

`.github/workflows/rust-driver.yml` runs exactly that on every push that can change the
Rust package (`rust/**`, the `.inx`/`.rc` it consumes, `inc/**`, the BuildTools pin).

**Trace levels.** `IOCTL_HTSVSP_SET_LOGLEVEL` takes 0–3, and the filter is
"line level ≤ current level", so the scale runs the opposite way to what
`inc/htsvsp.h`'s comment used to claim — **0 is errors only, not everything** (§5 #11):

| Level | Constant | Prints |
|---|---|---|
| 0 | `TRACE_LEVEL_ERROR` (= `ALWAYS`) | errors only — the release-build default |
| 1 | — (unused) | errors only |
| 2 | `TRACE_LEVEL_INFO` | errors + info |
| 3 | `TRACE_LEVEL_VERBOSE` (= `TRACE_LEVEL_MAX`) | everything |

Above 3 the request is accepted (`STATUS_SUCCESS`) and ignored. The table lives in
`rust/htsvsp/src/log.rs`, which is also where the filter and the range rule are implemented.


## Components
### UDF Driver
* HtsVsp.dll - the user mode serial driver.
* htsvsp.inf - the inf file for installing the driver.
* htsvsp.cat - the catalog file covering the preceding two files.
### Control application
* vspControl.exe

## Installation
There is no msi or other installer for the components. Instead all components should be copied to a directory on the system.  

The control application can be used to install and uninstall the driver.  
_vspControl --install .\htsvsp.inf_  
_vspControl --uninstall .\htsvsp.inf_  

**NOTE:** all windows drivers, even user mode, have to be signed. You must provide either a trusted signing certificate or a self signed certificate when building. User mode drivers do not require Microsoft certificates, unlike kernel mode drivers. (TBD: do self signed certs require test mode?)

## Configuring xcp-ng or xenserver for windows debugging
WIP  
**Note:** production systems should be avoided. 
### Overview
Xenserver and xcp-ng Xen implementations do not provide supported windows kernel debugging capabilities. The xenbus network device does not support kdnet debugging. The standard serial port on the host, if it exists, could be enabled as a passthrough device to a vm, but as typically the host is in a data center type environment, this is not particularly useful. The Xen host remote management port (serial over lan) could also be potentially passed through to a vm, which is slightly more feasible than a physical serial port, but is again a bit of a problem for a data center environment.  

What is feasible is to connect a Xen host tcp port to a vm serial port, and that actually is supported, if not fully documented. This results in a standard linux pty function. 

It is necessary to understand that the Xen host, not the target windows vm, provides the network pty. The vm has what appears to be and functions as a serial port.  The vm's Xen host has a tcp socket open for listening that, when connected, passes data through to the vm serial port. 

A Xen host can provide multiple ptys connected to multiple vms.  

The remaining problem is how to connect a windows system running windbg to this pty. That is what this project does. The driver, htsvsp.dll, is a usermode driver that emulates a serial port, with its lower edge input and output connected to a tcp port on a target host. Its upper edge provides a windows Comport API compatible device that can communicate with windows processes using the Comport API. As the focus is windows kernel debugging, the only standard windows process tested is WinDbg.

For use with windbg, configure the virtual serial port to connect to the Xen host at the correct tcp port for the target windows vm. Configure the target windows vm for serial kernel debugging. Configure WindDbg for kernel debugging using the comport provided by the virtual serial port.

### Process
A windows vm (the target vm) is going to be configured to have a serial port attached to a host tcp port. This results in a 'pty' connection on the host, and an emulated serial port on the vm.  
The host firewall configuration (iptables in current xenserver and xcp-ng releases) is going to be modified to open up a range of tcp ports, in this example ports 7001-7010. The vm is serial port is going to be connected to tcp port 7001. 
1. in a multihost pool configure the target vm so that it is attached to a specific pool host.
1. configure the xenserver host iptables to open up the port being used:  
edit /etc/sysconfig/iptables.  
Insert the line:  
_-A RH-Firewall-1-INPUT -p tcp -m tcp --dport 7001:7010 -j ACCEPT_
1. save the iptables and then restart the iptables service:  
_service iptables restart_
1. from the host command line configure the target vm to have a pseudo network serial port:  
_xe vm-param-set other-config:hvm_serial=tcp::7001,server,nodelay,nowait uuid=\<uuid>_
1. restart the target vm if it is currently running.

To remove a pty from a vm:  
_xe vm-param-remove param-name=other-config param-key=hvm_serial uuid=\<uuid>_  

To query the pty status for a vm:  
_xe vm-param-get uuid=\<uuid> param-name=platform param-key=hvm_serial_

