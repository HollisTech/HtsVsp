//! M1 risk spike — queue + IOCTL + Winsock + unload under UMDF 2.33.
//!
//! **Throwaway** (PLAN.md §3 M1): this crate exists to answer five questions on
//! the DUT and is deleted or archived at M2. It is not the driver port — there is
//! no `htsvsp-wdf` layer yet, no object contexts, and the wire format is
//! spike-local. See `docs/rust-conversion/04-spike-findings.md`.
//!
//! What it proves, one scenario per IOCTL:
//!
//! * `IOCTL_ECHO` — a control request reaches the driver and its output buffer
//!   round-trips at 4 and at 260 bytes.
//! * `IOCTL_CONNECT` — a driver thread owns a `connect()`ed `TCP_NODELAY`
//!   socket, and completes a parked request from `recv()`.
//! * `IOCTL_RECV_PARK` — a request forwarded to a manual queue is retrieved and
//!   completed from that thread.
//! * `IOCTL_PARK_CANCELABLE` — a request parked in a manual queue is cancelled
//!   from user mode, `EvtIoCanceledOnQueue` sets the cancel event, and the
//!   thread observes it in the wait.
//! * `IOCTL_ARM_TIMER` — a `WdfTimer` used only as a `SetEvent` wakeup fires and
//!   wakes a six-handle `WSAWaitForMultipleEvents` wait.
//! * device removal while the thread is blocked in `recv()` (the unload test).

mod ioctl;
mod trace;
mod win32;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use wdk_sys::{
    NTSTATUS, PCUNICODE_STRING, PDRIVER_OBJECT, ULONG, UNICODE_STRING, WDF_DRIVER_CONFIG,
    WDF_IO_QUEUE_CONFIG, WDF_NO_HANDLE, WDF_NO_OBJECT_ATTRIBUTES, WDF_TIMER_CONFIG, WDFDEVICE,
    WDFDEVICE_INIT, WDFDRIVER, WDFQUEUE, WDFREQUEST, WDFTIMER, call_unsafe_wdf_function_binding,
};

use ioctl::{
    IOCTL_ARM_TIMER, IOCTL_CONNECT, IOCTL_ECHO, IOCTL_PARK_CANCELABLE, IOCTL_RECV_BLOCK,
    IOCTL_RECV_PARK, IOCTL_STATS, PAYLOAD_MAX, SpikeStats,
};
use win32::{
    AF_INET, FD_CLOSE, FD_READ, HANDLE, INVALID_SOCKET, IPPROTO_TCP, LOOPBACK_ADDR, SD_BOTH,
    SO_RCVTIMEO, SOCK_STREAM, SOCKET, SOL_SOCKET, WSA_WAIT_EVENT_0, WSA_WAIT_FAILED,
    WSA_WAIT_TIMEOUT, WSACleanup, WSACloseEvent, WSACreateEvent, WSADATA, WSAEnumNetworkEvents,
    WSAEventSelect, WSAResetEvent, WSAStartup, WSAWaitForMultipleEvents, closesocket, connect,
    htons, recv, setsockopt, shutdown, sockaddr_in, socket,
};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_INVALID_DEVICE_REQUEST: NTSTATUS = 0xC000_0010u32 as NTSTATUS;
const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as NTSTATUS;
const STATUS_IO_TIMEOUT: NTSTATUS = 0xC000_00B5u32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as NTSTATUS;

/// Wait slot order. Six handles, one `WSAWaitForMultipleEvents` call (M1 DoD 4).
const IDX_WAKE: usize = 0;
const IDX_SOCK: usize = 1;
const IDX_TIMER: usize = 2;
const IDX_CANCEL: usize = 3;
const IDX_STOP: usize = 4;
#[allow(dead_code)]
const IDX_DUMMY: usize = 5;
const WAIT_HANDLES: usize = 6;

/// Spike device interface GUID `{9a3c1234-51ab-4c9e-9b2e-112233445566}`.
const SPIKE_GUID: wdk_sys::GUID = wdk_sys::GUID {
    Data1: 0x9a3c_1234,
    Data2: 0x51ab,
    Data3: 0x4c9e,
    Data4: [0x9b, 0x2e, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
};

const SYMLINK: &str = r"\DosDevices\Global\UmdfProbeSpike";
const RECV_TIMEOUT_MS: u32 = 5_000;
const UNLOAD_JOIN_BUDGET_MS: u64 = 2_000;

/// WDF handles live here as `usize` so the surrounding types stay `Send`
/// (`*mut T` WDF handles are not, and a `static` requires `Sync`).
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Ctx {
    device: usize,
    default_queue: usize,
    park_queue: usize,
    timer: usize,
}

static CTX: Mutex<Ctx> = Mutex::new(Ctx {
    device: 0,
    default_queue: 0,
    park_queue: 0,
    timer: 0,
});

static STATS: Mutex<SpikeStats> = Mutex::new(SpikeStats::ZERO);

static SOCK: AtomicUsize = AtomicUsize::new(INVALID_SOCKET);

static WORKER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn bump(f: impl FnOnce(&mut SpikeStats)) {
    if let Ok(mut stats) = STATS.lock() {
        f(&mut stats);
    }
}

fn snapshot() -> SpikeStats {
    STATS.lock().map(|s| *s).unwrap_or_default()
}

fn ok(status: NTSTATUS) -> bool {
    status >= 0
}

// ---------------------------------------------------------------------------
// DriverEntry
// ---------------------------------------------------------------------------

/// WDF expects an exported symbol named `DriverEntry`.
///
/// # Safety
/// Called by the framework with valid pointers.
#[unsafe(export_name = "DriverEntry")]
pub unsafe extern "system" fn driver_entry(
    driver: PDRIVER_OBJECT,
    registry_path: PCUNICODE_STRING,
) -> NTSTATUS {
    wdk_panic::install_panic_hook();
    trace::line("--- DriverEntry enter");

    // SAFETY: `data` is a valid, zeroed WSADATA for the duration of the call.
    let startup = unsafe {
        let mut data: WSADATA = core::mem::zeroed();
        WSAStartup(0x0202, &mut data)
    };
    tlog!("DriverEntry WSAStartup rc={startup}");

    let mut config = WDF_DRIVER_CONFIG {
        Size: core::mem::size_of::<WDF_DRIVER_CONFIG>() as ULONG,
        EvtDriverDeviceAdd: Some(evt_driver_device_add),
        EvtDriverUnload: Some(evt_driver_unload),
        ..WDF_DRIVER_CONFIG::default()
    };

    let mut driver_out: WDFDRIVER = WDF_NO_HANDLE.cast();
    // SAFETY: pointers come from the framework; `driver_out` starts null.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDriverCreate,
            driver,
            registry_path,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut config,
            &mut driver_out,
        )
    };
    tlog!("DriverEntry WdfDriverCreate status={status:#x}");
    status
}

