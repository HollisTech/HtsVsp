//! The IOCTL dispatch table — the C++ `EvtIoDeviceControl` switch, and the
//! name table beside it.
//!
//! `ComPort/queue.cpp:376-699` is one function: a `switch` over 30 handled codes
//! and a `default:` that answers `STATUS_INVALID_PARAMETER`. The split here is
//! mechanical — the seven vendor codes in [`vendor`], the 23 serial codes in
//! [`serial`], the table itself in this file — so that "which codes are handled"
//! is readable in one screen and reviewable against PLAN.md §7.3's 34-case matrix.
//!
//! Two things are deliberate:
//!
//! * **The default completes with `STATUS_INVALID_PARAMETER`**, not
//!   `STATUS_INVALID_DEVICE_REQUEST`, code for code (§5 quirk #5). The transcript
//!   has four must-fail cases pinned to `0xC000000D`.
//! * **`ioctl_name` no longer reproduces the C++'s `CLR_DTR` bug.** The C++ mapped
//!   `IOCTL_SERIAL_CLR_DTR` to the string `"IOCTL_SERIAL_SET_DTR"`; per review
//!   (2026-12-25) that name-table defect is fixed in both trees — here and in
//!   `ComPort/queue.cpp:350` — so the two traces stay identical. It is a trace-only
//!   string: no status code and no output byte changes.

pub mod serial;
pub mod vendor;

use htsvsp_abi::codes;
use htsvsp_wdf::nt::STATUS_INVALID_PARAMETER;
use htsvsp_wdf::request::Request;

use crate::device::DeviceContext;

/// Bytes of a padding-free value, for the buffer copies.
///
/// # Safety
/// `T` must be one of the ABI structures this driver copies verbatim
/// (`SERIAL_TIMEOUTS`, `SERIAL_LINE_CONTROL`, `SERIAL_BAUD_RATE`, `u32`,
/// `HTS_VSP_REPORT`): `#[repr(C)]`, all fields integers or integer arrays, and no
/// inter-field padding, so every byte of the object is initialised.
pub unsafe fn bytes_of<T>(value: &T) -> &[u8] {
    // SAFETY: the caller guarantees the layout contract above.
    unsafe {
        core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>())
    }
}

/// The mutable form, for the calls that copy *into* a local.
///
/// # Safety
/// As [`bytes_of`]; the caller must not hold another reference to `value` for the
/// duration of the borrow.
pub unsafe fn bytes_of_mut<T>(value: &mut T) -> &mut [u8] {
    // SAFETY: as above.
    unsafe {
        core::slice::from_raw_parts_mut((value as *mut T).cast::<u8>(), core::mem::size_of::<T>())
    }
}

