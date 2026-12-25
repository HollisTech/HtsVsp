//! The queues, the read/write callbacks and the drains — `QueueCreate` and the
//! request paths of `ComPort/queue.cpp`.
//!
//! Three queues, as the C++ creates (`queue.cpp:63-177`):
//!
//! * the default parallel queue, whose callback takes the device from the queue itself
//!   (`WdfIoQueueGetDevice`) instead of from a context field;
//! * the **read** manual queue, with `WdfIoQueueReadyNotify` so the reader thread wakes
//!   when a read is parked instead of polling (`queue.cpp:114-141`);
//! * the wait-mask manual queue, whose handle the device context owns, because
//!   `IOCTL_SERIAL_WAIT_ON_MASK` and `…SET_WAIT_MASK` are the only two callers.
//!
//! `QUEUE_CONTEXT` is gone: the three queue handles live on the device context, and the
//! per-request state the reader thread needs — the caller's buffer, its length, how many
//! bytes are in it so far, the wait count — lives in [`RequestContext`], which is what
//! the C++ `REQUEST_CONTEXT` held minus the `WDF_REQUEST_PARAMETERS` copy nobody read.
//!
//! Ownership of a read is the one rule worth stating: `EvtIoRead` validates and forwards
//! it, the reader thread retrieves it and owns it, and **exactly one** place completes it
//! — `complete_current_request`, whose atomic exchange is what makes the 1,000-iteration
//! cancel test a property and not a hope. The cancel callback only signals, deliberately:
//! see [`evt_read_request_cancel`].

use core::sync::atomic::Ordering;