unsafe extern "C" fn evt_driver_unload(_driver: WDFDRIVER) {
    trace::line("--- EvtDriverUnload enter");
    // SAFETY: `WSACleanup` is only called after a successful `WSAStartup`.
    let rc = unsafe { WSACleanup() };
    tlog!("EvtDriverUnload WSACleanup rc={rc}");
}

// ---------------------------------------------------------------------------
// Device add: one parallel default queue, one manual queue, one timer, 6 events
// ---------------------------------------------------------------------------

unsafe extern "C" fn evt_driver_device_add(
    _driver: WDFDRIVER,
    mut device_init: *mut WDFDEVICE_INIT,
) -> NTSTATUS {
    trace::line("--- EvtDriverDeviceAdd enter");

    // NOTE: `Default::default()` zeroes ExecutionLevel and SynchronizationScope,
    // and zero is WdfExecutionLevelInvalid / WdfSynchronizationScopeInvalid —
    // WdfDeviceCreate then fails with 0xC0200209 (STATUS_WDF_OBJECT_ATTRIBUTES_INVALID).
    // The C macros fill in "inherit from parent" (1); so must we.
    let mut attributes = wdk_sys::WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<wdk_sys::WDF_OBJECT_ATTRIBUTES>() as ULONG,
        EvtCleanupCallback: Some(evt_device_cleanup),
        ExecutionLevel: 1,
        // WdfSynchronizationScopeDevice (2), exactly as ComPort/device.cpp:160.
        SynchronizationScope: 2,
        ..wdk_sys::WDF_OBJECT_ATTRIBUTES::default()
    };

    // M1 diagnosis: log every PnP/power transition, plus file create/close. A
    // request that never dispatches is either (a) never reflected into the host
    // or (b) reflected but never dispatched; seeing the device reach D0 and the
    // client's CreateFile arrive separates those two.
    let mut pnp = wdk_sys::WDF_PNPPOWER_EVENT_CALLBACKS {
        Size: core::mem::size_of::<wdk_sys::WDF_PNPPOWER_EVENT_CALLBACKS>() as ULONG,
        EvtDevicePrepareHardware: Some(evt_device_prepare_hardware),
        EvtDeviceReleaseHardware: Some(evt_device_release_hardware),
        EvtDeviceD0Entry: Some(evt_device_d0_entry),
        EvtDeviceD0Exit: Some(evt_device_d0_exit),
        ..wdk_sys::WDF_PNPPOWER_EVENT_CALLBACKS::default()
    };
    // SAFETY: `device_init` is the framework-supplied init structure.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetPnpPowerEventCallbacks,
            device_init,
            &mut pnp,
        );
    }

    // A UMDF device does not accept CreateFile until a file-object config is set:
    // without it, opening the device interface fails with ERROR_FILE_NOT_FOUND (2).
    // The shipping C++ driver makes the same call (ComPort/device.cpp:150).
    let mut file_config = wdk_sys::WDF_FILEOBJECT_CONFIG {
        Size: core::mem::size_of::<wdk_sys::WDF_FILEOBJECT_CONFIG>() as ULONG,
        EvtDeviceFileCreate: Some(evt_file_create),
        EvtFileClose: Some(evt_file_close),
        EvtFileCleanup: Some(evt_file_cleanup),
        AutoForwardCleanupClose: 2, // WdfUseDefault
        // 4 = WdfFileObjectWdfCannotUseFsContexts: the value UMDF 2.33's
        // WDF_FILEOBJECT_CONFIG_INIT writes (wdfdevice.h:675) and the one the
        // INF's UmdfFsContextUsePolicy=CannotUseFsContexts expects. 0
        // (WdfFileObjectInvalid) is *not* "let the INF decide": with it the
        // framework creates no file object for the handle at all.
        FileObjectClass: 4,
    };
    let mut file_attributes = wdk_sys::WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<wdk_sys::WDF_OBJECT_ATTRIBUTES>() as ULONG,
        ExecutionLevel: 1,       // WdfExecutionLevelInheritFromParent
        SynchronizationScope: 4, // WdfSynchronizationScopeNone
        ..wdk_sys::WDF_OBJECT_ATTRIBUTES::default()
    };
    // SAFETY: `device_init` is the framework-supplied init structure. This call
    // returns void (WdfDeviceInitSetFileObjectConfig has no status).
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetFileObjectConfig,
            device_init,
            &mut file_config,
            &mut file_attributes,
        );
    }

    let mut device: WDFDEVICE = WDF_NO_HANDLE.cast();
    // SAFETY: `device_init` is supplied by WDF and is a valid pointer-to-pointer;
    // `attributes` and `device` are valid locals for the duration of the call.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreate,
            &mut device_init,
            &mut attributes,
            &mut device,
        )
    };
    if !ok(status) {
        tlog!("EvtDriverDeviceAdd WdfDeviceCreate FAILED status={status:#x}");
        return status;
    }

    // Device interface (the client enumerates it) + a DOS symlink (belt and braces).
    // SAFETY: `device` is a live WDF device handle; `SPIKE_GUID` is a valid GUID.
    let if_status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateDeviceInterface,
            device,
            &SPIKE_GUID,
            ptr::null::<UNICODE_STRING>(),
        )
    };
    tlog!("EvtDriverDeviceAdd interface status={if_status:#x}");

    let mut wide = [0u16; 64];
    let sym_status = unsafe {
        // SAFETY: the buffer is 64 wchars and the string is shorter.
        let mut link = unicode_string(&mut wide, SYMLINK);
        call_unsafe_wdf_function_binding!(WdfDeviceCreateSymbolicLink, device, &mut link)
    };
    tlog!("EvtDriverDeviceAdd symlink {SYMLINK} status={sym_status:#x}");

    // Parallel default queue: EvtIoDeviceControl receives every control request.
    let mut default_cfg = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: wdk_sys::_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchParallel,
        // WdfUseDefault (2): the value WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE
        // leaves behind, and what ComPort/queue.cpp:79 gets. 0 (WdfFalse) means
        // "not power managed", which is not the same thing.
        PowerManaged: 2,
        DefaultQueue: 1,
        EvtIoDeviceControl: Some(evt_io_device_control),
        // EvtIoDefault is deliberately NOT set: ComPort/queue.cpp:83-85 registers
        // only read/write/device-control, and the spike mirrors the shipping
        // driver before adding anything of its own.
        // Read/write are logged too: if the client's ReadFile is dispatched but
        // its DeviceIoControl is not, the fault is in the control path, not in
        // reflection or in the queue.
        EvtIoRead: Some(evt_io_read),
        EvtIoWrite: Some(evt_io_write),
        // WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE also sets this to (ULONG)-1 for
        // a parallel queue (wdfio.h:438-440). Leaving it zeroed is not "default":
        // it is the count of requests the framework may present at once.
        Settings: wdk_sys::_WDF_IO_QUEUE_CONFIG__bindgen_ty_1 {
            Parallel: wdk_sys::_WDF_IO_QUEUE_CONFIG__bindgen_ty_1__bindgen_ty_1 {
                NumberOfPresentedRequests: ULONG::MAX,
            },
        },
        ..WDF_IO_QUEUE_CONFIG::default()
    };
    let mut default_queue: WDFQUEUE = WDF_NO_HANDLE.cast();
    // SAFETY: valid config/storage; `WDF_NO_OBJECT_ATTRIBUTES` is allowed.
    let q1 = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfIoQueueCreate,
            device,
            &mut default_cfg,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut default_queue,
        )
    };
    tlog!("EvtDriverDeviceAdd default queue status={q1:#x} handle={default_queue:p}");
    if !ok(q1) {
        tlog!("EvtDriverDeviceAdd default queue FAILED status={q1:#x}");
        return q1;
    }

    // Manual queue: requests are parked here and either retrieved by the worker
    // thread or cancelled from user mode (EvtIoCanceledOnQueue).
    let mut park_cfg = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: wdk_sys::_WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchManual,
        PowerManaged: 2,
        EvtIoCanceledOnQueue: Some(evt_io_canceled_on_queue),
        ..WDF_IO_QUEUE_CONFIG::default()
    };
    let mut park_queue: WDFQUEUE = WDF_NO_HANDLE.cast();
    // SAFETY: as above.
    let q2 = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfIoQueueCreate,
            device,
            &mut park_cfg,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut park_queue,
        )
    };
    tlog!("EvtDriverDeviceAdd park queue status={q2:#x} handle={park_queue:p}");
    if !ok(q2) {
        tlog!("EvtDriverDeviceAdd park queue FAILED status={q2:#x}");
        return q2;
    }

    // Timer used only as a SetEvent wakeup (M1 DoD 4).
    let mut timer_cfg = WDF_TIMER_CONFIG {
        Size: core::mem::size_of::<WDF_TIMER_CONFIG>() as ULONG,
        EvtTimerFunc: Some(evt_timer),
        Period: 0,
        AutomaticSerialization: 0,
        ..WDF_TIMER_CONFIG::default()
    };
    // WdfTimerCreate is one of the WDF calls that does **not** default a parent:
    // with WDF_NO_OBJECT_ATTRIBUTES it fails 0xC0200212 (STATUS_WDF_PARENT_NOT_SPECIFIED).
    let mut timer_attributes = wdk_sys::WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<wdk_sys::WDF_OBJECT_ATTRIBUTES>() as ULONG,
        ExecutionLevel: 1,
        SynchronizationScope: 1,
        ParentObject: device.cast(),
        ..wdk_sys::WDF_OBJECT_ATTRIBUTES::default()
    };
    let mut timer: WDFTIMER = WDF_NO_HANDLE.cast();
    // SAFETY: as above.
    let t1 = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfTimerCreate,
            &mut timer_cfg,
            &mut timer_attributes,
            &mut timer,
        )
    };
    if !ok(t1) {
        tlog!("EvtDriverDeviceAdd timer FAILED status={t1:#x}");
        return t1;
    }
    // Arm it once here (200 ms) so the framework's timer dispatch is exercised
    // even if the client never manages to open the device.
    // SAFETY: live timer handle.
    let arm = unsafe { call_unsafe_wdf_function_binding!(WdfTimerStart, timer, -2_000_000i64) };
    tlog!("EvtDriverDeviceAdd timer armed status={arm:#x}");

    // Six wait handles. All of them are WSA events so one WSAWaitForMultipleEvents
    // call can wait on them together.
    // SAFETY: handle-returning Win32 calls; INVALID_HANDLE_VALUE is checked below.
    let handles = unsafe {
        [
            WSACreateEvent(),
            WSACreateEvent(),
            WSACreateEvent(),
            WSACreateEvent(),
            WSACreateEvent(),
            WSACreateEvent(),
        ]
    };
    if handles.iter().any(|h| h.is_null() || *h as isize == -1) {
        trace::line("EvtDriverDeviceAdd WSACreateEvent FAILED");
        return STATUS_UNSUCCESSFUL;
    }

    if let Ok(mut ctx) = CTX.lock() {
        *ctx = Ctx {
            device: device as usize,
            default_queue: default_queue as usize,
            park_queue: park_queue as usize,
            timer: timer as usize,
        };
    }

    let worker = WorkerHandles {
        park_queue: park_queue as usize,
        events: handles.map(|handle| handle as usize),
    };
    // SAFETY: the worker touches only plain handles and copies of state.
    match std::thread::Builder::new()
        .name("umdf-probe-worker".into())
        .spawn(move || worker_main(worker))
    {
        Ok(handle) => {
            if let Ok(mut slot) = WORKER.lock() {
                *slot = Some(handle);
            }
            trace::line("EvtDriverDeviceAdd worker thread spawned");
            STATUS_SUCCESS
        }
        Err(_) => {
            trace::line("EvtDriverDeviceAdd std::thread::spawn FAILED");
            STATUS_UNSUCCESSFUL
        }
    }
}

