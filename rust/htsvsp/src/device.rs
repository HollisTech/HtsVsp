//! `EvtDeviceAdd` — the device, its COM-port identity and the resources it owns.
//!
//! Maps `ComPort/device.cpp` + `ComPort/device.h` (PLAN.md §2.2, M3): the
//! `DEVICE_CONTEXT` becomes [`DeviceContext`]; `DeviceCreate`/`DeviceConfigure`/
//! `DeviceGetPdoName`/`DeviceWriteLegacyHardwareKey`/`EvtDeviceCleanup` and the
//! serial-register accessors become the functions below; and the C++ `goto Exit`
//! idiom becomes `Result` + guards that close themselves.
//!
//! What M3 does **not** bring in, deliberately: the queues and request contexts (M4),
//! the socket, the reader thread and the events those own (M5/M6). The device this
//! milestone exposes is a real COM port — same interface class, same
//! `\DosDevices\Global\COMx` link, same `HARDWARE\DEVICEMAP\SERIALCOMM` entry, same
//! PDO-name value — that answers no IOCTL yet.
//!
//! The three exposures this milestone is judged on, all from `DeviceConfigure`:
//!
//! 1. `WdfDeviceCreateDeviceInterface(GUID_DEVINTERFACE_COMPORT)` — what
//!    `vspControl --listDevices` enumerates (`device.cpp:225`).
//! 2. `PortName` out of the hardware key, then
//!    `WdfDeviceCreateSymbolicLink(\DosDevices\Global\COMx)` — what
//!    `CreateFile("\\.\COMx")` and `vspControl --listports` resolve (`device.cpp:239`).
//! 3. `HARDWARE\DEVICEMAP\SERIALCOMM`, value name = the PDO name, value = `COMx` —
//!    the serial-port database (`device.cpp:463`). `EvtDeviceCleanup`
//!    (`device.cpp:542`) removes the value and closes the key; the empty key itself
//!    stays, for this port and for the C++ alike, because `WdfRegistryRemoveKey`
//!    cannot work from a UMDF driver (decision 2026-12-24, PLAN.md M3).

use core::ptr;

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
    HANDLE, NTSTATUS, ULONG, WDF_NO_HANDLE, WDF_OBJECT_ATTRIBUTES, WDF_TIMER_CONFIG, WDFDEVICE,
    WDFDEVICE_INIT, WDFDRIVER, WDFOBJECT, WDFQUEUE, WDFTIMER, call_unsafe_wdf_function_binding,
};

use crate::driver::GLOBALS;

/// The device interface class the shipping driver registers, so the same tooling
/// (`vspControl --listDevices`, which enumerates this class) sees the Rust device.
const GUID_DEVINTERFACE_COMPORT: wdk_sys::GUID = wdk_sys::GUID {
    Data1: 0x86e0_d1e0,
    Data2: 0x8089,
    Data3: 0x11d0,
    Data4: [0x9c, 0xe4, 0x08, 0x00, 0x3e, 0x30, 0x1f, 0x73],
};

/// `ComPort/device.h`'s `DEVICE_CONTEXT`, field for field, minus the M4/M5/M6 members
/// (queue context, sockets, thread handles, statistics).
///
/// `#[repr(C)]` because WDF allocates the storage as raw bytes: the layout is the
/// contract between the framework and [`DEVICE_CONTEXT`]. The fields are private and
/// are only ever reached through the accessors, so `queue.rs` cannot hand a `&mut` to
/// two fields at once by accident.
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
    /// `PortName` out of the hardware key (`COMx`). The C++ keeps it as a local of
    /// `DeviceConfigure` and passes it to `DeviceWriteLegacyHardwareKey`; here it is a
    /// field because both the link and the DeviceMap value are built from it.
    port_name: FixedUnicodeString<COM_PORT_NAME_LENGTH>,
    /// The PDO name: a trace line and the *value name* in `SERIALCOMM`.
    pdo_name: FixedUnicodeString<MAX_PDO_NAME_LENGTH>,
    /// True once `DeviceWriteLegacyHardwareKey` succeeded, which is what licenses
    /// `EvtDeviceCleanup` to delete the value and the key (the C++
    /// `CreatedLegacyHardwareKey`).
    created_legacy_device_map: bool,

    // -- the WDF timers the read path runs on and the events they signal ------------
    /// `WDF_TIMER_CONFIG_INIT(EvtIntervalTimer)` with `AutomaticSerialization = TRUE`
    /// (`device.cpp:391-408`). WDF owns the timer object and deletes it with its
    /// parent; this only borrows it (`wdk::wdf::Timer` has no `Drop`).
    interval_timer: Option<wdk::wdf::Timer>,
    /// Auto-reset event the interval timer signals — the read path waits on it (M5).
    interval_timer_event: HANDLE,
    /// `WDF_TIMER_CONFIG_INIT(EvtTotalTimer)` (`device.cpp:410-421`).
    total_timer: Option<wdk::wdf::Timer>,
    /// Auto-reset event the total timer signals.
    total_timer_event: HANDLE,

    // -- the IOCTL surface's state (M4) ---------------------------------------------
    /// The manual queue `IOCTL_SERIAL_WAIT_ON_MASK` parks its request in
    /// (`queue.cpp:163`). WDF owns the object; this only borrows the handle.
    wait_mask_queue: WDFQUEUE,
    /// The counters `IOCTL_HTSVSP_REPORT` copies out. At M4 only the three live
    /// fields are ever non-zero; the byte counters are the data path's (M5), which is
    /// what PLAN.md M4 means by "counter plumbing (values may stay zero until M5)".
    stats: htsvsp_abi::HTS_VSP_REPORT,
    /// `HTS_VSP_TRANSPORT_*` — the render state `IOCTL_HTSVSP_CONFIGURE` owns until
    /// the socket exists (M5/M6).
    transport_state: u32,
}