use htsvsp_abi::{HTS_VSP_TRANSPORT_CLIENT_DOWN, HTS_VSP_TRANSPORT_NONE};
use htsvsp_wdf::nt::{
    STATUS_CANCELLED, STATUS_DEVICE_NOT_CONNECTED, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use htsvsp_wdf::queue as wdf_queue;
use htsvsp_wdf::request::Request;
use htsvsp_wdf::win32::set_event;
use wdk_sys::{
    HANDLE, NTSTATUS, ULONG, WDFDEVICE, WDFFILEOBJECT, WDFQUEUE, WDFREQUEST,
    call_unsafe_wdf_function_binding,
};

use crate::device::DEVICE_CONTEXT;
use crate::device::DeviceContext;
use crate::ioctl;
use crate::network;

/// `ComPort/queue.h`'s `REQUEST_CONTEXT`: what the reader thread needs to know about the
/// read it is serving.
///
/// `#[repr(C)]` because the framework allocates the storage as raw bytes. The buffer
/// pointer is the C++ `requestContext->Buffer`: `WdfRequestRetrieveOutputBuffer`'s answer,
/// valid until the request is completed, which is exactly how long it is held.
#[repr(C)]
pub struct RequestContext {
    /// `requestContext->Buffer` — the caller's output buffer.
    pub(crate) buffer: *mut u8,
    /// `requestContext->Length` — the length the caller asked for.
    pub(crate) length: u32,
    /// `requestContext->Information` — bytes received into `buffer` so far.
    pub(crate) information: u32,
    /// `requestContext->WaitTimeouts` — how many 500 ms waits this read has served.
    pub(crate) wait_timeouts: u32,
    /// The cancel event, so the cancel callback can signal without a device lookup.
    pub(crate) cancel_event: HANDLE,
}

htsvsp_wdf::wdf_declare_context_type!(pub static REQUEST_CONTEXT: RequestContext);

impl RequestContext {
    fn zeroed(cancel_event: HANDLE) -> Self {
        Self {
            buffer: core::ptr::null_mut(),
            length: 0,
            information: 0,
            wait_timeouts: 0,
            cancel_event,
        }
    }

    /// The caller's buffer and its length, as a mutable slice, or `None` when the request
    /// asked for nothing.
    pub(crate) fn buffer_mut(&mut self) -> &mut [u8] {
        if self.buffer.is_null() {
            return &mut [];
        }
        // SAFETY: the pointer came from `WdfRequestRetrieveOutputBuffer` with `length` as
        // the required size, and it stays valid until the request completes — which is
        // after the read path has finished with it.
        unsafe { core::slice::from_raw_parts_mut(self.buffer, self.length as usize) }
    }

    pub(crate) fn information(&self) -> usize {
        self.information as usize
    }
}

/// The request context of `request`, or `None` when the request was created without it.
///
/// # Safety
/// `request` must be a live request object.
pub unsafe fn request_context(request: WDFREQUEST) -> Option<*mut RequestContext> {
    // SAFETY: the caller's contract; the pointer is the framework's context storage,
    // valid until the request is deleted.
    let context = unsafe { REQUEST_CONTEXT.get_raw(request.cast()) };
    (!context.is_null()).then_some(context)
}

/// `QueueCreate` (`queue.cpp:63`): the default queue, the read queue and the wait-mask
/// queue.
///
/// # Safety
/// `device` must be live and its context initialised.
pub unsafe fn create(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: live device, and each callback has the framework's signature for its slot.
    let default_queue = match unsafe {
        wdf_queue::create_default_parallel(
            device,
            Some(evt_io_read),
            Some(evt_io_write),
            Some(evt_io_device_control),
        )
    } {
        Ok(queue) => queue,
        Err(status) => return status,
    };

    // The default queue's handle is kept only for the trace line; WDF owns it.
    let _ = default_queue;

    // SAFETY: as above.
    let wait_mask_queue = match unsafe { wdf_queue::create_manual(device) } {
        Ok(queue) => queue,
        Err(status) => return status,
    };

    // SAFETY: the ready notification is the read queue's wakeup; the context is unused
    // because the callback takes the device from the queue, so null is honest.
    let read_queue = match unsafe {
        wdf_queue::create_manual_with_ready(
            device,
            Some(evt_read_queue_ready),
            core::ptr::null_mut(),
        )
    } {
        Ok(queue) => queue,
        Err(status) => return status,
    };

    // SAFETY: the context exists for the whole life of the device and no other callback
    // runs during EvtDeviceAdd.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    context.set_queues(read_queue, wait_mask_queue);

    STATUS_SUCCESS
}

/// `EvtReadQueueReady` (`queue.cpp:32`): a read was parked — wake the reader thread.
///
/// # Safety
/// Called by the framework with a live queue.
unsafe extern "C" fn evt_read_queue_ready(queue: WDFQUEUE, _context: wdk_sys::WDFCONTEXT) {
    // SAFETY: the queue that dispatched this notification belongs to this driver's device.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue) } as WDFDEVICE;
    // SAFETY: the device context is live for the duration of a queue callback.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return;
    };
    context
        .stats
        .read_queue_events
        .fetch_add(1, Ordering::SeqCst);
    let event = context.read_queue_event();
    if !event.is_null() {
        // SAFETY: the event is created in `create_thread_primitives` and closed only in
        // `evt_device_cleanup`.
        unsafe { set_event(event) };
    }
}

/// `EvtIoDeviceControl` (`queue.cpp:376`): hand the request and the device context to the
/// IOCTL table.
///
/// # Safety
/// Called by the framework with a live queue and a request this driver owns.
unsafe extern "C" fn evt_io_device_control(
    queue: WDFQUEUE,
    request: WDFREQUEST,
    _output_buffer_length: usize,
    _input_buffer_length: usize,
    ioctl_code: ULONG,
) {
    // SAFETY: the queue that dispatched this request is a live object whose parent is the
    // device this driver created.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue) } as WDFDEVICE;

    // SAFETY: the device's context is live for the duration of a queue callback, and this
    // is the only handler that can be running for it (device synchronization scope
    // serialises every callback of this device, as the C++ relies on).
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        // SAFETY: the framework handed us the request and nothing else owns it.
        if let Some(request) = unsafe { Request::from_raw(request) } {
            // SAFETY: as above; completing is the only way its IRP ever finishes.
            unsafe { request.complete(STATUS_INVALID_PARAMETER) }
        }
        return;
    };

    // SAFETY: the framework handed us this request and no other code holds it.
    let Some(request) = (unsafe { Request::from_raw(request) }) else {
        return;
    };

    // SAFETY: both are live; `dispatch` consumes the request and completes or parks it.
    unsafe { ioctl::dispatch(request, context, ioctl_code) }
}

