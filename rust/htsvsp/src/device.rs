//! `EvtDeviceAdd` — the device, its COM-port identity and the resources it owns.
//!
//! Maps `ComPort/device.cpp` + `ComPort/device.h` (PLAN.md §2.2, M3): the `DEVICE_CONTEXT`
//! becomes [`DeviceContext`]; `DeviceCreate`/`DeviceConfigure`/`DeviceGetPdoName`/
//! `DeviceWriteLegacyHardwareKey`/`EvtDeviceCleanup` and the serial-register accessors become
//! the functions below; and the C++ `goto Exit` idiom becomes `Result` + guards that close
//! themselves.
//!
//! The three exposures M3 is judged on, all from `DeviceConfigure`:
//!
//! 1. `WdfDeviceCreateDeviceInterface(GUID_DEVINTERFACE_COMPORT)` — what `vspControl
//!    --listDevices` enumerates (`device.cpp:225`).
//! 2. `PortName` out of the hardware key, then `WdfDeviceCreateSymbolicLink(\DosDevices\Global\COMx)`
//!    — what `CreateFile("\\.\COMx")` and `vspControl --listports` resolve (`device.cpp:239`).
//! 3. `HARDWARE\DEVICEMAP\SERIALCOMM`, value name = the PDO name, value = `COMx` — the
//!    serial-port database (`device.cpp:463`). `EvtDeviceCleanup` (`device.cpp:542`) removes
//!    the value and closes the key; the empty key itself stays, for this port and for the C++
//!    alike, because `WdfRegistryRemoveKey` cannot work from a UMDF driver (decision
//!    2026-12-24, PLAN.md M3).
//!
//! What M4 added and M5 extends: the queues (`queue.rs`), the request context the read path
//! needs (`REQUEST_CONTEXT`), the file-object cleanup callback F9 requires, and the four
//! thread primitives the reader thread waits on — device lifetime, never closed by a
//! transport teardown (F11).
//!
//! ## The counters
//!
//! `HTS_VSP_REPORT`'s fields are `INT64` counters bumped from two threads at once (the reader
//! and whichever queue callback is running), so they are `AtomicI64` here and a
//! [`Stats::snapshot`] builds the ABI structure when `IOCTL_HTSVSP_REPORT` asks for it. The C++
//! bumps plain `INT64`s and calls that a race it can live with; in Rust the same code would be
//! undefined behaviour, and the counters are what the milestone's data-path test asserts on.

use core::ptr;
use core::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering};

use htsvsp_abi::{HTS_VSP_REPORT, HTS_VSP_TRANSPORT_NONE};
use htsvsp_wdf::nt::{
    STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER, STATUS_UNSUCCESSFUL, nt_success,
};
use htsvsp_wdf::property::{MAX_PDO_NAME_LENGTH, physical_device_object_name};
use htsvsp_wdf::registry::{KEY_QUERY_VALUE, KEY_SET_VALUE, RegistryKey, SERIAL_DEVICE_MAP};
use htsvsp_wdf::unicode::{
    COM_PORT_NAME_LENGTH, FixedUnicodeString, REG_VALUENAME_PORTNAME, symbolic_link_name,
};
use htsvsp_wdf::win32::{close_handle, create_event, set_event};
use wdk_sys::{
    HANDLE, NTSTATUS, ULONG, WDF_FILEOBJECT_CONFIG, WDF_NO_HANDLE, WDF_OBJECT_ATTRIBUTES,
    WDF_TIMER_CONFIG, WDFDEVICE, WDFDEVICE_INIT, WDFDRIVER, WDFOBJECT, WDFQUEUE, WDFTIMER,
    call_unsafe_wdf_function_binding,
};

use crate::driver::GLOBALS;
use crate::network::client::{ClientThreadSlot, ReadPath};
use crate::queue::REQUEST_CONTEXT;

/// The device interface class the shipping driver registers, so the same tooling
/// (`vspControl --listDevices`, which enumerates this class) sees the Rust device.
const GUID_DEVINTERFACE_COMPORT: wdk_sys::GUID = wdk_sys::GUID {
    Data1: 0x86e0_d1e0,
    Data2: 0x8089,
    Data3: 0x11d0,
    Data4: [0x9c, 0xe4, 0x08, 0x00, 0x3e, 0x30, 0x1f, 0x73],
};

/// `WdfFileObjectWdfCannotUseFsContexts` (`wdfdevice.h:675`, spike §4.1): the only file-object
/// class a UMDF driver that does not use `FsContext`s may declare.
const FILE_OBJECT_CLASS_WDF_CANNOT_USE_FS_CONTEXTS: wdk_sys::WDF_FILEOBJECT_CLASS =
    wdk_sys::_WDF_FILEOBJECT_CLASS::WdfFileObjectWdfCannotUseFsContexts;

/// `HTS_VSP_REPORT`'s live counters.
///
/// Every field is a counter the data path bumps from either the reader thread or a queue
/// callback; `traceLevel`, `waitUnits` and `transportState` are filled in at snapshot time
/// because they are current state, not history.
pub struct Stats {
    pub bytes_written: AtomicI64,
    pub bytes_read: AtomicI64,
    pub interval_timer_events: AtomicI64,
    pub total_timer_events: AtomicI64,
    pub total_socket_events: AtomicI64,
    pub sock_read_events: AtomicI64,
    pub sock_recv_data: AtomicI64,
    pub read_queue_events: AtomicI64,
    pub read_dequeue: AtomicI64,
    pub wait_timeouts: AtomicI64,
    pub peer_disconnects: AtomicI64,
    pub reconnects: AtomicI64,
    pub reconnect_give_ups: AtomicI64,
    pub reads_no_transport: AtomicI64,
    pub queue_drains: AtomicI64,
    pub file_cleanups: AtomicI64,
}

