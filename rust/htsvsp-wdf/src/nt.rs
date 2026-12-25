//! The handful of `NTSTATUS` values the driver compares against by name.
//!
//! `wdk-sys` generates the `NTSTATUS` type but not the status constants the port
//! needs (they live in `ntstatus.h`, which the driver headers pull in only for the
//! kernel). The values are the documented ones; the tests pin the two that the
//! milestone's definition of done names explicitly.

/// `NTSTATUS`.
pub type NTSTATUS = i32;

pub const STATUS_SUCCESS: NTSTATUS = 0;
/// `0x8000_0005` — a warning-level status: the buffer was too small (PLAN.md M3 DoD).
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as NTSTATUS;
/// `0xC000_000D`.
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
/// `0xC000_0001`.
pub const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as NTSTATUS;
/// `0xC000_0035` — the name already exists (a stale `\DosDevices\Global\COMx`).
pub const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC000_0035u32 as NTSTATUS;
/// `0xC000_009A` — an allocation failed (`EnsureThreadPrimitives`).
pub const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xC000_009Au32 as NTSTATUS;
/// `0xC000_009C` — nothing can deliver a byte on this port (M5's fail-fast read).
///
/// `0xC000009C` is `STATUS_DEVICE_NOT_CONNECTED`: a read on a port with no transport
/// completes with it instead of pending for ever (`queue.cpp:767`, F8).
pub const STATUS_DEVICE_NOT_CONNECTED: NTSTATUS = 0xC000_009Cu32 as NTSTATUS;
/// `0xC000_0010` — the framework's answer for a request nobody registered for.
pub const STATUS_INVALID_DEVICE_REQUEST: NTSTATUS = 0xC000_0010u32 as NTSTATUS;
/// `0x0000_0102` — the read timeout. **A success status**: `NT_SUCCESS` is true for it,
/// and the caller sees `ReadFile` fail with `ERROR_SEM_TIMEOUT` only because user mode
/// maps it. The read path completes with it and 0 bytes.
pub const STATUS_TIMEOUT: NTSTATUS = 0x0000_0102;
/// `0xC000_0120` — the completion a cancelled read reports (exactly once).
pub const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as NTSTATUS;
/// `0xC000_0241` — the peer went away while a read was in flight.
pub const STATUS_CONNECTION_ABORTED: NTSTATUS = 0xC000_0241u32 as NTSTATUS;
/// `0x8000_001A` — a manual queue had nothing parked (`WdfIoQueueRetrieveNextRequest`).
pub const STATUS_NO_MORE_ENTRIES: NTSTATUS = 0x8000_001Au32 as NTSTATUS;
/// `0xC000_0225` — nothing from the closing file object was left in the queue.
pub const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as NTSTATUS;

/// `NT_SUCCESS`: only severity "success" (`0x0000_0000`–`0x3FFF_FFFF`) counts.
///
/// Note that this makes `STATUS_BUFFER_OVERFLOW` (`0x8000_0005`) a **failure**: the
/// warning severity bit is set, so `NT_SUCCESS` is false even though the value is
/// `>= 0` only in unsigned terms. That is the C++ behaviour the port has to keep —
/// `DeviceConfigure` returns it, and `EvtDeviceAdd` fails the device add on it.
#[must_use]
pub const fn nt_success(status: NTSTATUS) -> bool {
    status >= 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_statuses_are_failures_by_nt_success() {
        assert!(nt_success(STATUS_SUCCESS));
        // 0x8000_0005 has the warning severity bit: `NT_SUCCESS` is false for it, and
        // that is what makes a buffer overflow fail the device add.
        assert!(!nt_success(STATUS_BUFFER_OVERFLOW));
        assert!(!nt_success(STATUS_INVALID_PARAMETER));
        assert!(!nt_success(STATUS_UNSUCCESSFUL));
    }

    #[test]
    fn the_documented_values_are_not_invented() {
        assert_eq!(STATUS_SUCCESS, 0);
        assert_eq!(STATUS_BUFFER_OVERFLOW as u32, 0x8000_0005);
        assert_eq!(STATUS_INVALID_PARAMETER as u32, 0xC000_000D);
    }
}