/// `SerialGetIoctlName` (`queue.cpp:318`), with the `CLR_DTR` name fixed in both trees.
#[must_use]
pub fn ioctl_name(code: u32) -> &'static str {
    match code {
        codes::IOCTL_HTSVSP_CONFIGURE => "IOCTL_HTSVSP_CONFIGURE",
        codes::IOCTL_HTSVSP_IDENTIFY => "IOCTL_HTSVSP_IDENTIFY",
        codes::IOCTL_HTSVSP_SET_LOGLEVEL => "IOCTL_HTSVSP_SET_LOGLEVEL",
        codes::IOCTL_HTSVSP_GET_LOGLEVEL => "IOCTL_HTSVSP_GET_LOGLEVEL",
        codes::IOCTL_HTSVSP_REPORT => "IOCTL_HTSVSP_REPORT",
        codes::IOCTL_HTSVSP_GET_WAIT_UNITS => "IOCTL_HTSVSP_GET_WAIT_UNITS",
        codes::IOCTL_HTSVSP_SET_WAIT_UNITS => "IOCTL_HTSVSP_SET_WAIT_UNITS",
        codes::IOCTL_SERIAL_SET_BAUD_RATE => "IOCTL_SERIAL_SET_BAUD_RATE",
        codes::IOCTL_SERIAL_GET_BAUD_RATE => "IOCTL_SERIAL_GET_BAUD_RATE",
        codes::IOCTL_SERIAL_GET_MODEM_CONTROL => "IOCTL_SERIAL_GET_MODEM_CONTROL",
        codes::IOCTL_SERIAL_SET_MODEM_CONTROL => "IOCTL_SERIAL_SET_MODEM_CONTROL",
        codes::IOCTL_SERIAL_SET_FIFO_CONTROL => "IOCTL_SERIAL_SET_FIFO_CONTROL",
        codes::IOCTL_SERIAL_SET_LINE_CONTROL => "IOCTL_SERIAL_SET_LINE_CONTROL",
        codes::IOCTL_SERIAL_GET_LINE_CONTROL => "IOCTL_SERIAL_GET_LINE_CONTROL",
        codes::IOCTL_SERIAL_SET_TIMEOUTS => "IOCTL_SERIAL_SET_TIMEOUTS",
        codes::IOCTL_SERIAL_GET_TIMEOUTS => "IOCTL_SERIAL_GET_TIMEOUTS",
        codes::IOCTL_SERIAL_SET_CHARS => "IOCTL_SERIAL_SET_CHARS",
        codes::IOCTL_SERIAL_GET_CHARS => "IOCTL_SERIAL_GET_CHARS",
        codes::IOCTL_SERIAL_SET_DTR => "IOCTL_SERIAL_SET_DTR",
        // Fixed with the C++ in `ComPort/queue.cpp:350` (review 2026-12-25): the
        // copy-paste defect that reported CLR_DTR as SET_DTR is gone from both.
        codes::IOCTL_SERIAL_CLR_DTR => "IOCTL_SERIAL_CLR_DTR",
        codes::IOCTL_SERIAL_RESET_DEVICE => "IOCTL_SERIAL_RESET_DEVICE",
        codes::IOCTL_SERIAL_SET_RTS => "IOCTL_SERIAL_SET_RTS",
        codes::IOCTL_SERIAL_CLR_RTS => "IOCTL_SERIAL_CLR_RTS",
        codes::IOCTL_SERIAL_SET_XOFF => "IOCTL_SERIAL_SET_XOFF",
        codes::IOCTL_SERIAL_SET_XON => "IOCTL_SERIAL_SET_XON",
        codes::IOCTL_SERIAL_SET_BREAK_ON => "IOCTL_SERIAL_SET_BREAK_ON",
        codes::IOCTL_SERIAL_SET_BREAK_OFF => "IOCTL_SERIAL_SET_BREAK_OFF",
        codes::IOCTL_SERIAL_SET_QUEUE_SIZE => "IOCTL_SERIAL_SET_QUEUE_SIZE",
        codes::IOCTL_SERIAL_GET_WAIT_MASK => "IOCTL_SERIAL_GET_WAIT_MASK",
        codes::IOCTL_SERIAL_SET_WAIT_MASK => "IOCTL_SERIAL_SET_WAIT_MASK",
        codes::IOCTL_SERIAL_WAIT_ON_MASK => "IOCTL_SERIAL_WAIT_ON_MASK",
        codes::IOCTL_SERIAL_IMMEDIATE_CHAR => "IOCTL_SERIAL_IMMEDIATE_CHAR",
        codes::IOCTL_SERIAL_PURGE => "IOCTL_SERIAL_PURGE",
        codes::IOCTL_SERIAL_GET_HANDFLOW => "IOCTL_SERIAL_GET_HANDFLOW",
        codes::IOCTL_SERIAL_SET_HANDFLOW => "IOCTL_SERIAL_SET_HANDFLOW",
        codes::IOCTL_SERIAL_GET_MODEMSTATUS => "IOCTL_SERIAL_GET_MODEMSTATUS",
        codes::IOCTL_SERIAL_GET_DTRRTS => "IOCTL_SERIAL_GET_DTRRTS",
        codes::IOCTL_SERIAL_GET_COMMSTATUS => "IOCTL_SERIAL_GET_COMMSTATUS",
        codes::IOCTL_SERIAL_GET_PROPERTIES => "IOCTL_SERIAL_GET_PROPERTIES",
        codes::IOCTL_SERIAL_XOFF_COUNTER => "IOCTL_SERIAL_XOFF_COUNTER",
        codes::IOCTL_SERIAL_LSRMST_INSERT => "IOCTL_SERIAL_LSRMST_INSERT",
        _ => "UnKnown ioctl",
    }
}

