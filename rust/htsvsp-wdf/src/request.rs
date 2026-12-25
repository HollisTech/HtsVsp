//! One WDF request, owned.
//!
//! Maps the request handling in `ComPort/queue.cpp` (`RequestCopyToBuffer`,
//! `RequestCopyFromBuffer`, the completions and the manual-queue forward). The
//! C++ passes a bare `WDFREQUEST` around and relies on comments to remember who
//! owns it; here the handle is wrapped in a type that is **consumed** by
//! completion or forwarding, so a double completion is a compile error rather
//! than a bugcheck (PLAN.md §2.1, the "whoever holds it owns it" rule, and §5
//! decision #10).
//!
//! The two buffer calls are named from the *driver's* point of view and each
//! names the C++ function it reproduces, because their C++ names read backwards
//! (`RequestCopyFromBuffer` copies *into* the caller's output buffer):
//!
//! | here | `ComPort/queue.cpp` | direction |
//! |---|---|---|
//! | [`Request::read_input`] | `RequestCopyToBuffer` (`:290`) | caller's input → driver |
//! | [`Request::write_output`] | `RequestCopyFromBuffer` (`:260`) | driver → caller's output |
//!
//! Both go through `WdfRequestRetrieve*Memory` + `WdfMemoryCopy*`, not
//! `…Retrieve*Buffer`, because the statuses differ and the golden transcript
//! records them: a legacy 88-byte `IOCTL_HTSVSP_REPORT` buffer gets
//! `STATUS_INVALID_BUFFER_SIZE` from `WdfMemoryCopyFromBuffer`, and a missing
//! input buffer gets `STATUS_BUFFER_TOO_SMALL` from `WdfRequestRetrieveInputMemory`
//! (`docs/rust-conversion/parity/baseline-ioctl.json`).

use core::ffi::c_void;

use wdk_sys::{
    NTSTATUS, WDF_NO_HANDLE, WDFMEMORY, WDFQUEUE, WDFREQUEST, call_unsafe_wdf_function_binding,
};

use crate::nt::{STATUS_INVALID_PARAMETER, nt_success};

/// A request this driver owns.
///
/// There is deliberately no `Drop`: a request that is neither completed nor
/// forwarded is dropped on the floor, exactly as in the C++ — the difference is
/// that reaching that state now takes an explicit `mem::forget`, not a missing
/// `break`.
pub struct Request {
    handle: WDFREQUEST,
}

impl Request {
    /// Take ownership of `handle`.
    ///
    /// # Safety
    /// `handle` must be a live request the framework has handed to this driver and
    /// that no other code will complete or forward.
    #[must_use]
    pub unsafe fn from_raw(handle: WDFREQUEST) -> Option<Self> {
        (!handle.is_null()).then_some(Self { handle })
    }

    /// The raw handle, for the calls that need it back (a forward target, a trace).
    #[must_use]
    pub fn raw(&self) -> WDFREQUEST {
        self.handle
    }

    /// `RequestCopyToBuffer` (`queue.cpp:290`): copy the caller's input buffer into
    /// `dst`.
    ///
    /// Returns the copy's status; on failure `dst` is unspecified, which is why
    /// every caller either commits on success or passes a zeroed local — the C++
    /// `SET_LOGLEVEL` quirk (a failed copy still applies the zeroed value) depends
    /// on that.
    ///
    /// # Safety
    /// The request must be live and must not be in a manual queue.
    pub unsafe fn read_input(&mut self, dst: &mut [u8]) -> NTSTATUS {
        let mut memory: WDFMEMORY = WDF_NO_HANDLE.cast();
        // SAFETY: live request; `memory` starts null and the call fills it.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfRequestRetrieveInputMemory,
                self.handle,
                &mut memory
            )
        };
        if !nt_success(status) {
            return status;
        }
        // SAFETY: `memory` was just retrieved from this live request, and `dst` is a
        // live slice whose length is passed alongside.
        unsafe {
            call_unsafe_wdf_function_binding!(
                WdfMemoryCopyToBuffer,
                memory,
                0usize,
                dst.as_mut_ptr().cast::<c_void>(),
                dst.len()
            )
        }
    }

    /// `RequestCopyFromBuffer` (`queue.cpp:260`): copy `src` into the caller's output
    /// buffer and, on success, report the byte count as the request's information.
    ///
    /// # Safety
    /// The request must be live and must not be in a manual queue.
    pub unsafe fn write_output(&mut self, src: &[u8]) -> NTSTATUS {
        let mut memory: WDFMEMORY = WDF_NO_HANDLE.cast();
        // SAFETY: live request; `memory` starts null and the call fills it.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfRequestRetrieveOutputMemory,
                self.handle,
                &mut memory
            )
        };
        if !nt_success(status) {
            return status;
        }
        // SAFETY: `memory` was just retrieved from this live request; `src` is a live
        // slice whose length bounds the copy.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfMemoryCopyFromBuffer,
                memory,
                0usize,
                src.as_ptr().cast::<c_void>().cast_mut(),
                src.len()
            )
        };
        if !nt_success(status) {
            // The C++ leaves Information unset on a failed copy, and the transcript
            // records `information = 0` for that case.
            return status;
        }
        // SAFETY: the copy succeeded, so the whole of `src` reached the caller.
        unsafe {
            call_unsafe_wdf_function_binding!(
                WdfRequestSetInformation,
                self.handle,
                src.len() as u64
            );
        }
        0
    }

    /// `WdfRequestForwardToIoQueue` (`queue.cpp:623`): park the request in `queue`.
    ///
    /// Consumes the request — after a successful forward the driver must not touch
    /// it again — and hands it back on failure so the caller can complete it, which
    /// is the C++ error path.
    ///
    /// # Safety
    /// `queue` must be a live manual queue owned by this device.
    pub unsafe fn forward_to(self, queue: WDFQUEUE) -> Result<(), (Self, NTSTATUS)> {
        // SAFETY: live request, live queue, both owned by this driver.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(WdfRequestForwardToIoQueue, self.handle, queue)
        };
        if nt_success(status) {
            Ok(())
        } else {
            Err((self, status))
        }
    }

    /// `WdfRequestComplete` (`queue.cpp:698`): finish the request with `status`.
    ///
    /// # Safety
    /// The request must be live and owned by the caller; it is completed exactly once
    /// here and the handle is not used again.
    pub unsafe fn complete(self, status: NTSTATUS) {
        // SAFETY: the caller owns the request (the type enforces it) and completes it
        // exactly once.
        unsafe { call_unsafe_wdf_function_binding!(WdfRequestComplete, self.handle, status) };
    }
}

/// The status a request that could not be wrapped reports — never reached in
/// practice, because the framework does not present a null request.
pub const INVALID_REQUEST: NTSTATUS = STATUS_INVALID_PARAMETER;
