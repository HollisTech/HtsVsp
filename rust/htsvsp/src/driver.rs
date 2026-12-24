//! Driver-scope state and teardown.
//!
//! Maps `ComPort/driver.cpp` and `ComPort/driver.h` (PLAN.md §2.2): the C++
//! `Globals` struct becomes [`Globals`], and the cleanup that had to be added for
//! the Winsock lifecycle (`WSACleanup`, fix #1 in §5) gets its registered callback
//! here. At M0b there is no socket yet, so `EvtDriverUnload` only counts.

use core::sync::atomic::{AtomicU64, Ordering};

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
    pub unloads: AtomicU64,
}

pub static GLOBALS: Globals = Globals {
    device_adds: AtomicU64::new(0),
    configured: AtomicU64::new(0),
    cleanups: AtomicU64::new(0),
    unloads: AtomicU64::new(0),
};

/// The driver unload callback WDF calls when the driver object is deleted.
///
/// # Safety
/// Called by the framework; the driver handle is valid for the call.
pub unsafe extern "C" fn evt_driver_unload(_driver: WDFDRIVER) {
    GLOBALS.unloads.fetch_add(1, Ordering::SeqCst);
}