impl Stats {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes_written: AtomicI64::new(0),
            bytes_read: AtomicI64::new(0),
            interval_timer_events: AtomicI64::new(0),
            total_timer_events: AtomicI64::new(0),
            total_socket_events: AtomicI64::new(0),
            sock_read_events: AtomicI64::new(0),
            sock_recv_data: AtomicI64::new(0),
            read_queue_events: AtomicI64::new(0),
            read_dequeue: AtomicI64::new(0),
            wait_timeouts: AtomicI64::new(0),
            peer_disconnects: AtomicI64::new(0),
            reconnects: AtomicI64::new(0),
            reconnect_give_ups: AtomicI64::new(0),
            reads_no_transport: AtomicI64::new(0),
            queue_drains: AtomicI64::new(0),
            file_cleanups: AtomicI64::new(0),
        }
    }

    /// The ABI structure `IOCTL_HTSVSP_REPORT` copies out.
    ///
    /// The three live fields are passed in because they are `Globals`/device state at the
    /// moment of the call, exactly as `queue.cpp:442-444` sets them.
    #[must_use]
    pub fn snapshot(
        &self,
        trace_level: u32,
        wait_units: u32,
        transport_state: u32,
    ) -> HTS_VSP_REPORT {
        HTS_VSP_REPORT {
            bytesWritten: self.bytes_written.load(Ordering::SeqCst),
            bytesRead: self.bytes_read.load(Ordering::SeqCst),
            intervalTimerEvents: self.interval_timer_events.load(Ordering::SeqCst),
            totalTimerEvents: self.total_timer_events.load(Ordering::SeqCst),
            totalSocketEvents: self.total_socket_events.load(Ordering::SeqCst),
            sockReadEvents: self.sock_read_events.load(Ordering::SeqCst),
            sockRecvData: self.sock_recv_data.load(Ordering::SeqCst),
            readQueueEvents: self.read_queue_events.load(Ordering::SeqCst),
            readDequeue: self.read_dequeue.load(Ordering::SeqCst),
            waitTimeouts: self.wait_timeouts.load(Ordering::SeqCst),
            traceLevel: trace_level,
            waitUnits: wait_units,
            peerDisconnects: self.peer_disconnects.load(Ordering::SeqCst),
            reconnects: self.reconnects.load(Ordering::SeqCst),
            reconnectGiveUps: self.reconnect_give_ups.load(Ordering::SeqCst),
            readsNoTransport: self.reads_no_transport.load(Ordering::SeqCst),
            queueDrains: self.queue_drains.load(Ordering::SeqCst),
            fileCleanups: self.file_cleanups.load(Ordering::SeqCst),
            transportState: i64::from(transport_state),
        }
    }
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

/// `ComPort/device.h`'s `DEVICE_CONTEXT`, field for field, minus the M6 members (the
/// listener, the accept thread, `WSACleanup`).
///
/// `#[repr(C)]` because WDF allocates the storage as raw bytes: the layout is the contract
/// between the framework and [`DEVICE_CONTEXT`]. The fields are private and are only ever
/// reached through the accessors, so `queue.rs` cannot hand a `&mut` to two fields at once by
/// accident.
///
/// Cross-thread fields are atomics (`client_socket`, `transport_state`, the counters); the
/// read-path state that only the reader thread mutates lives in a heap [`ReadPath`] instead,
/// so a `&mut DeviceContext` never aliases it.
#[repr(C)]
pub struct DeviceContext {
    /// The device whose context this is — the C++ keeps it for the timer callbacks.
    device: WDFDEVICE,

    // -- the serial registers `queue.cpp` reads and writes (accessors below) ---------
    baud_rate: u32,
    modem_control_register: u32,
    fifo_control_register: u32,
    line_control_register: u32,
    valid_data_mask: u8,
    timeouts: htsvsp_abi::SERIAL_TIMEOUTS,

    // -- device exposure state ------------------------------------------------------
    /// `PortName` out of the hardware key (`COMx`).
    port_name: FixedUnicodeString<COM_PORT_NAME_LENGTH>,
    /// The PDO name: a trace line and the *value name* in `SERIALCOMM`.
    pdo_name: FixedUnicodeString<MAX_PDO_NAME_LENGTH>,
    /// True once `DeviceWriteLegacyHardwareKey` succeeded.
    created_legacy_device_map: bool,

    // -- the WDF timers the read path runs on and the events they signal ------------
    interval_timer: Option<wdk::wdf::Timer>,
    interval_timer_event: HANDLE,
    total_timer: Option<wdk::wdf::Timer>,
    total_timer_event: HANDLE,

    // -- the queues (M4, M5) --------------------------------------------------------
    /// The manual queue `IOCTL_SERIAL_WAIT_ON_MASK` parks its request in (`queue.cpp:163`).
    wait_mask_queue: WDFQUEUE,
    /// The manual queue a read is parked in until the reader thread takes it
    /// (`queue.cpp:130`), with `WdfIoQueueReadyNotify` on its handle.
    read_queue: WDFQUEUE,

