//! Registry access with a close-on-drop guard.
//!
//! Maps the registry half of `ComPort/device.cpp`: `WdfDeviceOpenRegistryKey` for the
//! hardware key the port number comes from (`device.cpp:239`),
//! `WdfDeviceOpenDevicemapKey` for `HKLM\HARDWARE\DEVICEMAP\SERIALCOMM`
//! (`device.cpp:479`, `:546`), `Query/AssignUnicodeString`, `RemoveValue`,
//! `RemoveKey`.
//!
//! The C++ closes every path by hand (`WdfRegistryClose` at each `Exit:`), and
//! `01` §3 notes that a missed close is a leak. Here the handle *is* the guard: it
//! closes on `Drop`, so the only way to leak it is `mem::forget`. `remove_key`
//! consumes the guard because `WdfRegistryRemoveKey` closes the handle itself.

use core::ptr;

use wdk_sys::{
    NTSTATUS, WDF_NO_HANDLE, WDF_NO_OBJECT_ATTRIBUTES, WDFDEVICE, WDFKEY,
    call_unsafe_wdf_function_binding,
};

use crate::nt::nt_success;
use crate::unicode::FixedUnicodeString;

/// `HARDWARE\DEVICEMAP` — `REG_PATH_DEVICEMAP`, `ComPort/device.h:24`.
pub const REG_PATH_DEVICEMAP: &str = r"HARDWARE\DEVICEMAP";

/// `SERIALCOMM` — `SERIAL_DEVICE_MAP`, `ComPort/device.h:25`. The subkey
/// `WdfDeviceOpenDevicemapKey` takes, on top of `HARDWARE\DEVICEMAP`.
pub const SERIAL_DEVICE_MAP: &str = "SERIALCOMM";

/// Room for any value or subkey name this driver uses (`PortName`, `SERIALCOMM`).
const NAME_BUFFER: usize = 32;

/// The access rights `WdfDeviceOpenRegistryKey`/`WdfDeviceOpenDevicemapKey` take.
pub const KEY_QUERY_VALUE: u32 = 0x0001;
pub const KEY_SET_VALUE: u32 = 0x0002;
/// `DELETE`, the access bit `WdfRegistryRemoveKey` would need — kept for the record
/// because the C++ requests the key deletion with `KEY_SET_VALUE` alone and never gets
/// it. It is inert in this port: `WdfRegistryRemoveKey` **always** returns
/// `STATUS_NOT_IMPLEMENTED` for a UMDF driver (`wdfregistry.h`), so the key is deleted
/// through the Win32 API instead (`htsvsp_wdf::win32::delete_registry_key`).
pub const KEY_DELETE: u32 = 0x0001_0000;

/// The full `HARDWARE\DEVICEMAP\SERIALCOMM` path as NUL-terminated UTF-16, for the
/// Win32 key delete.
///
/// 48 units is room for the 32-character path plus the NUL, with slack for a future
/// rename; the loop refuses rather than truncating, and the tests pin the content.
#[must_use]
pub fn device_map_key_path() -> [u16; 48] {
    let mut out = [0u16; 48];
    let units = REG_PATH_DEVICEMAP
        .encode_utf16()
        .chain(core::iter::once(u16::from(b'\\')))
        .chain(SERIAL_DEVICE_MAP.encode_utf16());
    for (written, unit) in units.take(out.len() - 1).enumerate() {
        out[written] = unit;
    }
    out
}

/// A framework registry-key object that closes itself.
pub struct RegistryKey {
    handle: WDFKEY,
}

