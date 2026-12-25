//! The case list of the parity matrix (PLAN.md 7.3) and its runner.
//!
//! Two rules make the transcript usable as a fixture:
//!
//! * **Every case establishes its own preconditions.** The run never depends on
//!   what a previous run left behind: the log level and the wait units are set
//!   to known values before they are read, and restored to the driver's startup
//!   values at the end, so two consecutive runs start from the same state.
//! * **Nothing volatile is recorded.** No timestamps, no durations, no absolute
//!   counters - `IOCTL_HTSVSP_REPORT`'s counters are recorded as deltas from the
//!   snapshot the run took at its start. Two runs of the same driver therefore
//!   produce byte-identical JSON, which is the M2 definition of done.

use core::mem::size_of;

use htsvsp_abi::STATUS_PENDING;
use htsvsp_abi::codes;
use htsvsp_abi::{
    HTS_VSP_CONFIG, HTS_VSP_REPORT, SERIAL_BAUD_RATE, SERIAL_LINE_CONTROL, SERIAL_TIMEOUTS,
};

use crate::win32::{self, Handle, IoStatusBlock};

/// What the case's output bytes mean.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Raw bytes: hex them as they came back.
    Plain,
    /// A `HTS_VSP_REPORT`: hex it, but with every counter replaced by its delta
    /// from the run-start snapshot, and publish the deltas as named fields.
    Report,
}

pub struct Case {
    pub id: &'static str,
    pub code: u32,
    pub input: Vec<u8>,
    pub output_len: usize,
    pub shape: Shape,
    /// What the case is for, in one line, so the transcript explains itself.
    pub note: &'static str,
}

/// The run is a sequence, not just a set: `WAIT_ON_MASK` parks until a later
/// `SET_WAIT_MASK`, which is the driver's documented behaviour.
pub enum Step {
    Case(Case),
    /// Issue on a helper thread with a bounded wait; the request is expected to
    /// stay pending until a later case completes it.
    Park(Case),
    /// Join the parked thread and finalise its record.
    AwaitPark,
}

/// The result of one request, as the driver reported it.
#[derive(Clone, Default)]
pub struct Outcome {
    pub status: i32,
    pub information: usize,
    pub output: Vec<u8>,
    /// The case was still pending when its wait expired (only `Park` can do this).
    pub still_pending: bool,
}

pub(crate) fn bytes_of<T>(value: &T) -> &[u8] {
    // SAFETY: every caller passes one of the `#[repr(C)]` ABI structs (or a
    // scalar) that `htsvsp-abi` generated from the header; reading it as bytes is
    // exactly what `DeviceIoControl` does. `size_of::<T>()` bounds the slice and
    // `value` outlives it.
    unsafe { core::slice::from_raw_parts(value as *const T as *const u8, size_of::<T>()) }
}

fn u32_bytes(value: u32) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

fn config_close_connections() -> Vec<u8> {
    let config = HTS_VSP_CONFIG {
        closeConnections: true,
        clientMode: false,
        port: 0,
        address: [0; 256],
    };
    bytes_of(&config).to_vec()
}

fn serial_baud(rate: u32) -> Vec<u8> {
    let value = SERIAL_BAUD_RATE { BaudRate: rate };
    bytes_of(&value).to_vec()
}

fn serial_line_control(stop_bits: u8, parity: u8, word_length: u8) -> Vec<u8> {
    let value = SERIAL_LINE_CONTROL {
        StopBits: stop_bits,
        Parity: parity,
        WordLength: word_length,
    };
    bytes_of(&value).to_vec()
}

fn serial_timeouts(values: [u32; 5]) -> Vec<u8> {
    let value = SERIAL_TIMEOUTS {
        ReadIntervalTimeout: values[0],
        ReadTotalTimeoutMultiplier: values[1],
        ReadTotalTimeoutConstant: values[2],
        WriteTotalTimeoutMultiplier: values[3],
        WriteTotalTimeoutConstant: values[4],
    };
    bytes_of(&value).to_vec()
}

