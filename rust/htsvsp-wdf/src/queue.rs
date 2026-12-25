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
    NTSTATUS, PFN_WDF_IO_QUEUE_IO_DEVICE_CONTROL, ULONG, WDF_IO_QUEUE_CONFIG, WDF_NO_HANDLE,
    WDF_NO_OBJECT_ATTRIBUTES, WDFDEVICE, WDFQUEUE, call_unsafe_wdf_function_binding,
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
    let mut config = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: wdk_sys::_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchParallel,
        PowerManaged: POWER_MANAGED_USE_DEFAULT,
        DefaultQueue: 1,
        EvtIoDeviceControl: evt,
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
    if nt_success(status) {
        Ok(queue)
    } else {
        Err(status)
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