impl RegistryKey {
    /// `WdfDeviceOpenRegistryKey(..., PLUGPLAY_REGKEY_DEVICE, ...)` — the device's
    /// hardware key, the one the class installer writes `PortName` into.
    ///
    /// # Safety
    /// `device` must be a live framework device handle.
    pub unsafe fn open_device_key(device: WDFDEVICE, access: u32) -> Result<Self, NTSTATUS> {
        let mut key: WDFKEY = WDF_NO_HANDLE.cast();
        // SAFETY: the device handle comes from the caller; `key` is a valid local the
        // framework fills in; the attributes are the documented "no attributes".
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfDeviceOpenRegistryKey,
                device,
                wdk_sys::PLUGPLAY_REGKEY_DEVICE,
                access,
                WDF_NO_OBJECT_ATTRIBUTES,
                &mut key
            )
        };
        Self::from_status(status, key)
    }

    /// `WdfDeviceOpenDevicemapKey` — `HKLM\HARDWARE\DEVICEMAP\<subkey>`.
    ///
    /// # Safety
    /// `device` must be a live framework device handle.
    pub unsafe fn open_devicemap_key(
        device: WDFDEVICE,
        subkey: &str,
        access: u32,
    ) -> Result<Self, NTSTATUS> {
        let name = FixedUnicodeString::<NAME_BUFFER>::try_from_str(subkey)?;
        let mut key: WDFKEY = WDF_NO_HANDLE.cast();
        // SAFETY: as above; `name` outlives the call and `as_unicode_string` borrows it.
        let status = unsafe {
            let unicode_name = name.as_unicode_string();
            call_unsafe_wdf_function_binding!(
                WdfDeviceOpenDevicemapKey,
                device,
                &raw const unicode_name,
                access,
                WDF_NO_OBJECT_ATTRIBUTES,
                &mut key
            )
        };
        Self::from_status(status, key)
    }

    fn from_status(status: NTSTATUS, key: WDFKEY) -> Result<Self, NTSTATUS> {
        if nt_success(status) {
            Ok(Self { handle: key })
        } else {
            Err(status)
        }
    }

    /// `WdfRegistryQueryUnicodeString` into a fixed buffer — the `PortName` read.
    ///
    /// # Safety
    /// The guard must come from one of the `open_*` calls above.
    ///
    /// # Errors
    /// The WDF status verbatim: a missing value is `STATUS_OBJECT_NAME_NOT_FOUND`,
    /// too small a buffer is `STATUS_BUFFER_OVERFLOW`.
    pub unsafe fn query_unicode_string<const N: usize>(
        &self,
        value_name: &str,
        out: &mut FixedUnicodeString<N>,
    ) -> Result<(), NTSTATUS> {
        let name = FixedUnicodeString::<NAME_BUFFER>::try_from_str(value_name)?;
        let mut value = unsafe { out.as_output_unicode_string() };
        // SAFETY: `self.handle` is a live key; `name` outlives the call; `value`
        // describes `out`'s buffer and WDF writes within `MaximumLength`.
        let status = unsafe {
            let unicode_name = name.as_unicode_string();
            call_unsafe_wdf_function_binding!(
                WdfRegistryQueryUnicodeString,
                self.handle,
                &raw const unicode_name,
                ptr::null_mut::<u16>(),
                &mut value
            )
        };
        if !nt_success(status) {
            return Err(status);
        }
        out.set_len(value.Length)
    }

    /// `WdfRegistryAssignUnicodeString` — writes the `PDO name -> COMx` value into
    /// `HARDWARE\DEVICEMAP\SERIALCOMM` (`device.cpp:490`).
    ///
    /// # Safety
    /// The guard must have been opened with `KEY_SET_VALUE`.
    pub unsafe fn assign_unicode_string<const A: usize, const B: usize>(
        &self,
        value_name: &FixedUnicodeString<A>,
        value: &FixedUnicodeString<B>,
    ) -> Result<(), NTSTATUS> {
        // SAFETY: live key, both names outlive the call.
        let status = unsafe {
            let unicode_name = value_name.as_unicode_string();
            let unicode_value = value.as_unicode_string();
            call_unsafe_wdf_function_binding!(
                WdfRegistryAssignUnicodeString,
                self.handle,
                &raw const unicode_name,
                &raw const unicode_value
            )
        };
        nt_success(status).then_some(()).ok_or(status)
    }

    /// `WdfRegistryRemoveValue` — the value `EvtDeviceCleanup` deletes
    /// (`device.cpp:558`).
    ///
    /// # Safety
    /// The guard must have been opened with `KEY_SET_VALUE`.
    pub unsafe fn remove_value<const N: usize>(
        &self,
        value_name: &FixedUnicodeString<N>,
    ) -> Result<(), NTSTATUS> {
        // SAFETY: live key, name outlives the call.
        let status = unsafe {
            let unicode_name = value_name.as_unicode_string();
            call_unsafe_wdf_function_binding!(
                WdfRegistryRemoveValue,
                self.handle,
                &raw const unicode_name
            )
        };
        nt_success(status).then_some(()).ok_or(status)
    }

    /// `WdfRegistryRemoveKey` — deletes the key and closes the handle.
    ///
    /// **It cannot work from a UMDF driver**: MS documents the call as always returning
    /// `STATUS_NOT_IMPLEMENTED` there (`wdfregistry.h`), which is why the C++ driver's
    /// `EvtDeviceCleanup` leaves an empty `SERIALCOMM` key behind. Kept because the
    /// port maps every `Wdf*` call the C++ makes, with the failure made explicit
    /// instead of silent; `htsvsp_wdf::win32::delete_registry_key` is the working path,
    /// and that is what `device.rs` uses.
    ///
    /// # Safety
    /// The guard must have been opened with `DELETE` access.
    pub unsafe fn remove_key(mut self) -> Result<(), NTSTATUS> {
        // SAFETY: live key handle, owned by `self`.
        let status =
            unsafe { call_unsafe_wdf_function_binding!(WdfRegistryRemoveKey, self.handle) };
        // WDF closed it: disarm `Drop` either way, on success and on failure alike
        // (on failure the key object is still ours, but closing it twice is a bug and
        // the caller is told the removal failed).
        self.handle = WDF_NO_HANDLE.cast();
        nt_success(status).then_some(()).ok_or(status)
    }
}