/// `EvtIoRead` (`queue.cpp:742`): validate the caller's buffer and park the read.
///
/// The fail-fast rule is F8's and it is kept: a port with no transport and no prospect of
/// one completes the read with `STATUS_DEVICE_NOT_CONNECTED` instead of leaving it pending
/// until the handle closes.
///
/// # Safety
/// Called by the framework with a live queue and a request this driver owns.
unsafe extern "C" fn evt_io_read(queue: WDFQUEUE, request: WDFREQUEST, length: usize) {
    // SAFETY: as `evt_io_device_control`.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue) } as WDFDEVICE;
    // SAFETY: as above.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        if let Some(request) = unsafe { Request::from_raw(request) } {
            unsafe { request.complete(STATUS_INVALID_PARAMETER) }
        }
        return;
    };
    // SAFETY: the framework handed us this request and nobody else holds it.
    let Some(mut owned) = (unsafe { Request::from_raw(request) }) else {
        return;
    };

    let transport = context.transport_state();
    if transport == HTS_VSP_TRANSPORT_NONE || transport == HTS_VSP_TRANSPORT_CLIENT_DOWN {
        context
            .stats
            .reads_no_transport
            .fetch_add(1, Ordering::SeqCst);
        crate::trace!("read request {request:p} failed fast: no transport (state {transport})");
        // SAFETY: the caller's contract.
        unsafe { owned.complete(STATUS_DEVICE_NOT_CONNECTED) };
        return;
    }

    // SAFETY: the request is live and carries `REQUEST_CONTEXT` (set on the device init).
    let Some(request_context) = (unsafe { request_context(request) }) else {
        // SAFETY: as above.
        unsafe { owned.complete(STATUS_INVALID_PARAMETER) };
        return;
    };
    // SAFETY: the framework's per-request storage; this is the only writer before the
    // request is forwarded.
    unsafe { *request_context = RequestContext::zeroed(context.cancel_event()) };

    // `WdfRequestRetrieveOutputBuffer(Request, Length, …)`: the caller's buffer must hold
    // the whole length, which is what makes the read path's `recv` bounds safe.
    // SAFETY: live request, owned by us.
    match unsafe { owned.output_buffer(length) } {
        Ok((buffer, _actual)) => {
            // SAFETY: as above.
            unsafe {
                (*request_context).buffer = buffer;
                (*request_context).length = length as u32;
            }
        }
        Err(status) => {
            crate::trace!("read request {request:p}: output buffer unavailable {status:#x}");
            // SAFETY: the caller's contract.
            unsafe { owned.complete(status) };
            return;
        }
    }

    // SAFETY: the read queue is a live manual queue owned by this device.
    match unsafe { owned.forward_to(context.read_queue()) } {
        Ok(()) => {
            crate::trace_at!(
                crate::TRACE_LEVEL_VERBOSE,
                "read request {request:p} queued (length {length})"
            );
        }
        Err((owned, status)) => {
            crate::trace!("read request {request:p}: forward failed {status:#x}");
            // SAFETY: the forward handed the request back, so we still own it.
            unsafe { owned.complete(status) };
        }
    }
}

