//! HtsVsp - the UMDF virtual serial port driver, Rust port of `ComPort/`.
//!
//! `DriverEntry`, the driver-scope state, `EvtDeviceAdd` creating the device and
//! its COM-port interface (M3), and — from M4 — the default IOCTL queue with the
//! full 30-code IOCTL surface behind it (`ioctl/`) plus the wait-mask queue a
//! parked `IOCTL_SERIAL_WAIT_ON_MASK` waits in. There is deliberately **no** data
//! path and no socket yet: `EvtIoRead`/`EvtIoWrite` are M5, the listener and the
//! shutdown protocol M6.
//!
//! `WDF` expects an exported symbol named `DriverEntry`; `wdk_panic` turns a Rust
//! panic into a reported bugcheck instead of unwinding into `WUDFHost`.

// The crate is a driver package, not a library: its DLL name is part of the INF
// contract (`HtsVsp.dll=1` in ComPort/htsvsp.inx, UmdfService HtsVsp), so the
// lib name is `HtsVsp` and the non_snake_case lint does not apply.
#![allow(non_snake_case)]

// In the `cfg(test)` build `driver_entry` is compiled out (see below) and nothing
// references these modules, so their items would read as dead code. They are still
// compiled - that is the point of `cargo test -p htsvsp`: the driver code has to
// type-check against the same bindings the DLL is built with.
#[cfg_attr(test, allow(dead_code))]
mod device;
#[cfg_attr(test, allow(dead_code))]
mod driver;
#[cfg_attr(test, allow(dead_code))]
mod ioctl;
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
        ULONG, WDF_DRIVER_CONFIG, WDF_NO_HANDLE, WDF_NO_OBJECT_ATTRIBUTES, WDFDRIVER,
        call_unsafe_wdf_function_binding,
    };

    // Before anything else can panic: a panic that unwinds into WUDFHost kills the
    // host process, and wdk_panic reports the frame that caused it instead.
    wdk_panic::install_panic_hook();

    let mut config = WDF_DRIVER_CONFIG {
        Size: core::mem::size_of::<WDF_DRIVER_CONFIG>() as ULONG,
        EvtDriverDeviceAdd: Some(device::evt_driver_device_add),
        EvtDriverUnload: Some(driver::evt_driver_unload),
        ..WDF_DRIVER_CONFIG::default()
    };

    let mut driver_out: WDFDRIVER = WDF_NO_HANDLE.cast();
    // SAFETY: both pointers come from the framework, `driver_out` starts null and
    // `config` is a fully initialised local for the duration of the call.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDriverCreate,
            driver,
            registry_path,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut config,
            &mut driver_out,
        )
    }
}