    // -- the data path (M5) ---------------------------------------------------------
    /// `deviceContext->ThreadEvent` — manual reset, the terminate latch.
    thread_event: HANDLE,
    /// `deviceContext->ClientSocketEvent` — the `WSAEventSelect` event.
    client_socket_event: HANDLE,
    /// `deviceContext->ServiceSocketEvent` — the listener's `WSAEventSelect` event (M6).
    service_socket_event: HANDLE,
    /// Set by the reader thread when it leaves the loop in service mode, so the accept loop can
    /// reap the dead connection and accept the next peer (`ServiceThread`'s third handle,
    /// `network.cpp:1009`). Manual reset: the accept loop clears it before it spawns a thread.
    client_exited_event: HANDLE,
    /// `deviceContext->ReadQueueEvent` — auto reset, signalled when a read is parked.
    read_queue_event: HANDLE,
    /// `deviceContext->CancelEvent` — auto reset, signalled by the cancel callback.
    cancel_event: HANDLE,
    /// `deviceContext->ClientSocket` — `INVALID_SOCKET` when there is no connection.
    client_socket: AtomicUsize,
    /// `deviceContext->ServiceSocket` — the listener (M6), `INVALID_SOCKET` when there is none.
    service_socket: AtomicUsize,
    /// The read-path state only the reader thread mutates while it runs.
    read_path: *mut ReadPath,
    /// `deviceContext->ThreadHandle` — the transport thread: the reader in client mode, the
    /// accept loop in service mode.
    transport_thread: *mut ClientThreadSlot,
    /// `deviceContext->ClientThreadHandle` — the reader the accept loop spawns for one
    /// connection in service mode (M6). Unused in client mode.
    client_reader_thread: *mut ClientThreadSlot,

    /// The counters `IOCTL_HTSVSP_REPORT` copies out.
    pub stats: Stats,
    /// `HTS_VSP_TRANSPORT_*`, read and written from both threads.
    transport_state: AtomicU32,
}

// SAFETY: the context is reachable from the reader thread only through raw pointers derived
// from the WDF device object; every field that thread touches is either an atomic or state it
// owns while it runs (see `network/client.rs`).
unsafe impl Sync for DeviceContext {}
// SAFETY: as above.
unsafe impl Send for DeviceContext {}

htsvsp_wdf::wdf_declare_context_type!(pub static DEVICE_CONTEXT: DeviceContext);

#[allow(dead_code)] // the ioctl handlers and the read path are the callers of the accessors.
impl DeviceContext {
    /// The C++ `RtlZeroMemory(deviceContext, sizeof(DEVICE_CONTEXT))` right after
    /// `WdfDeviceCreate`, then `Device = device` (`device.cpp:172-174`).
    fn zeroed(device: WDFDEVICE) -> Self {
        Self {
            device,
            baud_rate: 0,
            modem_control_register: 0,
            fifo_control_register: 0,
            line_control_register: 0,
            valid_data_mask: 0,
            timeouts: htsvsp_abi::SERIAL_TIMEOUTS {
                ReadIntervalTimeout: 0,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 0,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 0,
            },
            port_name: FixedUnicodeString::new(),
            pdo_name: FixedUnicodeString::new(),
            created_legacy_device_map: false,
            interval_timer: None,
            interval_timer_event: ptr::null_mut(),
            total_timer: None,
            total_timer_event: ptr::null_mut(),
            wait_mask_queue: WDF_NO_HANDLE.cast(),
            read_queue: WDF_NO_HANDLE.cast(),
            thread_event: ptr::null_mut(),
            client_socket_event: ptr::null_mut(),
            service_socket_event: ptr::null_mut(),
            client_exited_event: ptr::null_mut(),
            read_queue_event: ptr::null_mut(),
            cancel_event: ptr::null_mut(),
            client_socket: AtomicUsize::new(htsvsp_wdf::win32::INVALID_SOCKET),
            service_socket: AtomicUsize::new(htsvsp_wdf::win32::INVALID_SOCKET),
            read_path: ptr::null_mut(),
            transport_thread: ptr::null_mut(),
            client_reader_thread: ptr::null_mut(),
            stats: Stats::new(),
            transport_state: AtomicU32::new(HTS_VSP_TRANSPORT_NONE),
        }
    }

    /// The device handle this context belongs to.
    #[must_use]
    pub fn device(&self) -> WDFDEVICE {
        self.device
    }

    /// `GetBaudRate` (`device.cpp:616`).
    #[must_use]
    pub fn baud_rate(&self) -> u32 {
        self.baud_rate
    }

    /// `SetBaudRate` (`device.cpp:624`).
    pub fn set_baud_rate(&mut self, baud_rate: u32) {
        self.baud_rate = baud_rate;
    }

    /// `GetModemControlRegisterPtr` (`device.cpp:633`).
    pub fn modem_control_register(&mut self) -> &mut u32 {
        &mut self.modem_control_register
    }

    /// `GetFifoControlRegisterPtr` (`device.cpp:641`).
    pub fn fifo_control_register(&mut self) -> &mut u32 {
        &mut self.fifo_control_register
    }

    /// `GetLineControlRegisterPtr` (`device.cpp:649`).
    pub fn line_control_register(&mut self) -> &mut u32 {
        &mut self.line_control_register
    }

    /// `SetValidDataMask` (`device.cpp:657`).
    pub fn set_valid_data_mask(&mut self, mask: u8) {
        self.valid_data_mask = mask;
    }

    /// `SetTimeouts` (`device.cpp:666`).
    pub fn set_timeouts(&mut self, timeouts: htsvsp_abi::SERIAL_TIMEOUTS) {
        self.timeouts = timeouts;
    }

    /// `GetTimeouts` (`device.cpp:679`).
    #[must_use]
    pub fn timeouts(&self) -> htsvsp_abi::SERIAL_TIMEOUTS {
        self.timeouts
    }

    /// `COMx`, as read from the hardware key.
    #[must_use]
    pub fn port_name(&self) -> &FixedUnicodeString<COM_PORT_NAME_LENGTH> {
        &self.port_name
    }