/// `EvtIoWrite` (`queue.cpp:702`): straight to the socket, then complete.
///
/// Two departures from the C++, both recorded as deviations in PLAN.md M5:
///
/// * the input buffer is not copied into a local first — `WdfMemoryGetBuffer` gives the
///   pointer the C++ also uses, so a 10 MB write costs no extra copy;
/// * a write whose input memory cannot be retrieved is **completed** with the retrieval
///   status. The C++ returns without completing, which leaves the IRP pending for ever;
///   a well-formed client never reaches it (the framework does not dispatch zero-length
///   writes), so no observable behaviour changes.
///
/// # Safety
/// Called by the framework with a live queue and a request this driver owns.
unsafe extern "C" fn evt_io_write(queue: WDFQUEUE, request: WDFREQUEST, length: usize) {
    // SAFETY: as `evt_io_device_control`.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue) } as WDFDEVICE;
    // SAFETY: as above.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        if let Some(request) = unsafe { Request::from_raw(request) } {
            unsafe { request.complete(STATUS_INVALID_PARAMETER) }
        }
        return;
    };
    // SAFETY: the framework handed us this request and nobody else holds it.
    let Some(mut owned) = (unsafe { Request::from_raw(request) }) else {
        return;
    };

    // SAFETY: live request, owned by us.
    match unsafe { owned.input_buffer() } {
        Ok((buffer, buffer_length)) => {
            // SAFETY: the request's input memory describes `buffer_length` live bytes.
            let bytes = unsafe { core::slice::from_raw_parts(buffer, buffer_length) };
            // SAFETY: the device context is live and only reads the socket handle and the
            // counter inside.
            let result = unsafe { network::client::send(&*context, bytes) };
            if result != 0 {
                crate::trace!("WinSockSend error {result:#x} (length {length})");
            }
            // The C++ completes every write with `Length` whatever `send` did.
            // SAFETY: the caller's contract.
            unsafe { owned.complete_with_information(STATUS_SUCCESS, length) };
        }
        Err(status) => {
            crate::trace!("write request {request:p}: input buffer unavailable {status:#x}");
            // SAFETY: the caller's contract.
            unsafe { owned.complete(status) };
        }
    }
}

/// `EvtReadRequestCancel` (`queue.cpp:55`): signal, never complete.
///
/// The reader thread is the only completer of a request it holds (`network.cpp:68-78`
/// makes the same choice for the same reason: a cancel that completed a request the
/// thread was about to write into would complete it under the thread's feet). The wake it
/// causes makes the thread unmark, see `STATUS_CANCELLED` from
/// `WdfRequestUnmarkCancelable`, and complete the request exactly once.
///
/// # Safety
/// Called by the framework for a request that is currently marked cancelable.
pub(crate) unsafe extern "C" fn evt_read_request_cancel(request: WDFREQUEST) {
    // SAFETY: the framework passes a live request that carries `REQUEST_CONTEXT`.
    let Some(request_context) = (unsafe { request_context(request) }) else {
        return;
    };
    // SAFETY: the context is live until the request is completed, which has not happened
    // yet; the event outlives the request.
    let event = unsafe { (*request_context).cancel_event };
    if !event.is_null() {
        // SAFETY: the event is device lifetime and closed only in `evt_device_cleanup`.
        unsafe { set_event(event) };
    }
    crate::trace_at!(
        crate::TRACE_LEVEL_INFO,
        "read request {request:p}: cancel event signalled"
    );
}

/// Complete the request the read path currently owns, if any — `CompleteCurrentRequest`
/// (`network.cpp:68`).
///
/// The atomic exchange is what makes this "exactly once": whichever of the thread, the
/// file-cleanup path and the teardown wins the exchange is the one that completes.
///
/// # Safety
/// `context` must be a live device context.
pub unsafe fn complete_current_request(context: *mut DeviceContext, status: NTSTATUS) {
    // SAFETY: the caller's contract.
    let path = unsafe { (*context).read_path() };
    if path.is_null() {
        return;
    }
    // SAFETY: the read path is device lifetime and the slot is the atomic the other
    // completers arbitrate on.
    let current = unsafe { (*path).take_current() };
    let Some(handle) = current else {
        return;
    };
    crate::trace!("complete current request {handle:#x} with {status:#x}");
    // SAFETY: we won the exchange, so this request is ours to complete.
    if let Some(request) = unsafe { Request::from_raw(handle as WDFREQUEST) } {
        // SAFETY: as above.
        unsafe { request.complete(status) };
    }
}

