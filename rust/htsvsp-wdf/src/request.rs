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
    NTSTATUS, PFN_WDF_REQUEST_CANCEL, WDF_NO_HANDLE, WDFFILEOBJECT, WDFMEMORY, WDFQUEUE,
    WDFREQUEST, call_unsafe_wdf_function_binding,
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

    /// `WdfRequestCompleteWithInformation` (`network.cpp:341`): finish the request and
    /// report how many bytes moved.
    ///
    /// # Safety
    /// As [`Request::complete`]; `information` is reported verbatim to the caller.
    pub unsafe fn complete_with_information(self, status: NTSTATUS, information: usize) {
        // SAFETY: as `complete`, with the byte count as `ULONG_PTR`.
        unsafe {
            call_unsafe_wdf_function_binding!(
                WdfRequestCompleteWithInformation,
                self.handle,
                status,
                information as u64
            )
        };
    }

    /// The file object the request arrived on (`WdfRequestGetFileObject`), which is what
    /// `EvtFileCleanup` matches against.
    #[must_use]
    pub fn file_object(&self) -> WDFFILEOBJECT {
        // SAFETY: a request that is live and not yet completed always has a file object.
        unsafe {
            (call_unsafe_wdf_function_binding!(WdfRequestGetFileObject, self.handle))
                as WDFFILEOBJECT
        }
    }

    /// `WdfRequestRetrieveOutputBuffer(Request, Length, …)` (`queue.cpp:786`): the
    /// caller's output buffer, for a read that will fill it from the socket.
    ///
    /// The pointer is valid until the request is completed, which is exactly how long
    /// the read path holds it. `Length` is required to fit, so a short buffer is refused
    /// here rather than truncated later.
    ///
    /// # Safety
    /// The request must be live and must not be in a manual queue when the pointer is
    /// used.
    pub unsafe fn output_buffer(&mut self, length: usize) -> Result<(*mut u8, usize), NTSTATUS> {
        let mut buffer: *mut core::ffi::c_void = core::ptr::null_mut();
        let mut buffer_length: usize = 0;
        // SAFETY: live request; both out-parameters are live locals.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfRequestRetrieveOutputBuffer,
                self.handle,
                length,
                &mut buffer,
                &mut buffer_length
            )
        };
        if !nt_success(status) {
            return Err(status);
        }
        Ok((buffer.cast::<u8>(), buffer_length))
    }

    /// `WdfRequestRetrieveInputMemory` + `WdfMemoryGetBuffer` (`queue.cpp:717-728`): the
    /// caller's input buffer, **without copying it**, for a write that goes straight to
    /// the socket.
    ///
    /// # Safety
    /// The request must be live and must not be in a manual queue; the slice is only valid
    /// for as long as the request is the caller's.
    pub unsafe fn input_buffer(&mut self) -> Result<(*const u8, usize), NTSTATUS> {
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
            return Err(status);
        }
        let mut length: usize = 0;
        // SAFETY: `memory` belongs to this live request; the length out-parameter is a
        // live local.
        let buffer =
            unsafe { call_unsafe_wdf_function_binding!(WdfMemoryGetBuffer, memory, &mut length) };
        Ok((buffer.cast::<u8>().cast_const(), length))
    }

    /// `WdfRequestMarkCancelableEx` (`network.cpp:774`): let user mode cancel the
    /// request, which calls `evt`.
    ///
    /// `STATUS_CANCELLED` means the request was **already** cancelled before it could be
    /// marked, so `evt` will not run and the caller must complete the request itself —
    /// the C++'s `if (!NT_SUCCESS(status)) { WdfRequestComplete(...); }` branch.
    ///
    /// # Safety
    /// The request must be live and owned by the caller, and `evt` must have the
    /// framework's `EVT_WDF_REQUEST_CANCEL` signature.
    pub unsafe fn mark_cancelable(&mut self, evt: PFN_WDF_REQUEST_CANCEL) -> NTSTATUS {
        // SAFETY: the caller's contract.
        unsafe { call_unsafe_wdf_function_binding!(WdfRequestMarkCancelableEx, self.handle, evt) }
    }

    /// `WdfRequestUnmarkCancelable` (`network.cpp:808`): take the request back.
    ///
    /// `STATUS_CANCELLED` means the cancel callback has run (or is about to) and the
    /// request is no longer the caller's to complete — the framework hands it to the
    /// cancel path. The C++ ignored this status and completed anyway; the port honours
    /// it, which is what makes "exactly one completion" true under the 1,000-iteration
    /// cancel test (PLAN.md M5).
    ///
    /// # Safety
    /// The request must be live and currently marked cancelable.
    pub unsafe fn unmark_cancelable(&mut self) -> NTSTATUS {
        // SAFETY: the caller's contract.
        unsafe { call_unsafe_wdf_function_binding!(WdfRequestUnmarkCancelable, self.handle) }
    }

    /// Give up the wrapper **without** completing the request.
    ///
    /// The read path needs this: it takes the handle out of a manual queue, parks it in an
    /// atomic slot and only later completes it (from the thread, the cancel path or the
    /// teardown). `Request` has no `Drop`, so this is a statement of intent rather than a
    /// behaviour — but it is the honest name for "the slot owns it now", and `mem::forget`
    /// inline at four call sites would read as an oversight.
    #[allow(clippy::forget_non_drop, clippy::mem_forget)]
    pub fn leak(self) {
        core::mem::forget(self);
    }

    /// The raw handle again, without consuming the wrapper — for the read-path slot that
    /// the cancel callback and the read thread arbitrate with an atomic exchange.
    #[must_use]
    pub fn handle(&self) -> WDFREQUEST {
        self.handle
    }
}

/// The status a request that could not be wrapped reports — never reached in
/// practice, because the framework does not present a null request.
pub const INVALID_REQUEST: NTSTATUS = STATUS_INVALID_PARAMETER;
