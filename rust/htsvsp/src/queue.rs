//! The IOCTL queue and its callback — `QueueCreate` + `EvtIoDeviceControl`.
//!
//! `ComPort/queue.cpp:63-177` creates three queues and hangs a `QUEUE_CONTEXT`
//! (device back-pointer, read queue, ring buffer) off the default one. M4 needs
//! two of the three, and the context collapses into nothing:
//!
//! * the default parallel queue, whose callback takes the device from the queue
//!   itself (`WdfIoQueueGetDevice`) instead of from a context field;
//! * the wait-mask manual queue, whose handle the device context owns, because
//!   `IOCTL_SERIAL_WAIT_ON_MASK` and `…SET_WAIT_MASK` are the only two callers.
//!
//! `QUEUE_CONTEXT` proper arrives at M5 with the read queue and the request
//! context the reader thread needs; `ringbuffer` is dropped for good (D2).
//! `EvtIoRead`/`EvtIoWrite` are **not** registered here: the data path is M5, and
//! an unregistered read is completed by the framework with
//! `STATUS_INVALID_DEVICE_REQUEST` rather than silently pending.

use htsvsp_wdf::nt::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use htsvsp_wdf::queue as wdf_queue;
use htsvsp_wdf::request::Request;
use wdk_sys::{NTSTATUS, ULONG, WDFDEVICE, WDFQUEUE, WDFREQUEST, call_unsafe_wdf_function_binding};

use crate::device::DEVICE_CONTEXT;
use crate::ioctl;

/// `QueueCreate` (`queue.cpp:63`): the default queue and the wait-mask queue.
///
/// # Safety
/// `device` must be live and its context initialised.
pub unsafe fn create(device: WDFDEVICE) -> NTSTATUS {
    // The default queue's handle is not kept: WDF owns it as a child of the device,
    // and the only reason to hold it would be to drain it, which is M5/M6's business.
    // SAFETY: live device and a callback with the framework's convention.
    if let Err(status) = unsafe {
        wdf_queue::create_default_parallel_device_control(device, Some(evt_io_device_control))
    } {
        return status;
    }

    // SAFETY: as above.
    let wait_mask_queue = match unsafe { wdf_queue::create_manual(device) } {
        Ok(queue) => queue,
        Err(status) => return status,
    };

    // SAFETY: the context exists for the whole life of the device and no other
    // callback runs during EvtDeviceAdd.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    context.set_wait_mask_queue(wait_mask_queue);

    STATUS_SUCCESS
}

/// `EvtIoDeviceControl` (`queue.cpp:376`): hand the request and the device context
/// to the IOCTL table.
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
    // SAFETY: the queue that dispatched this request is a live object whose parent
    // is the device this driver created.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue) } as WDFDEVICE;

    // SAFETY: the device's context is live for the duration of a queue callback, and
    // this is the only handler that can be running for it (device synchronization
    // scope serialises every callback of this device, as the C++ relies on).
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