/// `CompleteCurrentRequestWithInformation` (`network.cpp:331`): complete, but only if the
/// slot still holds the request this caller believes it owns.
///
/// # Safety
/// `context` must be a live device context and `request` the handle the caller took from
/// the read queue.
pub unsafe fn complete_current_with_information(
    context: *mut DeviceContext,
    request: WDFREQUEST,
    status: NTSTATUS,
    information: usize,
) {
    // SAFETY: the caller's contract.
    let path = unsafe { (*context).read_path() };
    if path.is_null() {
        return;
    }
    // SAFETY: as above; a failed exchange means someone else already completed it.
    if unsafe { (*path).take_current_if(request) }.is_none() {
        return;
    }
    crate::trace!(
        "complete current request {request:p} with {status:#x} information {information}"
    );
    // SAFETY: we won the exchange, so this request is ours to complete.
    if let Some(request) = unsafe { Request::from_raw(request) } {
        // SAFETY: as above.
        unsafe { request.complete_with_information(status, information) };
    }
}

/// `DrainOneManualQueue` (`queue.cpp:180`): retrieve-and-cancel until the queue is empty,
/// or until nothing from `file_object` is left.
///
/// # Safety
/// `queue` must be a live manual queue of this device, and `file_object` either null or a
/// live file object on it.
unsafe fn drain_manual_queue(
    queue: WDFQUEUE,
    file_object: Option<WDFFILEOBJECT>,
    reason: &str,
) -> u32 {
    let mut cancelled = 0;
    loop {
        // SAFETY: the caller's contract.
        let result = unsafe {
            match file_object {
                Some(file_object) => wdf_queue::retrieve_by_file_object(queue, file_object),
                None => wdf_queue::retrieve_next(queue),
            }
        };
        match result {
            Ok(request) => {
                crate::trace!("drain({reason}): cancel request {:p}", request.handle());
                // SAFETY: the framework handed the request over, so completing it is the
                // only way its IRP ever finishes — including one the framework already
                // marked cancelled while it sat in the manual queue.
                unsafe { request.complete(STATUS_CANCELLED) };
                cancelled += 1;
            }
            Err(_) => break,
        }
    }
    cancelled
}

/// `QueueCancelPendingReads` (`queue.cpp:231`): drain the read queue and the wait-mask
/// queue, counting what was cancelled.
///
/// # Safety
/// `context` must be a live device context, and `file_object` either null or a live file
/// object on its device.
pub unsafe fn cancel_pending_reads(
    context: *mut DeviceContext,
    file_object: Option<WDFFILEOBJECT>,
    reason: &str,
) -> u32 {
    // SAFETY: the caller's contract.
    let (read_queue, wait_mask_queue) =
        unsafe { ((*context).read_queue(), (*context).wait_mask_queue()) };
    let mut cancelled = 0;
    if !read_queue.is_null() {
        // SAFETY: both handles are live manual queues created by `create`.
        cancelled += unsafe { drain_manual_queue(read_queue, file_object, reason) };
    }
    if !wait_mask_queue.is_null() {
        // SAFETY: as above.
        cancelled += unsafe { drain_manual_queue(wait_mask_queue, file_object, reason) };
    }
    if cancelled != 0 {
        // SAFETY: as above.
        unsafe {
            (*context)
                .stats
                .queue_drains
                .fetch_add(i64::from(cancelled), Ordering::SeqCst)
        };
        crate::trace!(
            "drain({reason}): {cancelled} stale request(s) completed with STATUS_CANCELLED"
        );
    }
    cancelled
}