    /// The PDO name, which is also the `SERIALCOMM` value name.
    #[must_use]
    pub fn pdo_name(&self) -> &FixedUnicodeString<MAX_PDO_NAME_LENGTH> {
        &self.pdo_name
    }

    /// The wait-mask manual queue `IOCTL_SERIAL_WAIT_ON_MASK` parks into
    /// (`queue.cpp:163`, `queueContext->WaitMaskQueue`).
    #[must_use]
    pub fn wait_mask_queue(&self) -> WDFQUEUE {
        self.wait_mask_queue
    }

    /// The manual queue a pending read waits in (`queueContext->ReadQueue`).
    #[must_use]
    pub fn read_queue(&self) -> WDFQUEUE {
        self.read_queue
    }

    /// Recorded once by `queue::create`.
    pub fn set_queues(&mut self, read_queue: WDFQUEUE, wait_mask_queue: WDFQUEUE) {
        self.read_queue = read_queue;
        self.wait_mask_queue = wait_mask_queue;
    }

    /// `deviceContext->IntervalTimer` (`device.cpp:391`).
    #[must_use]
    pub fn interval_timer(&self) -> Option<&wdk::wdf::Timer> {
        self.interval_timer.as_ref()
    }

    /// The auto-reset event `EvtIntervalTimer` signals.
    #[must_use]
    pub fn interval_timer_event(&self) -> HANDLE {
        self.interval_timer_event
    }

    /// `deviceContext->TotalTimer` (`device.cpp:410`).
    #[must_use]
    pub fn total_timer(&self) -> Option<&wdk::wdf::Timer> {
        self.total_timer.as_ref()
    }

    /// The auto-reset event `EvtTotalTimer` signals.
    #[must_use]
    pub fn total_timer_event(&self) -> HANDLE {
        self.total_timer_event
    }

    /// `deviceContext->ThreadEvent` — the manual-reset terminate latch.
    #[must_use]
    pub fn thread_event(&self) -> HANDLE {
        self.thread_event
    }

    /// `deviceContext->ClientSocketEvent`.
    #[must_use]
    pub fn client_socket_event(&self) -> HANDLE {
        self.client_socket_event
    }

    /// `deviceContext->ReadQueueEvent`.
    #[must_use]
    pub fn read_queue_event(&self) -> HANDLE {
        self.read_queue_event
    }

    /// `deviceContext->ServiceSocketEvent` (M6).
    #[must_use]
    pub fn service_socket_event(&self) -> HANDLE {
        self.service_socket_event
    }

    /// The event the reader thread sets when it leaves a service-mode connection.
    #[must_use]
    pub fn client_exited_event(&self) -> HANDLE {
        self.client_exited_event
    }

    /// `deviceContext->CancelEvent`.
    #[must_use]
    pub fn cancel_event(&self) -> HANDLE {
        self.cancel_event
    }

    /// `deviceContext->ClientSocket`, atomically.
    #[must_use]
    pub fn client_socket(&self) -> htsvsp_wdf::win32::Socket {
        self.client_socket.load(Ordering::SeqCst)
    }

    /// Record a new connection, or `INVALID_SOCKET`.
    pub fn set_client_socket(&self, socket: htsvsp_wdf::win32::Socket) {
        self.client_socket.store(socket, Ordering::SeqCst);
    }

    /// `deviceContext->ServiceSocket`, atomically (M6: both the accept loop and a teardown
    /// touch it).
    #[must_use]
    pub fn service_socket(&self) -> htsvsp_wdf::win32::Socket {
        self.service_socket.load(Ordering::SeqCst)
    }

    /// Record the listener, or `INVALID_SOCKET`.
    pub fn set_service_socket(&self, socket: htsvsp_wdf::win32::Socket) {
        self.service_socket.store(socket, Ordering::SeqCst);
    }

    /// The heap-allocated read path. Never null after `EvtDeviceAdd`.
    #[must_use]
    pub fn read_path(&self) -> *mut ReadPath {
        self.read_path
    }

    /// `deviceContext->ThreadHandle`: the transport thread's handle slot.
    #[must_use]
    pub fn thread_slot_mut(&mut self) -> &mut ClientThreadSlot {
        debug_assert!(!self.transport_thread.is_null());
        // SAFETY: allocated in `device_create` and freed in `evt_device_cleanup`, after the
        // thread has been joined; the `&mut self` borrow excludes every other user.
        unsafe { &mut *self.transport_thread }
    }

    /// `deviceContext->ClientThreadHandle`: the per-connection reader the accept loop starts.
    #[must_use]
    pub fn reader_slot_mut(&mut self) -> &mut ClientThreadSlot {
        debug_assert!(!self.client_reader_thread.is_null());
        // SAFETY: as above.
        unsafe { &mut *self.client_reader_thread }
    }

    /// Is the transport thread (`ThreadHandle`) still running?
    ///
    /// # Safety
    /// The context must be live and the slot allocated by `EvtDeviceAdd`.
    #[must_use]
    pub unsafe fn transport_thread_running(&self) -> bool {
        if self.transport_thread.is_null() {
            return false;
        }
        // SAFETY: the caller's contract; reading the slot does not move its handle.
        unsafe { (*self.transport_thread).is_running() }
    }

    /// Is the per-connection reader (`ClientThreadHandle`) still running?
    ///
    /// # Safety
    /// As [`Self::transport_thread_running`].
    #[must_use]
    pub unsafe fn connection_thread_running(&self) -> bool {
        if self.client_reader_thread.is_null() {
            return false;
        }
        // SAFETY: as above.
        unsafe { (*self.client_reader_thread).is_running() }
    }

