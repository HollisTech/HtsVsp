//! Device properties — `WdfDeviceAllocAndQueryProperty`.
//!
//! The only property the port needs is the PDO name, which is both the trace line and
//! the *value name* written into `HARDWARE\DEVICEMAP\SERIALCOMM` (`device.cpp:441`,
//! `:490`): `vspControl` and the serial-port class installer find the port by matching
//! that name. The C++ keeps the framework's buffer alive by parenting it to the device
//! (`device.cpp:438-453`); here the bytes are copied into a fixed buffer and the
//! framework memory is deleted immediately, so nothing dangles once this call returns.

use core::mem::size_of;

use wdk_sys::{
    DEVICE_REGISTRY_PROPERTY, NTSTATUS, ULONG, WDF_NO_HANDLE, WDF_OBJECT_ATTRIBUTES, WDFDEVICE,
    WDFMEMORY, call_unsafe_wdf_function_binding,
};

use crate::nt::{STATUS_BUFFER_OVERFLOW, nt_success};
use crate::unicode::FixedUnicodeString;

/// Room for a PDO name: `\Device\000000xx` on a real install. The framework's value is
/// NUL-terminated; 128 wchars is ample and the copy refuses rather than truncates.
pub const MAX_PDO_NAME_LENGTH: usize = 128;

/// `WdfDeviceAllocAndQueryProperty(DevicePropertyPhysicalDeviceObjectName)` into a
/// fixed buffer.
///
/// # Safety
/// `device` must be a live framework device handle.
///
/// # Errors
/// The WDF status on failure, or `STATUS_BUFFER_OVERFLOW` when the name does not fit
/// [`MAX_PDO_NAME_LENGTH`] / is not NUL-terminated.
pub unsafe fn physical_device_object_name<const N: usize>(
    device: WDFDEVICE,
    out: &mut FixedUnicodeString<N>,
) -> Result<(), NTSTATUS> {
    let mut attributes = WDF_OBJECT_ATTRIBUTES {
        Size: size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
        ParentObject: device.cast(),
        ExecutionLevel: wdk_sys::_WDF_EXECUTION_LEVEL::WdfExecutionLevelInheritFromParent,
        SynchronizationScope:
            wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeInheritFromParent,
        ..WDF_OBJECT_ATTRIBUTES::default()
    };

    let mut memory: WDFMEMORY = WDF_NO_HANDLE.cast();
    // SAFETY: the device handle comes from the caller; `memory` is a valid local the
    // framework fills in; the attributes only name the device as the parent.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceAllocAndQueryProperty,
            device,
            DEVICE_REGISTRY_PROPERTY::DevicePropertyPhysicalDeviceObjectName,
            wdk_sys::_POOL_TYPE::NonPagedPoolNx,
            &mut attributes,
            &mut memory
        )
    };
    if !nt_success(status) {
        return Err(status);
    }

    let mut byte_len: usize = 0;
    // SAFETY: `memory` is the buffer WDF just allocated for this property.
    let buffer =
        unsafe { call_unsafe_wdf_function_binding!(WdfMemoryGetBuffer, memory, &mut byte_len) }
            .cast::<u16>();

    let result = copy_nul_terminated(buffer, byte_len / size_of::<u16>(), out);

    // The bytes are ours now: the C++ kept the framework buffer for the device's life,
    // this port does not need it after the copy.
    // SAFETY: `memory` is a live framework object created above, deleted exactly once.
    unsafe {
        call_unsafe_wdf_function_binding!(WdfObjectDelete, memory.cast());
    }

    result
}

/// Copy a NUL-terminated UTF-16 string into `out`, refusing anything that would not fit.
fn copy_nul_terminated<const N: usize>(
    buffer: *const u16,
    capacity_in_units: usize,
    out: &mut FixedUnicodeString<N>,
) -> Result<(), NTSTATUS> {
    let mut len = 0;
    while len < capacity_in_units {
        // SAFETY: `len < capacity_in_units`, so this stays inside the framework buffer.
        if unsafe { *buffer.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    if len == capacity_in_units {
        // No terminator: either the framework changed its contract or the value is a
        // non-string. Refuse rather than read past the end.
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    // SAFETY: `len` units were just verified to be in bounds and NUL-terminated.
    let units = unsafe { core::slice::from_raw_parts(buffer, len) };
    out.copy_from_units(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminated_name_is_copied_and_a_full_buffer_is_refused() {
        let units = [
            b'\\' as u16,
            b'D' as u16,
            b'e' as u16,
            b'v' as u16,
            0,
            b'X' as u16,
        ];
        let mut out = FixedUnicodeString::<64>::new();
        copy_nul_terminated(units.as_ptr(), units.len(), &mut out).expect("NUL at index 4");
        assert_eq!(out.as_string(), "\\Dev");
        assert_eq!(out.len(), 4);

        let mut tiny = FixedUnicodeString::<2>::new();
        assert_eq!(
            copy_nul_terminated(units.as_ptr(), units.len(), &mut tiny)
                .expect_err("4 wchars do not fit 2"),
            STATUS_BUFFER_OVERFLOW
        );
    }

    #[test]
    fn a_buffer_without_a_terminator_is_refused() {
        let units = [b'A' as u16, b'B' as u16];
        let mut out = FixedUnicodeString::<8>::new();
        assert_eq!(
            copy_nul_terminated(units.as_ptr(), units.len(), &mut out).expect_err("no NUL"),
            STATUS_BUFFER_OVERFLOW
        );
        assert!(out.is_empty());
    }
}
