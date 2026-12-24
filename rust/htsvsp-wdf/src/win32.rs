//! The three Win32 event calls the device owns, bound by hand.
//!
//! `wdk-sys` does not expose `kernel32` for a UMDF driver build (the M1 spike hit the
//! same wall and bound Winsock the same way), so the raw signatures live here — the
//! crate that holds every `unsafe` the port cannot avoid (PLAN.md R2).
//!
//! Deliberately *not* an RAII guard: the handles live inside the device context, whose
//! memory is freed by the framework when the device object is deleted, so a `Drop`
//! implementation would never run and would suggest a guarantee that does not exist.
//! `EvtDeviceCleanup` closes them explicitly, as the C++ does.

use wdk_sys::{BOOL, HANDLE};

/// `CreateEventW` with no security attributes and no name.
///
/// # Safety
/// The returned handle must be closed with [`close_handle`] exactly once.
pub unsafe fn create_event(manual_reset: bool) -> Option<HANDLE> {
    // SAFETY: null attributes and a null name are the documented "anonymous,
    // default-security" form.
    let handle = unsafe {
        CreateEventW(
            core::ptr::null(),
            BOOL::from(manual_reset),
            BOOL::from(false),
            core::ptr::null(),
        )
    };
    (!handle.is_null()).then_some(handle)
}

/// `SetEvent`.
///
/// # Safety
/// `event` must be a live event handle created by [`create_event`].
pub unsafe fn set_event(event: HANDLE) -> bool {
    // SAFETY: the caller guarantees a live event handle.
    unsafe { SetEvent(event) != 0 }
}

/// `CloseHandle`.
///
/// # Safety
/// `handle` must be a live handle this driver owns, and it must not be used again.
pub unsafe fn close_handle(handle: HANDLE) -> bool {
    // SAFETY: the caller guarantees ownership and that it is closed once.
    unsafe { CloseHandle(handle) != 0 }
}

/// `HKEY_LOCAL_MACHINE`, the predefined root (`HKEY`)0x80000002.
pub const HKEY_LOCAL_MACHINE: *mut core::ffi::c_void =
    0x8000_0002u32 as usize as *mut core::ffi::c_void;
/// `KEY_WOW64_64KEY`, so the delete lands in the 64-bit view of the hive.
pub const KEY_WOW64_64KEY: u32 = 0x0100;
/// `ERROR_FILE_NOT_FOUND`: already gone, which is the state the caller wants.
pub const ERROR_FILE_NOT_FOUND: i32 = 2;

/// Delete a key under `HKEY_LOCAL_MACHINE`, by full path.
///
/// This exists because **`WdfRegistryRemoveKey` cannot work from a UMDF driver**: MS
/// documents that the call "always returns STATUS_NOT_IMPLEMENTED" for UMDF and that a
/// UMDF driver must use `WdfRegistryClose` instead
/// (`wdfregistry.h`, WdfRegistryRemoveKey remarks). That is a real defect in the
/// shipping driver, not a port choice: its `EvtDeviceCleanup` asks WDF to delete
/// `HARDWARE\DEVICEMAP\SERIALCOMM` and the empty key survives every uninstall
/// (measured on w11test, 2026-12-23). A UMDF driver runs inside `WUDFHost.exe` as
/// SYSTEM, so the Win32 registry API is available and is the supported route.
///
/// # Safety
/// `path` must be a NUL-terminated UTF-16 string naming a key under `root`.
pub unsafe fn delete_registry_key(root: *mut core::ffi::c_void, path: &[u16]) -> Result<(), i32> {
    // SAFETY: the caller passes a live root handle and a NUL-terminated path.
    let status = unsafe { RegDeleteKeyExW(root, path.as_ptr(), KEY_WOW64_64KEY, 0) };
    if status == 0 || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(status)
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const core::ffi::c_void,
        manual_reset: BOOL,
        initial_state: BOOL,
        name: *const u16,
    ) -> HANDLE;
    fn SetEvent(event: HANDLE) -> BOOL;
    fn CloseHandle(object: HANDLE) -> BOOL;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegDeleteKeyExW(
        key: *mut core::ffi::c_void,
        sub_key: *const u16,
        access: u32,
        reserved: u32,
    ) -> i32;
}
