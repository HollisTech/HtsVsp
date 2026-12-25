//! The two queues this driver creates, and the manual-queue retrieve.
//!
//! Maps `QueueCreate` (`ComPort/queue.cpp:63`). The C++ creates three queues in
//! one function; only the two this milestone's surface needs are here:
//!
//! * the **default queue**, `WdfIoQueueDispatchParallel`, whose
//!   `EvtIoDeviceControl` is the whole M4 IOCTL surface (`queue.cpp:79-95`);
//! * the **wait-mask manual queue**, where an `IOCTL_SERIAL_WAIT_ON_MASK` request
//!   is parked until an `IOCTL_SERIAL_SET_WAIT_MASK` completes it
//!   (`queue.cpp:147-163`).
//!
//! The read queue (also manual, with `EvtIoQueueReadyNotify`) is M5's, and so are
//! `EvtIoRead`/`EvtIoWrite`. Neither is created here, so a read or a write on the
//! M4 device is completed by the framework with `STATUS_INVALID_DEVICE_REQUEST`
//! rather than silently pending — the milestone does not half-wire the data path.
//!
//! Every field the C++ macro `WDF_IO_QUEUE_CONFIG_INIT*` sets is set explicitly,
//! because the zeroed defaults are *not* the macro's defaults: `PowerManaged` zero
//! is `WdfFalse`, not `WdfUseDefault`, and a parallel queue's
//! `NumberOfPresentedRequests` zero would mean "present nothing".

use wdk_sys::{
    NTSTATUS, PFN_WDF_IO_QUEUE_IO_DEVICE_CONTROL, PFN_WDF_IO_QUEUE_IO_READ,
    PFN_WDF_IO_QUEUE_IO_WRITE, PFN_WDF_IO_QUEUE_STATE, ULONG, WDF_IO_QUEUE_CONFIG, WDF_NO_HANDLE,
    WDF_NO_OBJECT_ATTRIBUTES, WDFCONTEXT, WDFDEVICE, WDFFILEOBJECT, WDFQUEUE,
    call_unsafe_wdf_function_binding,
};

use crate::nt::{STATUS_INVALID_PARAMETER, nt_success};
use crate::request::Request;

/// `WDF_IO_QUEUE_CONFIG.PowerManaged` as `WDF_IO_QUEUE_CONFIG_INIT*` leaves it.
const POWER_MANAGED_USE_DEFAULT: wdk_sys::WDF_TRI_STATE = wdk_sys::_WDF_TRI_STATE::WdfUseDefault;

/// The default parallel queue, dispatching control requests to `evt`.
///
/// # Safety
/// `device` must be live, and `evt` must be an `EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL`
/// with the framework's calling convention.
pub unsafe fn create_default_parallel_device_control(
    device: WDFDEVICE,
    evt: PFN_WDF_IO_QUEUE_IO_DEVICE_CONTROL,
) -> Result<WDFQUEUE, NTSTATUS> {
    // SAFETY: the caller's contract; the read/write callbacks are absent, which is what
    // M4 shipped and what makes an unregistered read complete with
    // `STATUS_INVALID_DEVICE_REQUEST`.
    unsafe { create_default_parallel(device, None, None, evt) }
}

/// The default parallel queue with all three of its callbacks (`queue.cpp:79-95`:
/// `EvtIoRead`, `EvtIoWrite`, `EvtIoDeviceControl`).
///
/// # Safety
/// `device` must be live, and every callback present must have the framework's
/// `EVT_WDF_IO_QUEUE_IO_*` signature for its slot.
pub unsafe fn create_default_parallel(
    device: WDFDEVICE,
    read: PFN_WDF_IO_QUEUE_IO_READ,
    write: PFN_WDF_IO_QUEUE_IO_WRITE,
    device_control: PFN_WDF_IO_QUEUE_IO_DEVICE_CONTROL,
) -> Result<WDFQUEUE, NTSTATUS> {
    let mut config = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: wdk_sys::_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchParallel,
        PowerManaged: POWER_MANAGED_USE_DEFAULT,
        DefaultQueue: 1,
        EvtIoRead: read,
        EvtIoWrite: write,
        EvtIoDeviceControl: device_control,
        Settings: wdk_sys::_WDF_IO_QUEUE_CONFIG__bindgen_ty_1 {
            Parallel: wdk_sys::_WDF_IO_QUEUE_CONFIG__bindgen_ty_1__bindgen_ty_1 {
                NumberOfPresentedRequests: ULONG::MAX,
            },
        },
        ..WDF_IO_QUEUE_CONFIG::default()
    };

    let mut queue: WDFQUEUE = WDF_NO_HANDLE.cast();
    // SAFETY: live device, fully initialised config, and `queue` is a valid local.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfIoQueueCreate,
            device,
            &mut config,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut queue
        )
    };
    if nt_success(status) {
        Ok(queue)
    } else {
        Err(status)
    }
}

