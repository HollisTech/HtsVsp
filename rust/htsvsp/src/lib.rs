//! HtsVsp - the UMDF virtual serial port driver, Rust port of `ComPort/`.
//!
//! `DriverEntry`, the driver-scope state, `EvtDeviceAdd` creating the device and its COM-port
//! interface (M3), the default IOCTL queue with the full 30-code IOCTL surface behind it
//! (`ioctl/`, M4), and — from M5 — the client data path: `EvtIoRead`/`EvtIoWrite`, the reader
//! thread and its socket (`network/client.rs`). The listener and the shutdown protocol are M6.
//!
//! `WDF` expects an exported symbol named `DriverEntry`; `wdk_panic` turns a Rust panic into a
//! reported bugcheck instead of unwinding into `WUDFHost`.

// The crate is a driver package, not a library: its DLL name is part of the INF
// contract (`HtsVsp.dll=1` in ComPort/htsvsp.inx, UmdfService HtsVsp), so the
// lib name is `HtsVsp` and the non_snake_case lint does not apply.
#![allow(non_snake_case)]

/// The trace level table lives in [`log`] (PLAN.md §5 #11 — 0 is *errors only*, not
/// everything, and the documentation now says so). Re-exported here because `crate::TRACE_LEVEL_*`
/// is how the data path names its lines.
pub use log::{MAX_LEVEL, TRACE_LEVEL_ERROR, TRACE_LEVEL_INFO, TRACE_LEVEL_VERBOSE};

/// A driver trace line at `$level`, gated on the driver's trace level the way the C++'s
/// `Trace(Level, …)` macro is (`ComPort/internal.h:65-71`).
///
/// The gate matters for cost, not tidiness: the C++ only formats and prints a per-request
/// `TRACE_LEVEL_VERBOSE` line when a log level has been asked for, while an ungated `trace!`
/// in UMDF pays a `format!`, a `CString` and an `OutputDebugStringA` on **every** queued read,
/// every `recv` and every completion. The default level is 0, so the hot path is silent unless
/// `IOCTL_HTSVSP_SET_LOGLEVEL` raises it — the same shape as the reference.
#[cfg(not(test))]
#[macro_export]
macro_rules! trace_at {
    ($level:expr, $($arg:tt)*) => {{
        let level: u32 = $level;
        if $crate::log::enabled_at(level, $crate::log::level()) {
            wdk::println!($($arg)*);
        }
    }};
}

#[cfg(test)]
#[macro_export]
macro_rules! trace_at {
    ($level:expr, $($arg:tt)*) => {{
        let _ = $level;
        let _ = format_args!($($arg)*);
    }};
}

/// An ungated trace line — `TRACE_LEVEL_ERROR`, which is what `internal.h:57` maps
/// `TRACE_LEVEL_ALWAYS` to: a release build prints it without any log level being set.
///
/// # Examples
///
/// ```
/// // The gated form is what the per-request data path uses:
/// // crate::trace_at!(crate::TRACE_LEVEL_VERBOSE, "recv {received} bytes");
/// ```
#[cfg(not(test))]
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        $crate::trace_at!($crate::TRACE_LEVEL_ERROR, $($arg)*)
    };
}

#[cfg(test)]
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        let _ = format_args!($($arg)*);
    };
}

// In the `cfg(test)` build `driver_entry` is compiled out (see below) and nothing
// references these modules, so their items would read as dead code. They are still
// compiled - that is the point of `cargo test -p htsvsp`: the driver code has to
// type-check against the same bindings the DLL is built with.
/// The packaging contract (D5/D11/D6) as tests — see the module docs. Test-only, because its
/// subject is the build's artefacts rather than the driver's behaviour.
#[cfg(test)]
mod contract;
#[cfg_attr(test, allow(dead_code))]
mod device;
#[cfg_attr(test, allow(dead_code))]
mod driver;
#[cfg_attr(test, allow(dead_code))]
mod ioctl;
#[cfg_attr(test, allow(dead_code))]
mod log;
#[cfg_attr(test, allow(dead_code))]
mod network;
#[cfg_attr(test, allow(dead_code))]
mod queue;
#[cfg_attr(test, allow(dead_code))]
mod serial;