htsvsp_wdf::wdf_declare_context_type!(pub static DEVICE_CONTEXT: DeviceContext);

#[allow(dead_code)] // M4's ioctl handlers are the first callers of the accessors.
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
            stats: zeroed_report(),
            transport_state: htsvsp_abi::HTS_VSP_TRANSPORT_NONE,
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

    /// `GetModemControlRegisterPtr` (`device.cpp:633`) — the pointer became a `&mut`
    /// because every `queue.cpp` caller dereferences it in place.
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

    /// Recorded once by `QueueCreate`.
    pub fn set_wait_mask_queue(&mut self, queue: WDFQUEUE) {
        self.wait_mask_queue = queue;
    }

    /// The counters `IOCTL_HTSVSP_REPORT` copies out (`deviceContext->Stats`).
    #[must_use]
    pub fn stats(&self) -> htsvsp_abi::HTS_VSP_REPORT {
        self.stats
    }

    /// Mutable access for the code that updates the counters — M4 only reads them,
    /// the data path (M5) writes them.
    pub fn stats_mut(&mut self) -> &mut htsvsp_abi::HTS_VSP_REPORT {
        &mut self.stats
    }

    /// `deviceContext->TransportState`.
    #[must_use]
    pub fn transport_state(&self) -> u32 {
        self.transport_state
    }

    /// Set by `IOCTL_HTSVSP_CONFIGURE` (M4) and by the socket lifecycle (M5/M6).
    pub fn set_transport_state(&mut self, state: u32) {
        self.transport_state = state;
    }
}

/// The C++ `RtlZeroMemory(&deviceContext->Stats, …)`: the bindings derive no
/// `Default`, so every field is named here once.
fn zeroed_report() -> htsvsp_abi::HTS_VSP_REPORT {
    htsvsp_abi::HTS_VSP_REPORT {
        bytesWritten: 0,
        bytesRead: 0,
        intervalTimerEvents: 0,
        totalTimerEvents: 0,
        totalSocketEvents: 0,
        sockReadEvents: 0,
        sockRecvData: 0,
        readQueueEvents: 0,
        readDequeue: 0,
        waitTimeouts: 0,
        traceLevel: 0,
        waitUnits: 0,
        peerDisconnects: 0,
        reconnects: 0,
        reconnectGiveUps: 0,
        readsNoTransport: 0,
        queueDrains: 0,
        fileCleanups: 0,
        transportState: 0,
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
    let device = match unsafe { device_create(&mut device_init) } {
        Ok(device) => device,
        Err(status) => return status,
    };

    // SAFETY: `device` was just created and is live until this callback returns.
    let status = unsafe { device_configure(device) };
    if !nt_success(status) {
        return status;
    }

    GLOBALS
        .configured
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    0
}

/// `DeviceCreate` (`device.cpp:93`): the device with our context attached.
unsafe fn device_create(device_init: &mut *mut WDFDEVICE_INIT) -> Result<WDFDEVICE, NTSTATUS> {
    // NOTE: the C++ also sets the *request* attributes and a file-object config here
    // (`device.cpp:124-154`). Both belong to objects this milestone does not create —
    // the request context arrives with M4's queues, the file-object cleanup callback
    // with M5's read path — so neither is invented early.
    let mut attributes = DEVICE_CONTEXT.attributes(
        Some(evt_device_cleanup),
        wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeDevice,
    );

    let mut device: WDFDEVICE = WDF_NO_HANDLE.cast();
    // SAFETY: `device_init` is the framework's pointer; `attributes` and `device` are
    // valid locals for the duration of the call.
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

    // The framework hands back zeroed context memory, but "zeroed" is not "our
    // default" — every field is set explicitly, like the C++ RtlZeroMemory.
    // SAFETY: `device` was just created with `DEVICE_CONTEXT`, and this runs before
    // any other callback can see the context.
    let context = unsafe { DEVICE_CONTEXT.get(device.cast()) }.ok_or(STATUS_INVALID_PARAMETER)?;
    *context = DeviceContext::zeroed(device);

    Ok(device)
}

/// `DeviceConfigure` (`device.cpp:182`): the three exposures, then the timers.
unsafe fn device_configure(device: WDFDEVICE) -> NTSTATUS {
    // 1. The COM-port interface class, which is what vspControl enumerates.
    // SAFETY: `device` is live; the GUID is a constant; a NULL reference string is what
    // the C++ passes, letting WDF use the PDO name.
    let status = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateDeviceInterface,
            device,
            &GUID_DEVINTERFACE_COMPORT,
            ptr::null::<wdk_sys::UNICODE_STRING>()
        )
    };
    if !nt_success(status) {
        return status;
    }

    // 2. PortName -> \DosDevices\Global\COMx.
    // SAFETY: `device` is live; the key guard closes itself.
    let status = unsafe { create_symbolic_link(device) };
    if !nt_success(status) {
        return status;
    }

    // SAFETY: as above.
    let status = unsafe { device_get_pdo_name(device) };
    if !nt_success(status) {
        return status;
    }

    // 3. HARDWARE\DEVICEMAP\SERIALCOMM: PDO name -> COMx.
    // SAFETY: as above.
    let status = unsafe { device_write_legacy_hardware_key(device) };
    // The C++ records success and carries on (`device.cpp:322-328`): a read-only
    // DeviceMap, or a policy that forbids the write, must not stop the port working.
    if nt_success(status) {
        // SAFETY: the context exists and no other callback runs during EvtDeviceAdd.
        if let Some(context) = unsafe { DEVICE_CONTEXT.get(device.cast()) } {
            context.created_legacy_device_map = true;
        }
    }

    // SAFETY: `device` is live.
    let status = unsafe { crate::queue::create(device) };
    if !nt_success(status) {
        return status;
    }

    // SAFETY: `device` is live.
    unsafe { create_timers(device) }
}

