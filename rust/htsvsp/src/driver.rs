//! Driver-scope state and teardown.
//!
//! Maps `ComPort/driver.cpp` and `ComPort/driver.h` (PLAN.md §2.2): the C++
//! `Globals` struct becomes [`Globals`], and the cleanup that had to be added for
//! the Winsock lifecycle (`WSACleanup`, fix #1 in §5) gets its registered callback
//! here. At M0b there is no socket yet, so `EvtDriverUnload` only counts.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use wdk_sys::WDFDRIVER;

/// Driver-scope state. `ComPort/driver.cpp`'s `Globals` is the same idea; the
/// fields arrive with the code that needs them (M5's socket, M6's shutdown flag),
/// because a `static` here is shared by every device instance.
pub struct Globals {
    /// How many devices have been added - the cheapest evidence that `EvtDeviceAdd`
    /// ran exactly once per install, readable from a trace line.
    pub device_adds: AtomicU64,
    /// How many of those made it through `DeviceConfigure` (interface, symbolic link,
    /// PDO name, DeviceMap and the timers) - M3's success counter.
    pub configured: AtomicU64,
    /// How many went through `EvtDeviceCleanup`.
    pub cleanups: AtomicU64,
    /// How many times the driver object's cleanup callback ran — one `WSACleanup` each (M6).
    pub driver_cleanups: AtomicU64,
    pub unloads: AtomicU64,
    /// `Globals.TraceLevel` (`driver.cpp:37-40`): `TRACE_LEVEL_ERROR` in a release
    /// build, `TRACE_LEVEL_INFO` under `DBG`. `IOCTL_HTSVSP_SET_LOGLEVEL` writes it
    /// and `IOCTL_HTSVSP_GET_LOGLEVEL`/`REPORT` read it, from any device's callback,
    /// which is why it is an atomic rather than a plain field.
    trace_level: AtomicU32,
    /// `Globals.WaitUnits` (`driver.cpp:41`): 3. How many 500 ms waits a read serves
    /// before it gives up (the read path is M5; the IOCTLs that read and write it are
    /// M4's).
    wait_units: AtomicU32,
}

pub static GLOBALS: Globals = Globals {
    device_adds: AtomicU64::new(0),
    configured: AtomicU64::new(0),
    cleanups: AtomicU64::new(0),
    driver_cleanups: AtomicU64::new(0),
    unloads: AtomicU64::new(0),
    // `TRACE_LEVEL_ERROR` is `DPFLTR_ERROR_LEVEL` = 0, the non-DBG startup value
    // (`driver.cpp:39-40`).
    trace_level: AtomicU32::new(0),
    wait_units: AtomicU32::new(3),
};

impl Globals {
    /// The current trace level.
    #[must_use]
    pub fn trace_level(&self) -> u32 {
        self.trace_level.load(Ordering::SeqCst)
    }

    /// `IOCTL_HTSVSP_SET_LOGLEVEL` (`queue.cpp:429-438`).
    pub fn set_trace_level(&self, level: u32) {
        self.trace_level.store(level, Ordering::SeqCst);
    }

    /// `Globals.WaitUnits`.
    #[must_use]
    pub fn wait_units(&self) -> u32 {
        self.wait_units.load(Ordering::SeqCst)
    }

    /// `IOCTL_HTSVSP_SET_WAIT_UNITS` (`queue.cpp:455-460`).
    pub fn set_wait_units(&self, units: u32) {
        self.wait_units.store(units, Ordering::SeqCst);
    }
}

/// The driver unload callback WDF calls when the driver object is deleted.
///
/// # Safety
/// Called by the framework; the driver handle is valid for the call.
pub unsafe extern "C" fn evt_driver_unload(_driver: WDFDRIVER) {
    GLOBALS.unloads.fetch_add(1, Ordering::SeqCst);
}

/// `EvtDriverContextCleanup` (`driver.cpp:104`): the **only** place `WSACleanup` runs.
///
/// This is fix #1 in PLAN.md §5. The C++ has the callback and the call, but
/// `DriverEntry` passes `WDF_NO_OBJECT_ATTRIBUTES` to `WdfDriverCreate`
/// (`driver.cpp:50`), so the registered `EvtCleanupCallback` is never seen and
/// `WSACleanup` never runs — every load leaves one `WSAStartup` reference behind.
/// The attributes are passed for real in [`crate::driver_entry`].
///
/// It runs after every device has been cleaned up (the driver object outlives its
/// children), so no socket call can follow it. The trace line is part of the M6
/// DoD: the DUT run greps the debug output for it, which is how "`WSACleanup` is
/// proven" rather than asserted.
///
/// # Safety
/// Called by the framework with the driver object; no device or thread is alive.
pub unsafe extern "C" fn evt_driver_context_cleanup(_driver: wdk_sys::WDFOBJECT) {
    GLOBALS.driver_cleanups.fetch_add(1, Ordering::SeqCst);
    // SAFETY: the framework has deleted every device object; nothing can dial or
    // recv after this point.
    let status = unsafe { htsvsp_wdf::win32::wsa_cleanup() };
    if status == htsvsp_wdf::win32::NO_ERROR {
        crate::trace!("WSACleanup completed status 0");
    } else {
        crate::trace!(
            "WSACleanup completed status {status} (detailed error {:#x})",
            htsvsp_wdf::win32::last_error()
        );
    }

    // Persist the same line where the DUT can read it after this process is gone. A session-0
    // `OutputDebugStringA` listener cannot capture a UMDF host's debug output on this guest
    // (measured on w11test 2026-12-25: 0 driver lines in 300 s across ten install/unload cycles),
    // so the DoD's "proven by a debug-trace line" is met by emitting the line *and* leaving it
    // readable. `C:\ProgramData\HtsVsp\` is created by the DUT payload, not by the driver.
    let path = "C:\\ProgramData\\HtsVsp\\wsacleanup.log";
    let mut wide = [0u16; 64];
    let mut len = 0usize;
    for unit in path.encode_utf16() {
        wide[len] = unit;
        len += 1;
    }
    wide[len] = 0;
    let line: &[u8] = if status == htsvsp_wdf::win32::NO_ERROR {
        b"WSACleanup completed status 0\r\n"
    } else {
        b"WSACleanup failed\r\n"
    };
    // SAFETY: `wide` is a NUL-terminated UTF-16 path built just above. A write failure is not
    // fatal: the trace line above is the primary evidence and this is its readable copy.
    let _ = unsafe { htsvsp_wdf::win32::append_line(&wide[..=len], line) };
}