    /// True when all four read-path primitives exist. They are created by `EvtDeviceAdd` and
    /// never closed by a transport teardown (F11), so this is a guard, not a repair.
    ///
    /// # Safety
    /// The context must be live.
    #[must_use]
    pub unsafe fn thread_primitives_ready(&self) -> bool {
        !self.thread_event.is_null()
            && !self.client_socket_event.is_null()
            && !self.service_socket_event.is_null()
            && !self.client_exited_event.is_null()
            && !self.read_queue_event.is_null()
            && !self.cancel_event.is_null()
    }

    /// `deviceContext->TransportState`.
    #[must_use]
    pub fn transport_state(&self) -> u32 {
        self.transport_state.load(Ordering::SeqCst)
    }

    /// Set by `IOCTL_HTSVSP_CONFIGURE`, the socket lifecycle and the re-dial path.
    pub fn set_transport_state(&self, state: u32) {
        self.transport_state.store(state, Ordering::SeqCst);
    }

    /// The ABI report `IOCTL_HTSVSP_REPORT` copies out, with the three live fields filled in.
    #[must_use]
    pub fn stats_snapshot(&self) -> HTS_VSP_REPORT {
        self.stats.snapshot(
            GLOBALS.trace_level(),
            GLOBALS.wait_units(),
            self.transport_state(),
        )
    }
}

/// WDF calls this once per device instance when the driver is loaded against one.
/// `EvtDeviceAdd` in `ComPort/driver.cpp:74`: create, then configure.
///
/// # Safety
/// Called by the framework with a valid init structure pointer.
pub unsafe extern "C" fn evt_driver_device_add(
    _driver: WDFDRIVER,
    mut device_init: *mut WDFDEVICE_INIT,
) -> NTSTATUS {
    GLOBALS
        .device_adds
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);

    // SAFETY: `device_init` is the framework's pointer, valid for this callback.
    crate::trace!("EvtDeviceAdd: device_create");
    let device = match unsafe { device_create(&mut device_init) } {
        Ok(device) => device,
        Err(status) => {
            crate::trace!("EvtDeviceAdd: device_create failed {status:#x}");
            return status;
        }
    };

    // SAFETY: `device` was just created and is live until this callback returns.
    let status = unsafe { device_configure(device) };
    if !nt_success(status) {
        crate::trace!("EvtDeviceAdd: device_configure failed {status:#x}");
        return status;
    }

    GLOBALS
        .configured
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    0
}

/// `DeviceCreate` (`device.cpp:93`): the device with our context attached.
unsafe fn device_create(device_init: &mut *mut WDFDEVICE_INIT) -> Result<WDFDEVICE, NTSTATUS> {
    // `WdfDeviceInitSetRequestAttributes` (`device.cpp:128`): every request carries
    // `REQUEST_CONTEXT`, which is where the read path keeps the caller's buffer.
    let mut request_attributes = REQUEST_CONTEXT.attributes(
        None,
        wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeNone,
    );
    // SAFETY: the init structure is live for the whole of `EvtDeviceAdd`.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetRequestAttributes,
            *device_init,
            &mut request_attributes
        );
    }

    // `WdfDeviceInitSetFileObjectConfig` (`device.cpp:137-154`): F9's cleanup callback, which
    // is what lets the driver complete reads whose handle has gone away.
    let mut file_object_config = WDF_FILEOBJECT_CONFIG {
        Size: core::mem::size_of::<WDF_FILEOBJECT_CONFIG>() as ULONG,
        EvtDeviceFileCreate: None,
        EvtFileClose: None,
        EvtFileCleanup: Some(crate::queue::evt_file_cleanup),
        AutoForwardCleanupClose: wdk_sys::_WDF_TRI_STATE::WdfUseDefault,
        FileObjectClass: FILE_OBJECT_CLASS_WDF_CANNOT_USE_FS_CONTEXTS,
    };
    let mut file_object_attributes = WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
        SynchronizationScope: wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeNone,
        ..WDF_OBJECT_ATTRIBUTES::default()
    };
    // SAFETY: as above; both structures are live locals.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetFileObjectConfig,
            *device_init,
            &mut file_object_config,
            &mut file_object_attributes
        );
    }

    let mut attributes = DEVICE_CONTEXT.attributes(
        Some(evt_device_cleanup),
        wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeDevice,
    );

    let mut device: WDFDEVICE = WDF_NO_HANDLE.cast();
    // SAFETY: `device_init` is the framework's pointer; `attributes` and `device` are valid
    // locals for the duration of the call.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreate,
            device_init,
            &mut attributes,
            &mut device
        )
    };
    if !nt_success(status) {
        return Err(status);
    }

    // The framework hands back zeroed context memory, but "zeroed" is not "our default" —
    // every field is set explicitly, like the C++ RtlZeroMemory.
    // SAFETY: `device` was just created with `DEVICE_CONTEXT`, and this runs before any other
    // callback can see the context.
    let context = unsafe { DEVICE_CONTEXT.get(device.cast()) }.ok_or(STATUS_INVALID_PARAMETER)?;
    *context = DeviceContext::zeroed(device);

    // The two allocations the read path needs. They are not part of the framework's context
    // memory because a `JoinHandle` has a destructor that has to run on a path the driver
    // controls; `evt_device_cleanup` frees both.
    context.read_path = Box::into_raw(Box::new(ReadPath::new()));
    context.transport_thread = Box::into_raw(Box::new(ClientThreadSlot::new()));
    context.client_reader_thread = Box::into_raw(Box::new(ClientThreadSlot::new()));

    Ok(device)
}