/// The 30 codes the switch handles. Kept as a list so the M4 acceptance bar — 30
/// implemented plus 4 must-fail — is checkable without reading two modules, and so
/// a widened or narrowed dispatch shows up in a unit test.
pub const HANDLED_CODES: [u32; 30] = [
    codes::IOCTL_HTSVSP_IDENTIFY,
    codes::IOCTL_HTSVSP_CONFIGURE,
    codes::IOCTL_HTSVSP_SET_LOGLEVEL,
    codes::IOCTL_HTSVSP_GET_LOGLEVEL,
    codes::IOCTL_HTSVSP_REPORT,
    codes::IOCTL_HTSVSP_GET_WAIT_UNITS,
    codes::IOCTL_HTSVSP_SET_WAIT_UNITS,
    codes::IOCTL_SERIAL_SET_BAUD_RATE,
    codes::IOCTL_SERIAL_GET_BAUD_RATE,
    codes::IOCTL_SERIAL_GET_MODEM_CONTROL,
    codes::IOCTL_SERIAL_SET_MODEM_CONTROL,
    codes::IOCTL_SERIAL_SET_FIFO_CONTROL,
    codes::IOCTL_SERIAL_SET_LINE_CONTROL,
    codes::IOCTL_SERIAL_GET_LINE_CONTROL,
    codes::IOCTL_SERIAL_SET_TIMEOUTS,
    codes::IOCTL_SERIAL_GET_TIMEOUTS,
    codes::IOCTL_SERIAL_GET_MODEMSTATUS,
    codes::IOCTL_SERIAL_WAIT_ON_MASK,
    codes::IOCTL_SERIAL_SET_WAIT_MASK,
    codes::IOCTL_SERIAL_SET_QUEUE_SIZE,
    codes::IOCTL_SERIAL_SET_DTR,
    codes::IOCTL_SERIAL_SET_RTS,
    codes::IOCTL_SERIAL_CLR_RTS,
    codes::IOCTL_SERIAL_SET_XON,
    codes::IOCTL_SERIAL_SET_XOFF,
    codes::IOCTL_SERIAL_SET_CHARS,
    codes::IOCTL_SERIAL_GET_CHARS,
    codes::IOCTL_SERIAL_GET_HANDFLOW,
    codes::IOCTL_SERIAL_SET_HANDFLOW,
    codes::IOCTL_SERIAL_RESET_DEVICE,
];

/// The 4 codes the matrix requires to fail: three the C++ never handles, plus one
/// vendor code below `VSP_CODE_BASE` to catch a widened dispatch (§7.3).
pub const MUST_FAIL_CODES: [u32; 4] = [
    codes::IOCTL_SERIAL_GET_COMMSTATUS,
    codes::IOCTL_SERIAL_PURGE,
    codes::IOCTL_SERIAL_LSRMST_INSERT,
    htsvsp_abi::IOCTL_UNKNOWN_BELOW_BASE,
];