/// The driver's entry point, exported under the name WDF looks for.
///
/// `#[cfg(not(test))]` because `cargo test -p htsvsp` links `wdk-sys`'s `test-stubs`
/// (enabled by `htsvsp-wdf`'s dev-dependency and unified across the workspace build),
/// and those stubs already provide one `DriverEntry` — two definitions do not link.
/// The shipped DLL is never built with `cfg(test)`.
///
/// # Safety
/// Called by the framework with a valid driver object and registry path.
#[cfg(not(test))]
#[unsafe(export_name = "DriverEntry")]
pub unsafe extern "system" fn driver_entry(
    driver: wdk_sys::PDRIVER_OBJECT,
    registry_path: wdk_sys::PCUNICODE_STRING,
) -> wdk_sys::NTSTATUS {
    use wdk_sys::{
        ULONG, WDF_DRIVER_CONFIG, WDF_NO_HANDLE, WDF_OBJECT_ATTRIBUTES, WDFDRIVER,
        call_unsafe_wdf_function_binding,
    };

    // Before anything else can panic: a panic that unwinds into WUDFHost kills the
    // host process, and wdk_panic reports the frame that caused it instead.
    wdk_panic::install_panic_hook();

    // `WinSockInitialize()` (`driver.cpp:37`): once per driver load, before any socket call.
    // A failure fails the load, as the C++ does — a port that cannot dial is not a port.
    if let Err(error) = crate::network::client::initialise() {
        crate::trace!("WSAStartup error {error}");
        return htsvsp_wdf::nt::STATUS_UNSUCCESSFUL;
    }

    let mut config = WDF_DRIVER_CONFIG {
        Size: core::mem::size_of::<WDF_DRIVER_CONFIG>() as ULONG,
        EvtDriverDeviceAdd: Some(device::evt_driver_device_add),
        EvtDriverUnload: Some(driver::evt_driver_unload),
        ..WDF_DRIVER_CONFIG::default()
    };

    let mut driver_out: WDFDRIVER = WDF_NO_HANDLE.cast();

    // `WDF_OBJECT_ATTRIBUTES_INIT` + `attributes.EvtCleanupCallback = EvtDriverContextCleanup`
    // (`driver.cpp:46-48`), then handed to `WdfDriverCreate`. The C++ builds exactly this struct
    // and passes `WDF_NO_OBJECT_ATTRIBUTES` instead (`driver.cpp:50-53`), so the cleanup callback
    // never runs and `WSACleanup` never happens — fix #1 in PLAN.md §5, and the M6 DoD's
    // "WSACleanup proven by a debug-trace line".
    //
    // The two inherited-scope members are part of what the macro writes and are not optional: a
    // zeroed `WDF_OBJECT_ATTRIBUTES` carries `WdfExecutionLevelInvalid` (0) and
    // `WdfSynchronizationScopeInvalid` (0), and `WdfDriverCreate` fails the load with
    // 0xC0000001 on that pair — measured on w11test 2026-12-25: the package with the zeroed
    // struct reported CM_PROB_FAILED_ADD / problem status 0xC0000001 on every instance, while
    // the same build with `WDF_NO_OBJECT_ATTRIBUTES` started. `WDF_OBJECT_ATTRIBUTES_INIT` is
    // `Size` plus these two values, so setting them is what makes the callback reachable.
    let mut attributes = WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
        EvtCleanupCallback: Some(driver::evt_driver_context_cleanup),
        ExecutionLevel: wdk_sys::_WDF_EXECUTION_LEVEL::WdfExecutionLevelInheritFromParent,
        SynchronizationScope:
            wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeInheritFromParent,
        ..WDF_OBJECT_ATTRIBUTES::default()
    };

    // SAFETY: both pointers come from the framework, `driver_out` starts null and
    // `config`/`attributes` are fully initialised locals for the duration of the call.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDriverCreate,
            driver,
            registry_path,
            &mut attributes,
            &mut config,
            &mut driver_out,
        )
    };
    if !htsvsp_wdf::nt::nt_success(status) {
        crate::trace!("WdfDriverCreate failed {status:#x}");
    }
    status
}