/// Read `PortName` from the hardware key and create the DOS symbolic link
/// (`device.cpp:239-315`).
unsafe fn create_symbolic_link(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live; the guard closes the key on every path, including the
    // early returns below — that is the leak the C++ closes by hand at each `Exit:`.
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

    // The C++ refuses with STATUS_BUFFER_OVERFLOW when prefix + port name do not fit.
    // That arithmetic lives in htsvsp-wdf and is unit-tested there.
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
    // SAFETY: the key guard is live and opened for KEY_SET_VALUE; the value name is the
    // PDO name and the value is the port name, as in `device.cpp:322-325`.
    match unsafe { key.assign_unicode_string(&context.pdo_name, &context.port_name) } {
        Ok(()) => 0,
        Err(status) => status,
    }
}

/// The two WDF timers `DeviceConfigure` creates (`device.cpp:391-421`) and the
/// auto-reset events they signal.
///
/// The C++ creates five Win32 events here as well; only these two are device-owned
/// lifetime with no policy of their own. `ThreadEvent`/`ReadQueueEvent`/`CancelEvent`
/// belong to the read path and arrive with M5, where the code that waits on them also
/// decides their reset mode.
unsafe fn create_timers(device: WDFDEVICE) -> NTSTATUS {
    // SAFETY: `device` is live.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(device.cast()) }) else {
        return STATUS_INVALID_PARAMETER;
    };

    // Auto-reset (`device.cpp:375-389`): a second fire before the read path runs is not
    // a second wakeup, so an unreset event must not strand the next one.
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
        // The C++ sets this explicitly (`device.cpp:398`); the *policy* that starts the
        // timer is M5's, but the serialisation is part of its construction.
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

/// `EvtIntervalTimer` — the interval timer only signals its event; the policy that
/// starts it lives in the read path (M5), exactly as in the C++.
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

/// `EvtDeviceCleanup` (`device.cpp:512`): remove the DeviceMap value and close the
/// key, stop the timers, close the events.
///
/// The registry entry goes first, while the device handle is still usable, and the
/// timers are stopped before their events are closed, so a late fire cannot signal a
/// dead handle — the C++ order.
///
/// The key is **closed, not deleted**. `WdfRegistryRemoveKey` "always returns
/// `STATUS_NOT_IMPLEMENTED`" for a UMDF driver (`wdfregistry.h`), so an empty
/// `HARDWARE\DEVICEMAP\SERIALCOMM` key survives every uninstall — the shipping C++
/// driver behaves exactly the same way, because that call is the one it makes too.
/// Deleting the key is not part of the contract (decision 2026-12-24, PLAN.md M3);
/// the value is, and `WdfRegistryClose` is all a UMDF driver can do with the key.
///
/// # Safety
/// Called by the framework while the device object is being deleted.
pub unsafe extern "C" fn evt_device_cleanup(object: WDFOBJECT) {
    GLOBALS
        .cleanups
        .fetch_add(1, core::sync::atomic::Ordering::SeqCst);

    // SAFETY: the callback is registered on the device object, so `object` is that
    // device and its context is live for the duration of this call.
    let Some(context) = (unsafe { DEVICE_CONTEXT.get(object) }) else {
        return;
    };
    let device: WDFDEVICE = object.cast();

    if context.created_legacy_device_map {
        // SAFETY: the guard closes the key on every path below, including the error
        // path; `context.pdo_name` is the value name written in
        // `device_write_legacy_hardware_key`.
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

    // Timers first, then their events: a fire between the two would signal a handle
    // that is about to be closed.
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
}