unsafe extern "C" fn evt_file_create(
    _device: WDFDEVICE,
    request: WDFREQUEST,
    _file: wdk_sys::WDFFILEOBJECT,
) {
    // If this line appears, the host received IRP_MJ_CREATE: reflection works,
    // and a missing IOCTL dispatch is a queue/control-path fault.
    trace::line("--- EvtDeviceFileCreate (client opened the interface)");
    bump(|s| s.file_creates += 1);
    // A registered create callback OWNS the request: without this completion the
    // framework never finishes IRP_MJ_CREATE and the client's CreateFile blocks
    // until it is killed. (With the callback NULL the framework completes it
    // itself, which is why the first spike run "opened" the device and then
    // dispatched nothing.)
    // SAFETY: the request is owned by this callback.
    unsafe { complete(request, STATUS_SUCCESS, 0) }
}

unsafe extern "C" fn evt_file_close(_file: wdk_sys::WDFFILEOBJECT) {
    trace::line("--- EvtFileClose");
    bump(|s| s.file_closes += 1);
}

unsafe extern "C" fn evt_file_cleanup(_file: wdk_sys::WDFFILEOBJECT) {
    trace::line("--- EvtFileCleanup");
}

unsafe extern "C" fn evt_device_prepare_hardware(
    _device: WDFDEVICE,
    _resources: wdk_sys::WDFCMRESLIST,
    _resources_translated: wdk_sys::WDFCMRESLIST,
) -> NTSTATUS {
    trace::line("--- EvtDevicePrepareHardware");
    bump(|s| s.prepare_hardware += 1);
    STATUS_SUCCESS
}