/// `EvtFileCleanupDevice` (`device.cpp:31`): the handle that owned a pending read has
/// gone, so its requests must not stay parked for ever.
///
/// F9's rule is kept exactly: this file object's requests are drained unconditionally, and
/// **all** pending reads are drained only when no reader thread is left that could ever
/// serve them (in service mode a listening port must keep them — M6).
///
/// # Safety
/// Called by the framework with a live file object on this driver's device.
pub unsafe extern "C" fn evt_file_cleanup(file_object: WDFFILEOBJECT) {
    // SAFETY: the file object is live for the duration of this callback.
    let device = unsafe { call_unsafe_wdf_function_binding!(WdfFileObjectGetDevice, file_object) }
        as WDFDEVICE;
    // SAFETY: the device context is live while the device exists.
    let context = unsafe { DEVICE_CONTEXT.get_raw(device.cast()) };
    if context.is_null() {
        return;
    }

    // SAFETY: as above.
    unsafe {
        (*context)
            .stats
            .file_cleanups
            .fetch_add(1, Ordering::SeqCst)
    };
    crate::trace!("file cleanup: draining pending reads");

    // SAFETY: as above.
    let mut cancelled = unsafe { cancel_pending_reads(context, Some(file_object), "file cleanup") };

    // SAFETY: as above; `thread_active` is the counter a running reader increments.
    let thread_active = unsafe { thread_active(context) };
    if thread_active == 0 {
        // SAFETY: as above.
        cancelled += unsafe { cancel_pending_reads(context, None, "orphaned queue") };
    }

    // The in-flight request was dequeued, so the drains above cannot see it. If it belongs
    // to the closing file: complete it when no thread owns it, or let the thread do it
    // (the cancel event) when one is running — completing it under a running thread would
    // race with the thread's own completion path.
    // SAFETY: as above.
    let path = unsafe { (*context).read_path() };
    if !path.is_null() {
        // SAFETY: as above.
        let current = unsafe { (*path).current() };
        if let Some(handle) = current {
            // SAFETY: the slot holds a live request until it is completed.
            if let Some(request) = unsafe { Request::from_raw(handle as WDFREQUEST) } {
                if request.file_object() == file_object {
                    if thread_active == 0 {
                        // SAFETY: as above.
                        unsafe { complete_current_request(context, STATUS_CANCELLED) };
                    } else {
                        crate::trace!(
                            "file cleanup: current request {handle:#x} belongs to the closing file; signalling the read thread"
                        );
                        // SAFETY: the cancel event is device lifetime.
                        let event = unsafe { (*context).cancel_event() };
                        if !event.is_null() {
                            // SAFETY: as above.
                            unsafe { set_event(event) };
                        }
                    }
                }
                // We borrowed the handle only to read its file object: the slot still owns
                // it (or a thread does).
                request.leak();
            }
        }
    }

    crate::trace!("file cleanup: {cancelled} request(s) cancelled");
}

/// The number of reader threads currently inside the loop for this device.
///
/// # Safety
/// `context` must be a live device context.
unsafe fn thread_active(context: *mut DeviceContext) -> u32 {
    // SAFETY: the caller's contract.
    let path = unsafe { (*context).read_path() };
    if path.is_null() {
        return 0;
    }
    // SAFETY: as above.
    unsafe { (*path).thread_active() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_context_starts_empty_and_keeps_its_event() {
        let context = RequestContext::zeroed(0x1234 as HANDLE);
        assert_eq!(context.length, 0);
        assert_eq!(context.information(), 0);
        assert_eq!(context.cancel_event as usize, 0x1234);
        assert!(context.buffer.is_null());
    }

    #[test]
    fn a_null_buffer_is_an_empty_slice_not_a_panic() {
        let mut context = RequestContext::zeroed(core::ptr::null_mut());
        assert!(context.buffer_mut().is_empty());
    }

    #[test]
    fn a_buffer_round_trips_through_the_slice() {
        let mut bytes = [0u8; 4];
        let mut context = RequestContext::zeroed(core::ptr::null_mut());
        context.buffer = bytes.as_mut_ptr();
        context.length = 4;
        context.buffer_mut().copy_from_slice(b"abcd");
        assert_eq!(&bytes, b"abcd");
    }
}