/// `DeviceConfigure` (`device.cpp:182`): the three exposures, the queues, the timers and the
/// read-path primitives.
unsafe fn device_configure(device: WDFDEVICE) -> NTSTATUS {
    // 1. The COM-port interface class, which is what vspControl enumerates.
    // SAFETY: `device` is live; the GUID is a constant; a NULL reference string is what the
    // C++ passes, letting WDF use the PDO name.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateDeviceInterface,
            device,
            &GUID_DEVINTERFACE_COMPORT,
            ptr::null::<wdk_sys::UNICODE_STRING>()
        )
    };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: device interface failed {status:#x}");
        return status;
    }

    // 2. PortName -> \DosDevices\Global\COMx.
    // SAFETY: `device` is live; the key guard closes itself.
    let status = unsafe { create_symbolic_link(device) };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: symbolic link failed {status:#x}");
        return status;
    }

    // SAFETY: as above.
    let status = unsafe { device_get_pdo_name(device) };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: pdo name failed {status:#x}");
        return status;
    }

    // 3. HARDWARE\DEVICEMAP\SERIALCOMM: PDO name -> COMx.
    // SAFETY: as above.
    let status = unsafe { device_write_legacy_hardware_key(device) };
    // The C++ records success and carries on (`device.cpp:322-328`): a read-only DeviceMap, or
    // a policy that forbids the write, must not stop the port working.
    if nt_success(status) {
        // SAFETY: the context exists and no other callback runs during EvtDeviceAdd.
        if let Some(context) = unsafe { DEVICE_CONTEXT.get(device.cast()) } {
            context.created_legacy_device_map = true;
        }
    }

    // SAFETY: `device` is live.
    let status = unsafe { crate::queue::create(device) };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: queue create failed {status:#x}");
        return status;
    }

    // SAFETY: `device` is live.
    let status = unsafe { create_timers(device) };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: timers failed {status:#x}");
        return status;
    }

    // SAFETY: as above.
    let status = unsafe { create_thread_primitives(device) };
    if !nt_success(status) {
        crate::trace!("DeviceConfigure: thread primitives failed {status:#x}");
    }
    status
}

/// Read `PortName` from the hardware key and create the DOS symbolic link
/// (`device.cpp:239-315`).
unsafe fn create_symbolic_link(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live; the guard closes the key on every path, including the early
    // returns below — that is the leak the C++ closes by hand at each `Exit:`.
    let key = match unsafe { RegistryKey::open_device_key(device, KEY_QUERY_VALUE) } {
        Ok(key) => key,
        Err(status) => return status,
    };

    // SAFETY: `device` is live and no other callback runs during EvtDeviceAdd.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };

    // SAFETY: the key guard is live and opened for KEY_QUERY_VALUE.
    match unsafe { key.query_unicode_string(REG_VALUENAME_PORTNAME, &mut context.port_name) } {
        Ok(()) => {}
        Err(status) => return status,
    }

    // The C++ refuses with STATUS_BUFFER_OVERFLOW when prefix + port name do not fit. That
    // arithmetic lives in htsvsp-wdf and is unit-tested there.
    let link_name = match symbolic_link_name(&context.port_name.as_string()) {
        Ok(name) => name,
        Err(status) => {
            debug_assert_eq!(status, STATUS_BUFFER_OVERFLOW);
            return status;
        }
    };

    // SAFETY: `device` is live and `link_name` outlives the call.
    unsafe {
        let unicode_link = link_name.as_unicode_string();
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateSymbolicLink,
            device,
            &raw const unicode_link
        )
    }
}

/// `DeviceGetPdoName` (`device.cpp:428`): the value name `SERIALCOMM` is keyed by.
unsafe fn device_get_pdo_name(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };
    // SAFETY: the context belongs to this live device.
    match unsafe { physical_device_object_name(device, &mut context.pdo_name) } {
        Ok(()) => 0,
        Err(status) => status,
    }
}

/// `DeviceWriteLegacyHardwareKey` (`device.cpp:462`): the serial-port database entry.
unsafe fn device_write_legacy_hardware_key(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };

    // SAFETY: the guard closes the key on every path.
    let key = match unsafe {
        RegistryKey::open_devicemap_key(device, SERIAL_DEVICE_MAP, KEY_SET_VALUE)
    } {
        Ok(key) => key,
        Err(status) => return status,
    };
    // SAFETY: the key guard is live and opened for KEY_SET_VALUE; the value name is the PDO
    // name and the value is the port name, as in `device.cpp:322-325`.
    match unsafe { key.assign_unicode_string(&context.pdo_name, &context.port_name) } {
        Ok(()) => 0,
        Err(status) => status,
    }
}

/// The two WDF timers `DeviceConfigure` creates (`device.cpp:391-421`) and the auto-reset
/// events they signal.
unsafe fn create_timers(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };

    // Auto-reset (`device.cpp:375-389`): a second fire before the read path runs is not a
    // second wakeup, so an unreset event must not strand the next one.
    // SAFETY: both handles are created here and owned by this context.
    context.interval_timer_event = match unsafe { create_event(false) } {
        Some(event) => event,
        None => return STATUS_UNSUCCESSFUL,
    };
    context.total_timer_event = match unsafe { create_event(false) } {
        Some(event) => event,
        None => {
            // SAFETY: the interval event was created two statements ago and is ours.
            unsafe { close_handle(context.interval_timer_event) };
            context.interval_timer_event = ptr::null_mut();
            return STATUS_UNSUCCESSFUL;
        }
    };

    let mut attributes = WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
        ParentObject: device.cast(),
        ExecutionLevel: wdk_sys::_WDF_EXECUTION_LEVEL::WdfExecutionLevelInheritFromParent,
        SynchronizationScope:
            wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeInheritFromParent,
        ..WDF_OBJECT_ATTRIBUTES::default()
    };

    let mut interval_config = WDF_TIMER_CONFIG {
        Size: core::mem::size_of::<WDF_TIMER_CONFIG>() as ULONG,
        EvtTimerFunc: Some(evt_interval_timer),
        // The C++ sets this explicitly (`device.cpp:398`); the *policy* that starts the timer
        // is the read path's, but the serialisation is part of its construction.
        AutomaticSerialization: 1,
        ..WDF_TIMER_CONFIG::default()
    };
    match wdk::wdf::Timer::create(&mut interval_config, &mut attributes) {
        Ok(timer) => context.interval_timer = Some(timer),
        Err(status) => return status,
    }

    let mut total_config = WDF_TIMER_CONFIG {
        Size: core::mem::size_of::<WDF_TIMER_CONFIG>() as ULONG,
        EvtTimerFunc: Some(evt_total_timer),
        AutomaticSerialization: 1,
        ..WDF_TIMER_CONFIG::default()
    };
    match wdk::wdf::Timer::create(&mut total_config, &mut attributes) {
        Ok(timer) => {
            context.total_timer = Some(timer);
            0
        }
        Err(status) => status,
    }
}