unsafe extern "C" fn evt_device_release_hardware(
    _device: WDFDEVICE,
    _resources_translated: wdk_sys::WDFCMRESLIST,
) -> NTSTATUS {
    trace::line("--- EvtDeviceReleaseHardware");
    bump(|s| s.release_hardware += 1);
    STATUS_SUCCESS
}

unsafe extern "C" fn evt_device_d0_entry(
    _device: WDFDEVICE,
    _previous: wdk_sys::WDF_POWER_DEVICE_STATE,
) -> NTSTATUS {
    trace::line("--- EvtDeviceD0Entry (device is powered: requests may dispatch)");
    bump(|s| s.d0_entries += 1);
    STATUS_SUCCESS
}

unsafe extern "C" fn evt_device_d0_exit(
    _device: WDFDEVICE,
    _target: wdk_sys::WDF_POWER_DEVICE_STATE,
) -> NTSTATUS {
    trace::line("--- EvtDeviceD0Exit");
    bump(|s| s.d0_exits += 1);
    STATUS_SUCCESS
}

unsafe fn unicode_string(buf: &mut [u16; 64], text: &str) -> UNICODE_STRING {
    let mut len = 0usize;
    for unit in text.encode_utf16() {
        if len + 1 >= buf.len() {
            break;
        }
        buf[len] = unit;
        len += 1;
    }
    buf[len] = 0;
    UNICODE_STRING {
        Length: (len * 2) as u16,
        MaximumLength: (buf.len() * 2) as u16,
        Buffer: buf.as_mut_ptr(),
    }
}

// ---------------------------------------------------------------------------
// Device cleanup: the unload test (M1 DoD 5)
// ---------------------------------------------------------------------------