/// A manual queue, used to park `IOCTL_SERIAL_WAIT_ON_MASK` requests.
///
/// # Safety
/// `device` must be live.
pub unsafe fn create_manual(device: WDFDEVICE) -> Result<WDFQUEUE, NTSTATUS> {
    // SAFETY: the caller's contract, with no ready-notify callback.
    unsafe { create_manual_inner(device, None, core::ptr::null_mut()) }
}

/// The **read** queue: a manual queue with `WdfIoQueueReadyNotify`
/// (`queue.cpp:114-141`), so the reader thread is woken when a read is parked instead
/// of polling the queue.
///
/// # Safety
/// `device` must be live, `ready` must be an `EVT_WDF_IO_QUEUE_STATE` with the
/// framework's signature, and `context` must stay valid until the queue is deleted —
/// the device context, which outlives every queue.
pub unsafe fn create_manual_with_ready(
    device: WDFDEVICE,
    ready: PFN_WDF_IO_QUEUE_STATE,
    context: WDFCONTEXT,
) -> Result<WDFQUEUE, NTSTATUS> {
    // SAFETY: the caller's contract.
    unsafe { create_manual_inner(device, Some(ready), context) }
}

/// `WdfIoQueueCreate` for a manual queue, optionally with a ready notification.
///
/// # Safety
/// As [`create_manual_with_ready`].
unsafe fn create_manual_inner(
    device: WDFDEVICE,
    ready: Option<PFN_WDF_IO_QUEUE_STATE>,
    context: WDFCONTEXT,
) -> Result<WDFQUEUE, NTSTATUS> {
    let mut config = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: wdk_sys::_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchManual,
        // `WDF_IO_QUEUE_CONFIG_INIT` leaves `WdfUseDefault` here too; zero is
        // `WdfFalse`, which is a different (and wrong) answer.
        PowerManaged: POWER_MANAGED_USE_DEFAULT,
        ..WDF_IO_QUEUE_CONFIG::default()
    };

    let mut queue: WDFQUEUE = WDF_NO_HANDLE.cast();
    // SAFETY: as above.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfIoQueueCreate,
            device,
            &mut config,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut queue
        )
    };
    if !nt_success(status) {
        return Err(status);
    }

    if let Some(ready) = ready {
        // SAFETY: the queue was just created on the live device and the callback has the
        // framework's signature; `context` is the device context.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(WdfIoQueueReadyNotify, queue, ready, context)
        };
        if !nt_success(status) {
            return Err(status);
        }
    }

    Ok(queue)
}

/// `WdfIoQueueRetrieveRequestByFileObject` (`queue.cpp:206`): the next request the
/// closing file object parked, so `EvtFileCleanup` can drain only its own.
///
/// `Err(STATUS_NOT_FOUND)` when nothing from that file object is left.
///
/// # Safety
/// `queue` must be a live manual queue this driver created and `file_object` a live file
/// object on the same device.
pub unsafe fn retrieve_by_file_object(
    queue: WDFQUEUE,
    file_object: WDFFILEOBJECT,
) -> Result<Request, NTSTATUS> {
    let mut request: wdk_sys::WDFREQUEST = WDF_NO_HANDLE.cast();
    // SAFETY: live manual queue and file object; `request` starts null.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfIoQueueRetrieveRequestByFileObject,
            queue,
            file_object,
            &mut request
        )
    };
    if !nt_success(status) {
        return Err(status);
    }
    // SAFETY: the framework just handed this request to us, and it is no longer in the
    // queue.
    match unsafe { Request::from_raw(request) } {
        Some(request) => Ok(request),
        None => Err(STATUS_INVALID_PARAMETER),
    }
}

/// `WdfIoQueueRetrieveNextRequest`: take the next parked request out of a manual
/// queue.
///
/// `Err(STATUS_NO_MORE_ENTRIES)` when the queue is empty, which is the C++'s
/// "nothing parked" branch.
///
/// # Safety
/// `queue` must be a live manual queue this driver created.
pub unsafe fn retrieve_next(queue: WDFQUEUE) -> Result<Request, NTSTATUS> {
    let mut request: wdk_sys::WDFREQUEST = WDF_NO_HANDLE.cast();
    // SAFETY: live manual queue; `request` starts null and the call fills it.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(WdfIoQueueRetrieveNextRequest, queue, &mut request)
    };
    if !nt_success(status) {
        return Err(status);
    }
    // SAFETY: the framework just handed this request to us, and it is no longer in
    // the queue.
    match unsafe { Request::from_raw(request) } {
        Some(request) => Ok(request),
        None => Err(STATUS_INVALID_PARAMETER),
    }
}