/// `EnsureThreadPrimitives` (`network.cpp:108`): the four primitives the reader thread waits
/// on.
///
/// They are **device lifetime** (F11): `CloseNetwork` used to close `ThreadEvent` and leave it
/// NULL, and the next `ClientThread` then waited on an array with a null handle — reads were
/// dequeued for ever and not one socket event was ever seen. Nothing in the transport teardown
/// closes them; `evt_device_cleanup` does, once.
unsafe fn create_thread_primitives(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };

    // `ThreadEvent` is manual reset: it is the terminate latch, and a thread that misses the
    // signal would never stop.
    // SAFETY: the handle is created here and owned by this context.
    context.thread_event = match unsafe { create_event(true) } {
        Some(event) => event,
        None => return STATUS_UNSUCCESSFUL,
    };
    // SAFETY: as above.
    context.client_socket_event = match unsafe { htsvsp_wdf::win32::wsa_create_event() } {
        Some(event) => event,
        None => {
            // SAFETY: the handles created above are ours.
            unsafe {
                close_handle(context.thread_event);
                context.thread_event = ptr::null_mut();
            }
            return STATUS_UNSUCCESSFUL;
        }
    };
    // M6: the listener's accept event, and the latch the service reader sets when it leaves a
    // connection. Both are device lifetime for the same reason the four above are (F11).
    // SAFETY: as above.
    context.service_socket_event = match unsafe { htsvsp_wdf::win32::wsa_create_event() } {
        Some(event) => event,
        None => {
            // SAFETY: as above.
            unsafe { destroy_thread_primitives(context) };
            return STATUS_UNSUCCESSFUL;
        }
    };
    // Manual reset: the accept loop clears it before it starts a reader, so a reader that left
    // between the clear and the wait is still seen on the next wait.
    // SAFETY: as above.
    context.client_exited_event = match unsafe { create_event(true) } {
        Some(event) => event,
        None => {
            // SAFETY: as above.
            unsafe { destroy_thread_primitives(context) };
            return STATUS_UNSUCCESSFUL;
        }
    };
    // `ReadQueueEvent` and `CancelEvent` are auto reset: each is a wakeup, not a state.
    // SAFETY: as above.
    context.read_queue_event = match unsafe { create_event(false) } {
        Some(event) => event,
        None => {
            // SAFETY: as above.
            unsafe { destroy_thread_primitives(context) };
            return STATUS_UNSUCCESSFUL;
        }
    };
    // SAFETY: as above.
    context.cancel_event = match unsafe { create_event(false) } {
        Some(event) => event,
        None => {
            // SAFETY: as above.
            unsafe { destroy_thread_primitives(context) };
            return STATUS_UNSUCCESSFUL;
        }
    };

    0
}

/// The device-teardown half of `EnsureThreadPrimitives` (`DestroyThreadPrimitives`,
/// `network.cpp:167`): close whatever exists and null the field.
///
/// # Safety
/// Called from `evt_device_cleanup` after the reader thread has been joined, or from the
/// failed-allocation path of [`create_thread_primitives`].
unsafe fn destroy_thread_primitives(context: &mut DeviceContext) {
    if !context.thread_event.is_null() {
        // SAFETY: created in `create_thread_primitives`, closed once.
        unsafe { close_handle(context.thread_event) };
        context.thread_event = ptr::null_mut();
    }
    if !context.client_socket_event.is_null() {
        // SAFETY: as above; a WSA event closes with `WSACloseEvent`.
        unsafe { htsvsp_wdf::win32::wsa_close_event(context.client_socket_event) };
        context.client_socket_event = ptr::null_mut();
    }
    if !context.service_socket_event.is_null() {
        // SAFETY: as above.
        unsafe { htsvsp_wdf::win32::wsa_close_event(context.service_socket_event) };
        context.service_socket_event = ptr::null_mut();
    }
    for event in [
        &mut context.client_exited_event,
        &mut context.read_queue_event,
        &mut context.cancel_event,
    ] {
        if !event.is_null() {
            // SAFETY: as above.
            unsafe { close_handle(*event) };
            *event = ptr::null_mut();
        }
    }
}

/// `EvtIntervalTimer` — the interval timer only signals its event; the policy that starts it
/// lives in the read path, exactly as in the C++.
///
/// # Safety
/// Called by WDF with the timer object it created.
unsafe extern "C" fn evt_interval_timer(timer: WDFTIMER) {
    // SAFETY: WDF passes the timer object whose parent is the device.
    unsafe { signal_event(timer, |context| context.interval_timer_event) };
}