unsafe extern "C" fn evt_device_cleanup(_device: wdk_sys::WDFOBJECT) {
    let started = Instant::now();
    bump(|s| s.unload_requested += 1);
    trace::line("--- EvtDeviceCleanup enter");

    // Wake the wait loop, then unblock recv() by tearing the socket down: a
    // thread blocked in recv() is exactly what hangs WUDFHost teardown (R23).
    if let Ok(ctx) = CTX.lock()
        && ctx.timer != 0
    {
        // SAFETY: live timer handle; `false` = do not wait for callbacks.
        unsafe {
            let _ = call_unsafe_wdf_function_binding!(WdfTimerStop, ctx.timer as WDFTIMER, 0u8);
        }
    }
    let sock = SOCK.swap(INVALID_SOCKET, Ordering::SeqCst);
    if sock != INVALID_SOCKET {
        // SAFETY: the socket handle was created by this driver and is now owned
        // exclusively by the cleanup path.
        unsafe {
            shutdown(sock as SOCKET, SD_BOTH);
            closesocket(sock as SOCKET);
        }
        tlog!("EvtDeviceCleanup socket closed");
    }

    if let Some(event) = stop_event() {
        // SAFETY: event created by this driver; signalling it is what lets the
        // wait loop leave instead of the host waiting on a leaked thread.
        unsafe {
            win32::SetEvent(event);
        }
        trace::line("EvtDeviceCleanup stop event set");
    }

    // Bounded join: `JoinHandle::join` has no timeout, so poll instead.
    let guard = WORKER.lock();
    if let Ok(mut slot) = guard
        && let Some(handle) = slot.take()
    {
        while started.elapsed() < Duration::from_millis(UNLOAD_JOIN_BUDGET_MS) {
            if handle.is_finished() {
                let _ = handle.join();
                bump(|s| s.thread_joined = 1);
                trace::line("EvtDeviceCleanup worker joined");
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        tlog!(
            "EvtDeviceCleanup join after {}ms joined={}",
            started.elapsed().as_millis(),
            snapshot().thread_joined
        );
    }
    trace::line("--- EvtDeviceCleanup exit");
}

// ---------------------------------------------------------------------------
// Queue callbacks
// ---------------------------------------------------------------------------

unsafe extern "C" fn evt_io_read(_queue: WDFQUEUE, request: WDFREQUEST, _length: usize) {
    trace::line("--- EvtIoRead (dispatch reaches a non-control path)");
    bump(|s| s.read_dispatched += 1);
    // SAFETY: the request is owned by this callback.
    unsafe { complete(request, STATUS_INVALID_DEVICE_REQUEST, 0) }
}

unsafe extern "C" fn evt_io_write(_queue: WDFQUEUE, request: WDFREQUEST, _length: usize) {
    trace::line("--- EvtIoWrite (dispatch reaches a non-control path)");
    bump(|s| s.write_dispatched += 1);
    // SAFETY: the request is owned by this callback.
    unsafe { complete(request, STATUS_INVALID_DEVICE_REQUEST, 0) }
}

unsafe extern "C" fn evt_io_device_control(
    _queue: WDFQUEUE,
    request: WDFREQUEST,
    output_len: usize,
    input_len: usize,
    ioctl_code: ULONG,
) {
    let code = ioctl_code;
    trace::raw("IOCTL-ENTRY");
    trace::linef(format_args!(
        "EvtIoDeviceControl code={code:#x} in_len={input_len} out_len={output_len}"
    ));

    match code {
        IOCTL_ECHO => unsafe { ioctl_echo(request) },
        IOCTL_CONNECT => unsafe { ioctl_connect(request) },
        IOCTL_RECV_PARK => unsafe { ioctl_park(request, true) },
        IOCTL_PARK_CANCELABLE => unsafe { ioctl_park(request, false) },
        IOCTL_ARM_TIMER => unsafe { ioctl_arm_timer(request) },
        IOCTL_STATS => unsafe { ioctl_stats(request) },
        IOCTL_RECV_BLOCK => unsafe { ioctl_recv_block(request) },
        _ => {
            // Same default the port must reproduce (PLAN.md §5 quirk #5): the
            // spike keeps the real driver's STATUS_INVALID_PARAMETER answer.
            unsafe { complete(request, STATUS_INVALID_PARAMETER, 0) };
        }
    }
}

/// A request cancelled while parked in the manual queue. Completing it here and
/// setting the cancel event is what the user-mode `CancelIoEx` is observed by.
unsafe extern "C" fn evt_io_canceled_on_queue(_queue: WDFQUEUE, request: WDFREQUEST) {
    trace::line("--- EvtIoCanceledOnQueue enter");
    bump(|s| s.cancel_events += 1);
    if let Some(event) = cancel_event() {
        // SAFETY: the event handle was created by this driver.
        unsafe {
            win32::SetEvent(event);
        }
    }
    // SAFETY: the request is owned by this callback.
    unsafe { complete(request, STATUS_CANCELLED, 0) };
}

unsafe extern "C" fn evt_timer(timer: WDFTIMER) {
    bump(|s| s.timer_fires += 1);
    let fires = snapshot().timer_fires;
    tlog!("--- EvtTimerFunc fires={fires} (WDF callbacks are being dispatched)");
    if let Some(event) = timer_event() {
        // SAFETY: event created by this driver.
        unsafe {
            win32::SetEvent(event);
        }
    }
    // Self-arming for the first three fires: this is the control that says
    // whether the host dispatches WDF callbacks at all, independently of I/O.
    if fires < 3 {
        // SAFETY: live timer handle; 200 ms in 100 ns units, negative = relative.
        unsafe {
            let _ = call_unsafe_wdf_function_binding!(WdfTimerStart, timer, -2_000_000i64);
        }
    }
}

/// The two "wakeup" events are kept in a tiny static so callbacks do not have to
/// walk the device context (there is none yet — that is M2/M3's job).
static TIMER_EVENT: AtomicUsize = AtomicUsize::new(0);
static CANCEL_EVENT: AtomicUsize = AtomicUsize::new(0);

fn timer_event() -> Option<HANDLE> {
    let raw = TIMER_EVENT.load(Ordering::SeqCst);
    (raw != 0).then_some(raw as HANDLE)
}

fn cancel_event() -> Option<HANDLE> {
    let raw = CANCEL_EVENT.load(Ordering::SeqCst);
    (raw != 0).then_some(raw as HANDLE)
}

// ---------------------------------------------------------------------------
// IOCTL bodies
// ---------------------------------------------------------------------------

unsafe fn ioctl_echo(request: WDFREQUEST) {
    let mut input: *mut c_void = ptr::null_mut();
    let mut input_len = 0usize;
    // SAFETY: `request` is the request presented to the callback.
    let in_status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestRetrieveInputBuffer,
            request,
            0usize,
            &mut input,
            &mut input_len,
        )
    };
    if !ok(in_status) {
        unsafe { complete(request, in_status, 0) };
        return;
    }

    let mut output: *mut c_void = ptr::null_mut();
    let mut output_len = 0usize;
    // SAFETY: as above.
    let out_status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestRetrieveOutputBuffer,
            request,
            0usize,
            &mut output,
            &mut output_len,
        )
    };
    if !ok(out_status) {
        unsafe { complete(request, out_status, 0) };
        return;
    }
    if output_len < input_len {
        unsafe { complete(request, STATUS_BUFFER_TOO_SMALL, 0) };
        return;
    }

    // SAFETY: WDF guarantees both buffers are valid for their reported lengths and
    // the output buffer is at least `input_len` bytes (checked above).
    unsafe { ptr::copy_nonoverlapping(input as *const u8, output as *mut u8, input_len) };
    bump(|s| {
        s.echo_calls += 1;
        s.echo_last_len = input_len as u64;
    });
    unsafe { complete(request, STATUS_SUCCESS, input_len) };
}

