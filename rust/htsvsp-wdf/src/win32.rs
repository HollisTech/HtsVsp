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