/// The case list, in order.
///
/// The 34 slots PLAN.md 7.3 names are covered code-for-code: the 7 vendor codes
/// (with the buffer variants it asks for), the 12 handled serial codes, the 11
/// success-only no-ops, and the 4 must-fail cases. Variants are separate records
/// with their own ids, because a variant that shares an id could not be diffed
/// independently at M4.
pub fn steps() -> Vec<Step> {
    use Step::{AwaitPark, Case as C, Park};

    vec![
        // ---- vendor: log level. Established explicitly so the run does not
        // inherit whatever the previous run left in Globals.TraceLevel.
        C(Case {
            id: "vendor.set_loglevel.startup",
            code: codes::IOCTL_HTSVSP_SET_LOGLEVEL,
            input: u32_bytes(1),
            output_len: 0,
            shape: Shape::Plain,
            note: "set the trace level to ERROR (1), the non-DBG startup value",
        }),
        C(Case {
            id: "vendor.get_loglevel.initial",
            code: codes::IOCTL_HTSVSP_GET_LOGLEVEL,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "read the trace level back; 4 bytes, DWORD",
        }),
        C(Case {
            id: "vendor.set_wait_units.default",
            code: codes::IOCTL_HTSVSP_SET_WAIT_UNITS,
            input: u32_bytes(3),
            output_len: 0,
            shape: Shape::Plain,
            note: "the documented default (Globals.WaitUnits = 3), set before anything reads it back",
        }),
        C(Case {
            id: "vendor.set_loglevel.zero",
            code: codes::IOCTL_HTSVSP_SET_LOGLEVEL,
            input: u32_bytes(0),
            output_len: 0,
            shape: Shape::Plain,
            note: "level 0 (log everything) is in range",
        }),
        C(Case {
            id: "vendor.get_loglevel.after_zero",
            code: codes::IOCTL_HTSVSP_GET_LOGLEVEL,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "the stored level is 0",
        }),
        C(Case {
            id: "vendor.set_loglevel.out_of_range",
            code: codes::IOCTL_HTSVSP_SET_LOGLEVEL,
            input: u32_bytes(9),
            output_len: 0,
            shape: Shape::Plain,
            note: "level 9 > TRACE_LEVEL_MAX (3): STATUS_SUCCESS and the level is unchanged (plan 7.3 B8)",
        }),
        C(Case {
            id: "vendor.get_loglevel.after_reject",
            code: codes::IOCTL_HTSVSP_GET_LOGLEVEL,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "still 0 - the rejected value did not take",
        }),
        C(Case {
            id: "vendor.set_loglevel.missing_buffer",
            code: codes::IOCTL_HTSVSP_SET_LOGLEVEL,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no input buffer: the copy fails, but the handler still applies its zero-initialised level - a quirk to preserve, not fix",
        }),
        C(Case {
            id: "vendor.get_loglevel.after_missing_buffer",
            code: codes::IOCTL_HTSVSP_GET_LOGLEVEL,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "shows what the quirk above did to the stored level",
        }),
        // ---- vendor: identity, configuration, counters, wait units.
        C(Case {
            id: "vendor.identify",
            code: codes::IOCTL_HTSVSP_IDENTIFY,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no buffers; success means this is an htsvsp port",
        }),
        C(Case {
            id: "vendor.configure.close_connections",
            code: codes::IOCTL_HTSVSP_CONFIGURE,
            input: config_close_connections(),
            output_len: 0,
            shape: Shape::Plain,
            note: "the only CONFIGURE that cannot change the transport: closeConnections=true on an unconfigured port",
        }),
        C(Case {
            id: "vendor.configure.missing_buffer",
            code: codes::IOCTL_HTSVSP_CONFIGURE,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "a 260-byte struct is required; no input buffer must fail the copy",
        }),
        C(Case {
            id: "vendor.report",
            code: codes::IOCTL_HTSVSP_REPORT,
            input: Vec::new(),
            output_len: size_of::<HTS_VSP_REPORT>(),
            shape: Shape::Report,
            note: "144 bytes: the original 12 fields (88) plus the F8/F9 lifecycle counters",
        }),
        C(Case {
            id: "vendor.report.legacy_88",
            code: codes::IOCTL_HTSVSP_REPORT,
            input: Vec::new(),
            output_len: htsvsp_abi::HTS_VSP_REPORT_LEGACY_SIZE,
            shape: Shape::Plain,
            note: "a client built against the original header: the driver must refuse to truncate",
        }),
        C(Case {
            id: "vendor.get_wait_units",
            code: codes::IOCTL_HTSVSP_GET_WAIT_UNITS,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "DWORD, reads back the value the run set at its start",
        }),
        C(Case {
            id: "vendor.unknown_below_base",
            code: htsvsp_abi::IOCTL_UNKNOWN_BELOW_BASE,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "one function below VSP_CODE_BASE: catches a widened dispatch (must-fail)",
        }),
        // ---- the 12 handled serial codes.
        C(Case {
            id: "serial.set_baud_rate",
            code: codes::IOCTL_SERIAL_SET_BAUD_RATE,
            input: serial_baud(115_200),
            output_len: 0,
            shape: Shape::Plain,
            note: "stored only - there is no hardware",
        }),
        C(Case {
            id: "serial.get_baud_rate",
            code: codes::IOCTL_SERIAL_GET_BAUD_RATE,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "reads the stored value back",
        }),
        C(Case {
            id: "serial.set_line_control",
            code: codes::IOCTL_SERIAL_SET_LINE_CONTROL,
            input: serial_line_control(0, 0, 8),
            output_len: 0,
            shape: Shape::Plain,
            note: "8 data bits, no parity, 1 stop bit: WordLength is the bit count (5..8), StopBits/Parity are the serial.h enumerators",
        }),
        C(Case {
            id: "serial.get_line_control",
            code: codes::IOCTL_SERIAL_GET_LINE_CONTROL,
            input: Vec::new(),
            output_len: 3,
            shape: Shape::Plain,
            note: "decoded back from the stored LCR bits",
        }),
        C(Case {
            id: "serial.set_line_control.invalid_word_length",
            code: codes::IOCTL_SERIAL_SET_LINE_CONTROL,
            input: serial_line_control(0, 0, 4),
            output_len: 0,
            shape: Shape::Plain,
            note: "4 data bits is not encodable (5..8 is): STATUS_INVALID_PARAMETER, stored value unchanged",
        }),
        C(Case {
            id: "serial.set_timeouts",
            code: codes::IOCTL_SERIAL_SET_TIMEOUTS,
            input: serial_timeouts([100, 10, 50, 10, 50]),
            output_len: 0,
            shape: Shape::Plain,
            note: "20 bytes, five ULONGs",
        }),
        C(Case {
            id: "serial.get_timeouts",
            code: codes::IOCTL_SERIAL_GET_TIMEOUTS,
            input: Vec::new(),
            output_len: 20,
            shape: Shape::Plain,
            note: "returns a zeroed struct even after the set above - a known quirk to preserve (01 10.3)",
        }),
        C(Case {
            id: "serial.set_modem_control",
            code: codes::IOCTL_SERIAL_SET_MODEM_CONTROL,
            input: u32_bytes(0x0000_0003),
            output_len: 0,
            shape: Shape::Plain,
            note: "stored only",
        }),
        C(Case {
            id: "serial.get_modem_control",
            code: codes::IOCTL_SERIAL_GET_MODEM_CONTROL,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "reads the stored value back",
        }),
        C(Case {
            id: "serial.get_modemstatus",
            code: codes::IOCTL_SERIAL_GET_MODEMSTATUS,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "constant CTS|DSR|DCD (0xb0) - never reflects reality",
        }),
        C(Case {
            id: "serial.set_fifo_control",
            code: codes::IOCTL_SERIAL_SET_FIFO_CONTROL,
            input: u32_bytes(0),
            output_len: 0,
            shape: Shape::Plain,
            note: "stored only",
        }),
        Park(Case {
            id: "serial.wait_on_mask",
            code: codes::IOCTL_SERIAL_WAIT_ON_MASK,
            input: Vec::new(),
            output_len: 4,
            shape: Shape::Plain,
            note: "parked in the wait-mask queue; completed by the next case",
        }),
        C(Case {
            id: "serial.set_wait_mask",
            code: codes::IOCTL_SERIAL_SET_WAIT_MASK,
            input: u32_bytes(0x0000_0091),
            output_len: 0,
            shape: Shape::Plain,
            note: "completes the parked request with a zero mask and STATUS_SUCCESS (plan 7.3 B6)",
        }),
        AwaitPark,
        // ---- the 11 success-only no-ops.
        C(Case {
            id: "serial.set_queue_size",
            code: codes::IOCTL_SERIAL_SET_QUEUE_SIZE,
            input: vec![0; 8],
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op: STATUS_SUCCESS, no state change",
        }),
        C(Case {
            id: "serial.set_dtr",
            code: codes::IOCTL_SERIAL_SET_DTR,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.set_rts",
            code: codes::IOCTL_SERIAL_SET_RTS,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.clr_rts",
            code: codes::IOCTL_SERIAL_CLR_RTS,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.set_xon",
            code: codes::IOCTL_SERIAL_SET_XON,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.set_xoff",
            code: codes::IOCTL_SERIAL_SET_XOFF,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.set_chars",
            code: codes::IOCTL_SERIAL_SET_CHARS,
            input: vec![0; 6],
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op (SERIAL_CHARS is 6 bytes)",
        }),
        C(Case {
            id: "serial.get_chars",
            code: codes::IOCTL_SERIAL_GET_CHARS,
            input: Vec::new(),
            output_len: 6,
            shape: Shape::Plain,
            note: "no-op: STATUS_SUCCESS and NO output written, even though it is a GET",
        }),
        C(Case {
            id: "serial.get_handflow",
            code: codes::IOCTL_SERIAL_GET_HANDFLOW,
            input: Vec::new(),
            output_len: 16,
            shape: Shape::Plain,
            note: "no-op: STATUS_SUCCESS and no output written",
        }),
        C(Case {
            id: "serial.set_handflow",
            code: codes::IOCTL_SERIAL_SET_HANDFLOW,
            input: vec![0; 16],
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        C(Case {
            id: "serial.reset_device",
            code: codes::IOCTL_SERIAL_RESET_DEVICE,
            input: Vec::new(),
            output_len: 0,
            shape: Shape::Plain,
            note: "no-op",
        }),
        // ---- the 4 must-fail cases (the unknown vendor code is above).
        C(Case {
            id: "serial.get_commstatus",
            code: codes::IOCTL_SERIAL_GET_COMMSTATUS,
            input: Vec::new(),
            output_len: 32,
            shape: Shape::Plain,
            note: "in the pretty-printer, not in the switch: STATUS_INVALID_PARAMETER (must-fail)",
        }),
        C(Case {
            id: "serial.purge",
            code: codes::IOCTL_SERIAL_PURGE,
            input: u32_bytes(0x0000_000f),
            output_len: 0,
            shape: Shape::Plain,
            note: "STATUS_INVALID_PARAMETER (must-fail)",
        }),
        C(Case {
            id: "serial.lsrmst_insert",
            code: codes::IOCTL_SERIAL_LSRMST_INSERT,
            input: vec![0; 1],
            output_len: 0,
            shape: Shape::Plain,
            note: "the one code the C++ name table has and the handler does not: STATUS_INVALID_PARAMETER (must-fail)",
        }),
        // ---- leave the device as found: the trace level back at its non-DBG
        // startup value, so the next run starts from the same place.
        C(Case {
            id: "vendor.set_loglevel.restore",
            code: codes::IOCTL_HTSVSP_SET_LOGLEVEL,
            input: u32_bytes(1),
            output_len: 0,
            shape: Shape::Plain,
            note: "restore the ERROR level the driver starts with; the run leaves no state behind",
        }),
    ]
}

/// One request, bounded by `timeout_ms`.
pub fn run_one(
    handle: Handle,
    event: Handle,
    code: u32,
    input: &[u8],
    output_len: usize,
    timeout_ms: u32,
) -> std::io::Result<Outcome> {
    let mut output = vec![0u8; output_len];
    let mut iosb = IoStatusBlock::default();
    let (out_ptr, out_len) = if output_len == 0 {
        (core::ptr::null_mut(), 0)
    } else {
        (output.as_mut_ptr().cast(), output_len as u32)
    };
    let in_ptr = if input.is_empty() {
        core::ptr::null_mut()
    } else {
        // The driver only reads the input buffer; the cast drops `const`.
        input.as_ptr() as *mut core::ffi::c_void
    };

    // SAFETY: `handle` was opened by `win32::open_port`, `event` by
    // `win32::create_event`; `input`/`output` are live for the duration of the
    // call and their lengths are passed alongside; `iosb` is a valid
    // `IO_STATUS_BLOCK`.
    let mut status = unsafe {
        win32::NtDeviceIoControlFile(
            handle,
            event,
            core::ptr::null(),
            core::ptr::null(),
            &mut iosb,
            code,
            in_ptr,
            input.len() as u32,
            out_ptr,
            out_len,
        )
    };

    let mut still_pending = false;
    if status as u32 == STATUS_PENDING {
        // SAFETY: `event` is a live event handle.
        let waited = unsafe { win32::WaitForSingleObject(event, timeout_ms) };
        if waited != win32::WAIT_OBJECT_0 {
            still_pending = true;
        } else {
            // The kernel filled the status block when it completed the request.
            status = iosb.status;
        }
    }

    Ok(Outcome {
        status,
        information: iosb.information,
        output,
        still_pending,
    })
}

/// Replaces every counter in `current` with its delta from `baseline`, leaving
/// `traceLevel`/`waitUnits` absolute. The result is what the transcript records.
pub fn normalize_report(
    current: &HTS_VSP_REPORT,
    baseline: &HTS_VSP_REPORT,
) -> (HTS_VSP_REPORT, [(&'static str, i64); 17]) {
    let mut delta = *current;
    let mut fields = [
        ("bytesWritten", 0i64),
        ("bytesRead", 0),
        ("intervalTimerEvents", 0),
        ("totalTimerEvents", 0),
        ("totalSocketEvents", 0),
        ("sockReadEvents", 0),
        ("sockRecvData", 0),
        ("readQueueEvents", 0),
        ("readDequeue", 0),
        ("waitTimeouts", 0),
        ("peerDisconnects", 0),
        ("reconnects", 0),
        ("reconnectGiveUps", 0),
        ("readsNoTransport", 0),
        ("queueDrains", 0),
        ("fileCleanups", 0),
        ("transportState", 0),
    ];

    macro_rules! delta_of {
        ($name:ident, $slot:expr) => {{
            let difference = current.$name - baseline.$name;
            delta.$name = difference;
            fields[$slot].1 = difference;
        }};
    }

    delta_of!(bytesWritten, 0);
    delta_of!(bytesRead, 1);
    delta_of!(intervalTimerEvents, 2);
    delta_of!(totalTimerEvents, 3);
    delta_of!(totalSocketEvents, 4);
    delta_of!(sockReadEvents, 5);
    delta_of!(sockRecvData, 6);
    delta_of!(readQueueEvents, 7);
    delta_of!(readDequeue, 8);
    delta_of!(waitTimeouts, 9);
    delta_of!(peerDisconnects, 10);
    delta_of!(reconnects, 11);
    delta_of!(reconnectGiveUps, 12);
    delta_of!(readsNoTransport, 13);
    delta_of!(queueDrains, 14);
    delta_of!(fileCleanups, 15);
    delta_of!(transportState, 16);

    (delta, fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn ids() -> Vec<&'static str> {
        steps()
            .into_iter()
            .map(|step| match step {
                Step::Case(case) | Step::Park(case) => case.id,
                Step::AwaitPark => "await-park",
            })
            .collect()
    }

    #[test]
    fn every_case_has_a_unique_id() {
        let ids = ids();
        let unique: HashSet<_> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate case id in {ids:?}");
    }

    #[test]
    fn the_matrix_coverage_counts_hold() {
        let cases: Vec<Case> = steps()
            .into_iter()
            .filter_map(|step| match step {
                Step::Case(case) | Step::Park(case) => Some(case),
                Step::AwaitPark => None,
            })
            .collect();

        // 7 vendor codes + 12 handled serial codes + 11 no-ops = 30 codes, and
        // the 4 must-fail cases each appear once.
        let vendor_codes: HashSet<u32> = cases
            .iter()
            .map(|case| case.code)
            .filter(|code| {
                *code >> 16 == htsvsp_abi::FILE_DEVICE_SERIAL_PORT && (code & 0xffff) >= 200 << 2
            })
            .collect();
        assert_eq!(vendor_codes.len(), 7, "the seven IOCTL_HTSVSP_* codes");

        for must_fail in [
            "vendor.unknown_below_base",
            "serial.get_commstatus",
            "serial.purge",
            "serial.lsrmst_insert",
        ] {
            assert!(ids().contains(&must_fail), "{must_fail} is missing");
        }

        // The parked request is issued before the case that completes it.
        let ids = ids();
        let park = ids
            .iter()
            .position(|id| *id == "serial.wait_on_mask")
            .unwrap();
        let complete = ids
            .iter()
            .position(|id| *id == "serial.set_wait_mask")
            .unwrap();
        let join = ids.iter().position(|id| *id == "await-park").unwrap();
        assert!(park < complete && complete < join);
    }

    #[test]
    fn every_case_establishes_its_input_size() {
        for case in steps().into_iter().filter_map(|step| match step {
            Step::Case(case) | Step::Park(case) => Some(case),
            Step::AwaitPark => None,
        }) {
            // The ABI structs are the ones the header defines; a case that
            // passed a truncated buffer would record a copy failure as driver
            // behaviour.
            match case.id {
                "vendor.configure.close_connections" => assert_eq!(case.input.len(), 260),
                "vendor.configure.missing_buffer" => assert!(case.input.is_empty()),
                "serial.set_timeouts" => assert_eq!(case.input.len(), 20),
                "serial.get_timeouts" => assert_eq!(case.output_len, 20),
                _ => {}
            }
        }
    }
}