unsafe fn ioctl_connect(request: WDFREQUEST) {
    let mut input: *mut c_void = ptr::null_mut();
    let mut input_len = 0usize;
    // SAFETY: presented request.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestRetrieveInputBuffer,
            request,
            core::mem::size_of::<u32>(),
            &mut input,
            &mut input_len,
        )
    };
    if !ok(status) || input_len < core::mem::size_of::<u32>() {
        unsafe { complete(request, STATUS_INVALID_PARAMETER, 0) };
        return;
    }
    // SAFETY: at least 4 readable bytes were validated above.
    let port = unsafe { ptr::read_unaligned(input as *const u32) } as u16;

    // SAFETY: plain Winsock calls on a socket this function owns; every failure
    // path closes it before returning.
    let (connected, handle) = unsafe { connect_loopback(port) };
    if !connected {
        bump(|s| s.connect_fail += 1);
        unsafe { complete(request, STATUS_UNSUCCESSFUL, 0) };
        return;
    }

    SOCK.store(handle, Ordering::SeqCst);
    bump(|s| s.connect_ok += 1);
    trace::linef(format_args!("connected to 127.0.0.1:{port}"));
    unsafe { complete(request, STATUS_SUCCESS, 4) };
}

unsafe fn connect_loopback(port: u16) -> (bool, usize) {
    // SAFETY: all pointers refer to locals that outlive the calls.
    unsafe {
        let sock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if sock == INVALID_SOCKET {
            tlog!("socket() failed err={}", win32::WSAGetLastError());
            return (false, INVALID_SOCKET);
        }
        // TCP_NODELAY is set before connect, exactly as the real driver does.
        let nodelay: u8 = 1;
        if setsockopt(
            sock,
            IPPROTO_TCP,
            0x0001, // TCP_NODELAY
            &nodelay as *const u8 as *const core::ffi::c_char,
            core::mem::size_of::<u8>() as i32,
        ) != 0
        {
            tlog!("setsockopt TCP_NODELAY err={}", win32::WSAGetLastError());
        }
        let timeout: u32 = RECV_TIMEOUT_MS;
        if setsockopt(
            sock,
            SOL_SOCKET,
            SO_RCVTIMEO,
            &timeout as *const u32 as *const core::ffi::c_char,
            core::mem::size_of::<u32>() as i32,
        ) != 0
        {
            tlog!("setsockopt SO_RCVTIMEO err={}", win32::WSAGetLastError());
        }

        let addr = sockaddr_in {
            sin_family: AF_INET as i16,
            sin_port: htons(port),
            sin_addr: LOOPBACK_ADDR,
            sin_zero: [0; 8],
        };
        if connect(sock, &addr, core::mem::size_of::<sockaddr_in>() as i32) != 0 {
            tlog!("connect() failed err={}", win32::WSAGetLastError());
            closesocket(sock);
            return (false, INVALID_SOCKET);
        }

        // FD_READ/FD_CLOSE on the socket keep the event meaningful and let the
        // wait observe peer close, which is what a real read path needs.
        if let Some(event) = sock_event() {
            WSAEventSelect(sock, event, FD_READ | FD_CLOSE);
        }
        (true, sock as usize)
    }
}

unsafe fn ioctl_park(request: WDFREQUEST, wake: bool) {
    let park_queue = CTX.lock().map(|c| c.park_queue).unwrap_or(0);
    if park_queue == 0 {
        unsafe { complete(request, STATUS_UNSUCCESSFUL, 0) };
        return;
    }
    // SAFETY: both handles are live WDF objects owned by this driver.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestForwardToIoQueue,
            request,
            park_queue as WDFQUEUE,
        )
    };
    if !ok(status) {
        tlog!("WdfRequestForwardToIoQueue failed status={status:#x}");
        unsafe { complete(request, status, 0) };
        return;
    }
    trace::linef(format_args!("request parked wake={wake}"));
    if wake && let Some(event) = wake_event() {
        // SAFETY: event created by this driver.
        unsafe {
            win32::SetEvent(event);
        }
    }
}

unsafe fn ioctl_arm_timer(request: WDFREQUEST) {
    let mut input: *mut c_void = ptr::null_mut();
    let mut input_len = 0usize;
    // SAFETY: presented request.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestRetrieveInputBuffer,
            request,
            core::mem::size_of::<u32>(),
            &mut input,
            &mut input_len,
        )
    };
    if !ok(status) || input_len < core::mem::size_of::<u32>() {
        unsafe { complete(request, STATUS_INVALID_PARAMETER, 0) };
        return;
    }
    // SAFETY: 4 readable bytes validated above.
    let millis = unsafe { ptr::read_unaligned(input as *const u32) };
    let timer = CTX.lock().map(|c| c.timer).unwrap_or(0);
    if timer == 0 {
        unsafe { complete(request, STATUS_INVALID_DEVICE_REQUEST, 0) };
        return;
    }
    // WdfTimerStart takes a relative time in 100 ns units when negative.
    let due: i64 = -(i64::from(millis) * 10_000);
    // SAFETY: live timer handle.
    unsafe {
        let _ = call_unsafe_wdf_function_binding!(WdfTimerStart, timer as WDFTIMER, due);
    }
    trace::linef(format_args!("timer armed for {millis}ms"));
    unsafe { complete(request, STATUS_SUCCESS, 0) };
}

unsafe fn ioctl_stats(request: WDFREQUEST) {
    let mut output: *mut c_void = ptr::null_mut();
    let mut output_len = 0usize;
    // SAFETY: presented request.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestRetrieveOutputBuffer,
            request,
            core::mem::size_of::<SpikeStats>(),
            &mut output,
            &mut output_len,
        )
    };
    if !ok(status) || output_len < core::mem::size_of::<SpikeStats>() {
        unsafe { complete(request, STATUS_BUFFER_TOO_SMALL, 0) };
        return;
    }
    let stats = snapshot();
    // SAFETY: the output buffer is at least `size_of::<SpikeStats>()` bytes.
    unsafe { ptr::write_unaligned(output as *mut SpikeStats, stats) };
    unsafe { complete(request, STATUS_SUCCESS, core::mem::size_of::<SpikeStats>()) };
}

/// Arm a deliberate, unbounded `recv()` in the worker thread and answer this
/// request immediately. **No request is held** while `recv()` blocks, so device
/// removal has no outstanding IRP to defer — that is what made the previous run
/// report "Removed on reboot" instead of running `EvtDeviceCleanup` (M1 DoD 5).
unsafe fn ioctl_recv_block(request: WDFREQUEST) {
    if SOCK.load(Ordering::SeqCst) == INVALID_SOCKET {
        unsafe { complete(request, STATUS_INVALID_DEVICE_REQUEST, 0) };
        return;
    }
    RECV_BLOCK.store(true, Ordering::SeqCst);
    if let Some(event) = wake_event() {
        // SAFETY: event created by this driver.
        unsafe {
            win32::SetEvent(event);
        }
    }
    trace::line("recv block armed (no request held)");
    unsafe { complete(request, STATUS_SUCCESS, 0) }
}

