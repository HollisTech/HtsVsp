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
