//! `EvtDeviceAdd`: the device, its COM-port device interface and its cleanup.
//!
//! Maps `ComPort/device.cpp` (579 lines) to this file (PLAN.md §2.2). At M0b the
//! job is only to create the device and expose the interface vspControl enumerates,
//! so that "installs as Started, is found, uninstalls clean" (M0b's gate) can be
//! proven before the serial registers, the PDO name and the registry round-trip
//! (M3) exist.

use core::ptr;

use wdk_sys::{
    NTSTATUS, ULONG, WDF_NO_HANDLE, WDFDEVICE, WDFDEVICE_INIT, WDFDRIVER, WDFOBJECT,
    call_unsafe_wdf_function_binding,
};

use crate::driver::GLOBALS;

/// The device interface class the shipping driver registers, so the same tooling
/// (`vspControl --listDevices`, which enumerates this class) sees the Rust device.
const GUID_DEVINTERFACE_COMPORT: wdk_sys::GUID = wdk_sys::GUID {
    Data1: 0x86e0_d1e0,
    Data2: 0x8089,
    Data3: 0x11d0,
    Data4: [0x9c, 0xe4, 0x08, 0x00, 0x3e, 0x30, 0x1f, 0x73],
};

/// The device context, declared but not allocated yet.
///
/// M3 gives it its first field (the serial registers, the PDO name, the timers) and
/// declares it through `htsvsp-wdf::context!` instead of
/// `WDF_DECLARE_CONTEXT_TYPE_WITH_NAME`. Allocating a zero-sized context now would
/// buy nothing and would mean inventing the context-type plumbing ahead of the
/// field that needs it.
#[repr(C)]
#[allow(dead_code)] // M3 gives it its first field; nothing constructs it yet.
pub struct DeviceContext {}

/// WDF calls this once per device instance when the driver is loaded against one.
///
/// # Safety
/// Called by the framework with a valid init structure pointer.
pub unsafe extern "C" fn evt_driver_device_add(
    _driver: WDFDRIVER,
    mut device_init: *mut WDFDEVICE_INIT,
) -> NTSTATUS {
    GLOBALS
        .device_adds
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);

    // NOTE (measured on the M1 spike, and the same trap here): `Default::default()`
    // zeroes ExecutionLevel and SynchronizationScope, and zero is
    // WdfExecutionLevelInvalid / WdfSynchronizationScopeInvalid - WdfDeviceCreate
    // then fails with 0xC0200209 (STATUS_WDF_OBJECT_ATTRIBUTES_INVALID). The C
    // macros fill in "inherit from parent" (1), so this must too.
    let mut attributes = wdk_sys::WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<wdk_sys::WDF_OBJECT_ATTRIBUTES>() as ULONG,
        EvtCleanupCallback: Some(evt_device_cleanup),
        ExecutionLevel: 1,
        SynchronizationScope: 1,
        ..wdk_sys::WDF_OBJECT_ATTRIBUTES::default()
    };

    let mut device: WDFDEVICE = WDF_NO_HANDLE.cast();
    // SAFETY: `device_init` is supplied by WDF; `attributes` and `device` are valid
    // locals for the duration of the call.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreate,
            &mut device_init,
            &mut attributes,
            &mut device,
        )
    };
    if status < 0 {
        return status;
    }

    // The COM-port interface class, which is what vspControl enumerates. The
    // reference string (the PDO name) is M3's: it is what turns the interface into
    // a named COM port, and inventing a name here would mean inventing the PDO
    // naming rule ahead of it.
    // SAFETY: `device` is a live WDF device handle and the GUID is a valid constant.
    let interface_status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateDeviceInterface,
            device,
            &GUID_DEVINTERFACE_COMPORT,
            ptr::null::<wdk_sys::UNICODE_STRING>(),
        )
    };
    if interface_status < 0 {
        return interface_status;
    }

    status
}

/// The device cleanup callback, registered above.
///
/// # Safety
/// Called by the framework while the device object is being deleted.
pub unsafe extern "C" fn evt_device_cleanup(_device: WDFOBJECT) {
    // M6 registers the shutdown/`WSACleanup` work here. At M0b the callback exists
    // so that the registration path is exercised, which is the part that can hang
    // WUDFHost if it is wrong (R23).
    let _ = &GLOBALS.unloads;
}