unsafe fn complete(request: WDFREQUEST, status: NTSTATUS, information: usize) {
    // The Information value is logged before the call: if the client reports a
    // different transferred count, the disagreement is measurable rather than
    // guessed at (M1 defect-A diagnosis; see 04-spike-findings.md §5).
    trace::linef(format_args!(
        "complete status={status:#x} information={information}"
    ));
    // SAFETY: the caller owns `request` and completes it exactly once.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfRequestCompleteWithInformation,
            request,
            status,
            information as u64,
        );
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

struct WorkerHandles {
    park_queue: usize,
    events: [usize; WAIT_HANDLES],
}

static WAKE_EVENT: AtomicUsize = AtomicUsize::new(0);
static SOCK_EVENT: AtomicUsize = AtomicUsize::new(0);
static STOP_EVENT: AtomicUsize = AtomicUsize::new(0);
/// Set by `IOCTL_RECV_BLOCK`: the worker enters a blocking `recv()` with no
/// request in hand (M1 DoD 5).
static RECV_BLOCK: AtomicBool = AtomicBool::new(false);

fn stop_event() -> Option<HANDLE> {
    let raw = STOP_EVENT.load(Ordering::SeqCst);
    (raw != 0).then_some(raw as HANDLE)
}

fn wake_event() -> Option<HANDLE> {
    let raw = WAKE_EVENT.load(Ordering::SeqCst);
    (raw != 0).then_some(raw as HANDLE)
}

fn sock_event() -> Option<HANDLE> {
    let raw = SOCK_EVENT.load(Ordering::SeqCst);
    (raw != 0).then_some(raw as HANDLE)
}

fn worker_main(handles: WorkerHandles) {
    let events: [HANDLE; WAIT_HANDLES] = handles.events.map(|handle| handle as HANDLE);
    WAKE_EVENT.store(handles.events[IDX_WAKE], Ordering::SeqCst);
    SOCK_EVENT.store(handles.events[IDX_SOCK], Ordering::SeqCst);
    TIMER_EVENT.store(handles.events[IDX_TIMER], Ordering::SeqCst);
    CANCEL_EVENT.store(handles.events[IDX_CANCEL], Ordering::SeqCst);
    STOP_EVENT.store(handles.events[IDX_STOP], Ordering::SeqCst);
    trace::line("--- worker thread start");

    loop {
        // SAFETY: six valid event handles, array outlives the call.
        let result =
            unsafe { WSAWaitForMultipleEvents(WAIT_HANDLES as u32, events.as_ptr(), 0, 500, 0) };
        if result == WSA_WAIT_TIMEOUT {
            continue;
        }
        if result == WSA_WAIT_FAILED {
            bump(|s| s.wait_failed += 1);
            tlog!("WSAWaitForMultipleEvents failed err={}", unsafe {
                win32::WSAGetLastError()
            });
            break;
        }
        let index = (result - WSA_WAIT_EVENT_0) as usize;
        bump(|s| {
            s.wait_iterations += 1;
            s.wait_last_index = index as u64;
        });
        // WSA events are **manual-reset**: a signaled event stays signaled, and
        // WSAWaitForMultipleEvents always reports the lowest signaled index. An
        // unreset wake event therefore starves the whole wait — the first run
        // never observed the stop event and the cleanup join timed out. Reset the
        // signalled event before handling it (`WSAEnumNetworkEvents` for the
        // socket event: it clears the event *and* the recorded network events).
        if index < WAIT_HANDLES {
            // SAFETY: `events` holds WAIT_HANDLES valid WSA event handles.
            unsafe {
                if index == IDX_SOCK {
                    let sock = SOCK.load(Ordering::SeqCst);
                    if sock != INVALID_SOCKET {
                        let mut network: win32::WSANETWORKEVENTS =
                            core::mem::zeroed::<win32::WSANETWORKEVENTS>();
                        let rc = WSAEnumNetworkEvents(sock as SOCKET, events[index], &mut network);
                        if rc == 0 && (network.lNetworkEvents & FD_CLOSE) != 0 {
                            // The peer closed. An event-select socket that has
                            // seen FD_CLOSE keeps re-signalling, and because the
                            // wait reports the *lowest* signalled index it would
                            // starve the other five slots for ever. The real
                            // driver closes the socket here (CloseNetwork);
                            // the spike does the same so the wake ordering is
                            // observable.
                            SOCK.store(INVALID_SOCKET, Ordering::SeqCst);
                            let _ = shutdown(sock as SOCKET, SD_BOTH);
                            closesocket(sock as SOCKET);
                            trace::line("socket closed on FD_CLOSE");
                        }
                    } else {
                        // The socket is gone (cleanup closed it), so the network
                        // events cannot be consumed — reset the event by hand or
                        // the wait would report this index for ever and never see
                        // the stop event.
                        WSAResetEvent(events[index]);
                    }
                } else if index != IDX_STOP {
                    WSAResetEvent(events[index]);
                }
            }
        }
        match index {
            IDX_WAKE => {
                if RECV_BLOCK.swap(false, Ordering::SeqCst) {
                    blocking_recv();
                } else {
                    drain_parked(&handles);
                }
            }
            IDX_SOCK => bump(|s| s.sock_events += 1),
            IDX_TIMER => bump(|s| s.timer_wakes += 1),
            IDX_CANCEL => bump(|s| s.cancel_seen += 1),
            IDX_STOP => {
                bump(|s| s.stop_seen += 1);
                trace::line("worker: stop event observed");
                break;
            }
            _ => bump(|s| s.dummy_hits += 1),
        }
    }
    trace::line("--- worker thread exit");
}