/// `EvtTotalTimer` — same shape, the total-time event.
///
/// # Safety
/// Called by WDF with the timer object it created.
unsafe extern "C" fn evt_total_timer(timer: WDFTIMER) {
    // SAFETY: as above.
    unsafe { signal_event(timer, |context| context.total_timer_event) };
}

/// Signal the event a timer owns.
///
/// # Safety
/// Called from a WDF timer callback with that live timer's handle.
unsafe fn signal_event(timer: WDFTIMER, event_of: impl Fn(&DeviceContext) -> HANDLE) {
    // SAFETY: the timer is a live WDF object created with the device as its parent.
    let device =
        unsafe { call_unsafe_wdf_function_binding!(WdfTimerGetParentObject, timer) } as WDFDEVICE;
    // SAFETY: `device` is the parent of a live timer, so its context is live too.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return;
    };
    let event = event_of(context);
    if !event.is_null() {
        // SAFETY: the handle is created in `create_timers` and closed only in
        // `evt_device_cleanup`, which stops the timer first.
        unsafe { set_event(event) };
    }
}

/// `EvtDeviceCleanup` (`device.cpp:512`): stop the transport, remove the DeviceMap value and
/// close the key, stop the timers, close the events, free the read path.
///
/// The order is the C++'s with one addition: the reader thread is stopped **first**, because it
/// reads every handle this callback is about to close.
///
/// # Safety
/// Called by the framework while the device object is being deleted.
pub unsafe extern "C" fn evt_device_cleanup(object: WDFOBJECT) {
    GLOBALS
        .cleanups
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);

    // SAFETY: the callback is registered on the device object, so `object` is that device and
    // its context is live for the duration of this call.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(object) }) else {
        return;
    };
    let device: WDFDEVICE = object.cast();

    // The reader thread first: it waits on the events and writes into the socket this callback
    // is about to close. No `TerminateThread` (fix #9) — it is told to stop and joined.
    // SAFETY: the context is live and no queue callback can be running for a device being
    // deleted.
    unsafe { crate::network::shutdown::stop(context) };

    if context.created_legacy_device_map {
        // SAFETY: the guard closes the key on every path below, including the error path;
        // `context.pdo_name` is the value name written in `device_write_legacy_hardware_key`.
        match unsafe { RegistryKey::open_devicemap_key(device, SERIAL_DEVICE_MAP, KEY_SET_VALUE) } {
            Ok(key) => {
                // SAFETY: opened for KEY_SET_VALUE and the value name is the PDO name.
                let _value_removed = unsafe { key.remove_value(&context.pdo_name) };
                // `Drop` is the `WdfRegistryClose`; explicit drop marks the end of use.
                drop(key);
            }
            Err(_) => {
                // Already gone (another instance removed it, or the hive is read-only).
                // Unloading continues either way.
            }
        }
    }

    // Timers first, then their events: a fire between the two would signal a handle that is
    // about to be closed.
    if let Some(timer) = context.interval_timer.as_ref() {
        let _ = timer.stop(true);
    }
    if let Some(timer) = context.total_timer.as_ref() {
        let _ = timer.stop(true);
    }

    for event in [
        &mut context.interval_timer_event,
        &mut context.total_timer_event,
    ] {
        if !event.is_null() {
            // SAFETY: each handle is created once in `create_timers` and closed here.
            unsafe { close_handle(*event) };
            *event = ptr::null_mut();
        }
    }

    // The four read-path primitives are device lifetime (F11) and are released here, once, after
    // the thread has been joined.
    // SAFETY: as above.
    unsafe { destroy_thread_primitives(context) };

    // The heap allocations. Both thread slots were emptied by `shutdown::stop`; the join
    // handles are gone by now.
    for slot in [
        &mut context.transport_thread,
        &mut context.client_reader_thread,
    ] {
        if !slot.is_null() {
            // SAFETY: allocated in `device_create`, freed exactly once, and every thread has
            // been joined.
            drop(unsafe { Box::from_raw(*slot) });
            *slot = ptr::null_mut();
        }
    }
    if !context.read_path.is_null() {
        // SAFETY: as above.
        drop(unsafe { Box::from_raw(context.read_path) });
        context.read_path = ptr::null_mut();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_snapshot_carries_the_counters_and_the_live_fields() {
        let stats = Stats::new();
        stats.bytes_read.fetch_add(4096, Ordering::SeqCst);
        stats.bytes_written.fetch_add(65_536, Ordering::SeqCst);
        stats.read_dequeue.fetch_add(9, Ordering::SeqCst);
        let report = stats.snapshot(3, 3, 2);
        assert_eq!(report.bytesRead, 4096);
        assert_eq!(report.bytesWritten, 65_536);
        assert_eq!(report.readDequeue, 9);
        // The three live fields come from the caller, not from the counters.
        assert_eq!(report.traceLevel, 3);
        assert_eq!(report.waitUnits, 3);
        assert_eq!(report.transportState, 2);
        // Everything the data path never touched is zero, not garbage.
        assert_eq!(report.waitTimeouts, 0);
        assert_eq!(report.peerDisconnects, 0);
    }

    #[test]
    fn the_report_snapshot_is_the_abi_structure() {
        let report = Stats::new().snapshot(0, 3, 0);
        assert_eq!(core::mem::size_of_val(&report), 144);
    }

    #[test]
    fn the_file_object_class_is_the_one_umdf_may_declare() {
        // The spike's trap: the zero value (`WdfFileObjectInvalid`) is rejected by
        // `WdfDeviceInitSetFileObjectConfig`.
        assert_eq!(FILE_OBJECT_CLASS_WDF_CANNOT_USE_FS_CONTEXTS, 4);
    }
}