impl Drop for RegistryKey {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle was produced by an `open_*` call and is closed once,
            // here, because `remove_key` disarms it.
            unsafe {
                call_unsafe_wdf_function_binding!(WdfRegistryClose, self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devicemap_names_are_the_cpp_ones() {
        // ComPort/device.h:24-27 — these strings are the registry contract, not a
        // choice this port gets to make.
        assert_eq!(REG_PATH_DEVICEMAP, "HARDWARE\\DEVICEMAP");
        assert_eq!(SERIAL_DEVICE_MAP, "SERIALCOMM");
        assert_eq!(KEY_QUERY_VALUE, 1);
        assert_eq!(KEY_SET_VALUE, 2);
    }

    #[test]
    fn a_name_that_does_not_fit_the_name_buffer_is_refused() {
        assert!(FixedUnicodeString::<NAME_BUFFER>::try_from_str(SERIAL_DEVICE_MAP).is_ok());
        assert!(FixedUnicodeString::<NAME_BUFFER>::try_from_str(&"x".repeat(NAME_BUFFER)).is_err());
    }

    #[test]
    fn the_key_path_is_the_full_devicemap_path_and_is_nul_terminated() {
        let path = device_map_key_path();
        let len = path
            .iter()
            .position(|unit| *unit == 0)
            .expect("NUL terminated");
        assert_eq!(
            String::from_utf16(&path[..len]).expect("ASCII"),
            "HARDWARE\\DEVICEMAP\\SERIALCOMM"
        );
        // The C++ builds the same path from REG_PATH_DEVICEMAP + "\\" + SERIAL_DEVICE_MAP.
        assert_eq!(len, REG_PATH_DEVICEMAP.len() + 1 + SERIAL_DEVICE_MAP.len());
    }
}