/// Retrieve every parked request and complete it from this thread with `recv()`.
fn drain_parked(handles: &WorkerHandles) {
    loop {
        let mut request: WDFREQUEST = WDF_NO_HANDLE.cast();
        // SAFETY: live manual queue handle; `request` starts null.
        let status = unsafe {
            call_unsafe_wdf_function_binding!(
                WdfIoQueueRetrieveNextRequest,
                handles.park_queue as WDFQUEUE,
                &mut request,
            )
        };
        if !ok(status) {
            break;
        }
        bump(|s| s.park_retrieved += 1);

        let sock = SOCK.load(Ordering::SeqCst);
        if sock == INVALID_SOCKET {
            bump(|s| s.park_failed += 1);
            // SAFETY: retrieved request is owned by this thread.
            unsafe { complete(request, STATUS_CANCELLED, 0) };
            continue;
        }

        let mut buf = [0u8; PAYLOAD_MAX];
        // The socket is non-blocking: `WSAEventSelect` puts it in that mode, so a
        // bare recv() returns WSAEWOULDBLOCK before the peer's bytes arrive (the
        // first spike run recorded exactly that, `err=10035`). Wait for FD_READ
        // on the socket event and retry — the pattern the real read path uses.
        // SAFETY: the socket is owned by this driver; `buf` is PAYLOAD_MAX bytes.
        let mut received = unsafe { recv(sock as SOCKET, buf.as_mut_ptr(), PAYLOAD_MAX as i32, 0) };
        if received < 0 {
            let err = unsafe { win32::WSAGetLastError() };
            if err == 10035 && wait_for_socket_read(5_000) {
                // SAFETY: as above.
                received = unsafe { recv(sock as SOCKET, buf.as_mut_ptr(), PAYLOAD_MAX as i32, 0) };
            }
        }
        if received > 0 {
            let len = received as usize;
            bump(|s| {
                s.recv_calls += 1;
                s.recv_bytes += len as u64;
            });
            let mut output: *mut c_void = ptr::null_mut();
            let mut output_len = 0usize;
            // SAFETY: retrieved request is owned by this thread.
            let out_status = unsafe {
                call_unsafe_wdf_function_binding!(
                    WdfRequestRetrieveOutputBuffer,
                    request,
                    len,
                    &mut output,
                    &mut output_len,
                )
            };
            if ok(out_status) && output_len >= len {
                // SAFETY: output buffer is at least `len` bytes (checked).
                unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), output as *mut u8, len) };
                bump(|s| s.park_completed += 1);
                unsafe { complete(request, STATUS_SUCCESS, len) };
            } else {
                bump(|s| s.park_failed += 1);
                unsafe { complete(request, STATUS_BUFFER_TOO_SMALL, 0) };
            }
        } else {
            let err = unsafe { win32::WSAGetLastError() };
            // WSAETIMEDOUT (10060) and WSAECONNRESET (10054) are the two ways a
            // read with SO_RCVTIMEO ends when the peer sends nothing.
            bump(|s| {
                if err == 10060 {
                    s.recv_timeouts += 1;
                } else {
                    s.recv_errors += 1;
                }
                s.park_failed += 1;
            });
            tlog!("recv ended received={received} err={err}");
            let status = if err == 10060 {
                STATUS_IO_TIMEOUT
            } else {
                STATUS_UNSUCCESSFUL
            };
            unsafe { complete(request, status, 0) };
        }
    }
}

/// Wait for `FD_READ` on the driver's socket event, bounded. Returns true if the
/// event fired (or is already set), false on timeout/failure.
fn wait_for_socket_read(timeout_ms: u32) -> bool {
    let Some(event) = sock_event() else {
        return false;
    };
    let events = [event];
    // SAFETY: one valid event handle; the array outlives the call.
    let result = unsafe { WSAWaitForMultipleEvents(1, events.as_ptr(), 0, timeout_ms, 0) };
    result == WSA_WAIT_EVENT_0
}

/// The deliberate blocked `recv()` for M1 DoD 5: no request is held, the socket
/// is switched back to blocking mode, and the timeout is cleared so only
/// `EvtDeviceCleanup`'s `shutdown()` can end it.
fn blocking_recv() {
    let sock = SOCK.load(Ordering::SeqCst);
    if sock == INVALID_SOCKET {
        return;
    }
    let mut blocking: u32 = 0;
    let no_timeout: u32 = 0;
    // SAFETY: the socket handle is owned by this driver.
    unsafe {
        // `WSAEventSelect` puts the socket in non-blocking mode and keeps it
        // there until event selection is disabled — `FIONBIO 0` alone is not
        // enough (the first run recorded `recv blocked end ... err=10035`
        // WSAEWOULDBLOCK because of exactly that). Disable event selection,
        // switch to blocking, and clear the 5 s read timeout.
        if let Some(event) = sock_event() {
            WSAEventSelect(sock as SOCKET, event, 0);
        }
        win32::ioctlsocket(sock as SOCKET, win32::FIONBIO, &mut blocking);
        setsockopt(
            sock as SOCKET,
            SOL_SOCKET,
            SO_RCVTIMEO,
            &no_timeout as *const u32 as *const core::ffi::c_char,
            core::mem::size_of::<u32>() as i32,
        );
    }
    bump(|s| s.recv_block_started += 1);
    trace::line("recv blocked start (no request held)");
    let mut buf = [0u8; PAYLOAD_MAX];
    // SAFETY: the socket is owned by this driver; `buf` is PAYLOAD_MAX bytes.
    let received = unsafe { recv(sock as SOCKET, buf.as_mut_ptr(), PAYLOAD_MAX as i32, 0) };
    let err = unsafe { win32::WSAGetLastError() };
    bump(|s| s.recv_block_ended += 1);
    tlog!("recv blocked end received={received} err={err}");
}

// Keep the handle-closing helpers referenced so they are not dead code: events
// are closed by the framework when the device object is deleted, and a spike
// that closes them early would race the wait loop.
#[allow(dead_code)]
fn close_events(events: &[HANDLE; WAIT_HANDLES]) {
    for event in events {
        // SAFETY: caller passes handles created by WSACreateEvent.
        unsafe {
            WSACloseEvent(*event);
        }
    }
}