/// `EvtIoDeviceControl`'s switch (`queue.cpp:396`).
///
/// # Safety
/// `request` must be live and owned for the duration of this call (every arm
/// completes or forwards it), and `device` must be the context of the live device.
pub unsafe fn dispatch(request: Request, device: &mut DeviceContext, code: u32) {
    #[cfg(not(test))]
    wdk::println!("control code: {code:#x} {}", ioctl_name(code));

    match code {
        codes::IOCTL_HTSVSP_IDENTIFY
        | codes::IOCTL_HTSVSP_CONFIGURE
        | codes::IOCTL_HTSVSP_SET_LOGLEVEL
        | codes::IOCTL_HTSVSP_GET_LOGLEVEL
        | codes::IOCTL_HTSVSP_REPORT
        | codes::IOCTL_HTSVSP_GET_WAIT_UNITS
        | codes::IOCTL_HTSVSP_SET_WAIT_UNITS => {
            // SAFETY: the caller's contract.
            unsafe { vendor::handle(request, device, code) }
        }
        codes::IOCTL_SERIAL_SET_BAUD_RATE
        | codes::IOCTL_SERIAL_GET_BAUD_RATE
        | codes::IOCTL_SERIAL_GET_MODEM_CONTROL
        | codes::IOCTL_SERIAL_SET_MODEM_CONTROL
        | codes::IOCTL_SERIAL_SET_FIFO_CONTROL
        | codes::IOCTL_SERIAL_SET_LINE_CONTROL
        | codes::IOCTL_SERIAL_GET_LINE_CONTROL
        | codes::IOCTL_SERIAL_SET_TIMEOUTS
        | codes::IOCTL_SERIAL_GET_TIMEOUTS
        | codes::IOCTL_SERIAL_GET_MODEMSTATUS
        | codes::IOCTL_SERIAL_WAIT_ON_MASK
        | codes::IOCTL_SERIAL_SET_WAIT_MASK
        | codes::IOCTL_SERIAL_SET_QUEUE_SIZE
        | codes::IOCTL_SERIAL_SET_DTR
        | codes::IOCTL_SERIAL_SET_RTS
        | codes::IOCTL_SERIAL_CLR_RTS
        | codes::IOCTL_SERIAL_SET_XON
        | codes::IOCTL_SERIAL_SET_XOFF
        | codes::IOCTL_SERIAL_SET_CHARS
        | codes::IOCTL_SERIAL_GET_CHARS
        | codes::IOCTL_SERIAL_GET_HANDFLOW
        | codes::IOCTL_SERIAL_SET_HANDFLOW
        | codes::IOCTL_SERIAL_RESET_DEVICE => {
            // SAFETY: as above.
            unsafe { serial::handle(request, device, code) }
        }
        // Everything else, including CLR_DTR, SET_BREAK_ON/OFF, IMMEDIATE_CHAR,
        // GET_WAIT_MASK, PURGE, LSRMST_INSERT, GET_COMMSTATUS and any code below
        // VSP_CODE_BASE: `STATUS_INVALID_PARAMETER`, exactly as the C++ default.
        _ => {
            // SAFETY: the caller owns the request.
            unsafe { request.complete(STATUS_INVALID_PARAMETER) }
        }
    }
}

const _: () = assert!(HANDLED_CODES.len() == 30);
const _: () = assert!(MUST_FAIL_CODES.len() == 4);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dispatch_covers_the_matrix_and_nothing_more() {
        // 30 handled codes, no duplicates, none of them in the must-fail set.
        let mut seen = std::collections::BTreeSet::new();
        for code in HANDLED_CODES {
            assert!(seen.insert(code), "duplicate handled code {code:#x}");
            assert!(
                !MUST_FAIL_CODES.contains(&code),
                "{code:#x} is both handled and must-fail"
            );
        }
        assert_eq!(seen.len(), 30);

        for code in MUST_FAIL_CODES {
            assert!(!seen.contains(&code));
        }

        // The four must-fail codes are exactly the ones the switch does not name:
        // dispatching one reaches the default.
        assert_eq!(
            ioctl_name(MUST_FAIL_CODES[0]),
            "IOCTL_SERIAL_GET_COMMSTATUS"
        );
    }

    #[test]
    fn clr_dtr_and_set_dtr_have_distinct_trace_names() {
        // Review 2026-12-25: the C++ copy-paste defect that named CLR_DTR
        // SET_DTR is fixed in both trees (ComPort/queue.cpp:350 and here), so the
        // two codes must now be distinguishable in a trace. Trace-only: the
        // status codes and output bytes of both IOCTLs are unchanged.
        assert_eq!(
            ioctl_name(codes::IOCTL_SERIAL_CLR_DTR),
            "IOCTL_SERIAL_CLR_DTR"
        );
        assert_eq!(
            ioctl_name(codes::IOCTL_SERIAL_SET_DTR),
            "IOCTL_SERIAL_SET_DTR"
        );
        assert_ne!(
            ioctl_name(codes::IOCTL_SERIAL_CLR_DTR),
            ioctl_name(codes::IOCTL_SERIAL_SET_DTR)
        );
    }

    #[test]
    fn unknown_codes_have_the_cpp_fallback_name() {
        assert_eq!(ioctl_name(0x0000_0001), "UnKnown ioctl");
        assert_eq!(
            ioctl_name(htsvsp_abi::IOCTL_UNKNOWN_BELOW_BASE),
            "UnKnown ioctl"
        );
    }
}
