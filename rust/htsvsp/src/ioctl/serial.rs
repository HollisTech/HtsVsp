//! The 23 `IOCTL_SERIAL_*` cases — `ComPort/queue.cpp:462-686`.
//!
//! Twelve of them do something; eleven are the "the application expects
//! STATUS_SUCCESS" no-ops (`queue.cpp:671-686`) and are grouped at the end. What
//! they do is deliberately what the C++ does, including the parts that are wrong
//! (PLAN.md §5):
//!
//! * `GET_TIMEOUTS` returns a **zeroed** `SERIAL_TIMEOUTS` even after a successful
//!   `SET_TIMEOUTS` (quirk #3).
//! * `WAIT_ON_MASK` never completes with a mask: it parks the request and only a
//!   later `SET_WAIT_MASK` completes it, with a zero mask and `STATUS_SUCCESS`
//!   (quirk #4, B6 in the matrix).
//! * `GET_CHARS` and `GET_HANDFLOW` are `GET`s that write **nothing** and report
//!   `information = 0`.
//! * `SET_TIMEOUTS` rejects only the all-`MAXULONG` read triple, with
//!   `STATUS_INVALID_PARAMETER`, and stores nothing in that case.
//!
//! `CLR_DTR` is **not** in this list: the C++ has no case for it, so it reaches the
//! default and answers `STATUS_INVALID_PARAMETER`, despite appearing in the name
//! table. That is one of the four must-fail cases.

use htsvsp_abi::{SERIAL_BAUD_RATE, SERIAL_LINE_CONTROL, SERIAL_TIMEOUTS, codes};
use htsvsp_wdf::nt::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS, STATUS_UNSUCCESSFUL, nt_success};
use htsvsp_wdf::queue as wdf_queue;
use htsvsp_wdf::request::Request;

use crate::device::DeviceContext;
use crate::ioctl::{bytes_of, bytes_of_mut};
use crate::serial;

/// The switch for the serial half.
///
/// # Safety
/// As [`crate::ioctl::dispatch`]: the request must be live and owned, and `device`
/// the context of the live device.
pub unsafe fn handle(mut request: Request, device: &mut DeviceContext, code: u32) {
    match code {
        // ---- bytes in, stored only -------------------------------------------------
        codes::IOCTL_SERIAL_SET_BAUD_RATE => {
            let mut baud_rate = SERIAL_BAUD_RATE { BaudRate: 0 };
            // SAFETY: `SERIAL_BAUD_RATE` is a single `ULONG`.
            let input = unsafe { bytes_of_mut(&mut baud_rate) };
            // SAFETY: the caller's contract; the request is live and owned.
            let status = unsafe { request.read_input(input) };
            if nt_success(status) {
                device.set_baud_rate(baud_rate.BaudRate);
            }
            // SAFETY: as above; completing consumes the request.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_SERIAL_GET_BAUD_RATE => {
            let baud_rate = SERIAL_BAUD_RATE {
                BaudRate: device.baud_rate(),
            };
            // SAFETY: as above.
            let output = unsafe { bytes_of(&baud_rate) };
            // SAFETY: as above.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        // The C++ copies the caller's `ULONG` straight into the register, so the
        // register is the destination of the copy.
        codes::IOCTL_SERIAL_SET_MODEM_CONTROL => {
            // SAFETY: a `u32` register.
            let input = unsafe { bytes_of_mut(device.modem_control_register()) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.read_input(input) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_SERIAL_GET_MODEM_CONTROL => {
            let value = *device.modem_control_register();
            // SAFETY: a `u32`, padding-free.
            let output = unsafe { bytes_of(&value) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_SERIAL_SET_FIFO_CONTROL => {
            // SAFETY: a `u32` register.
            let input = unsafe { bytes_of_mut(device.fifo_control_register()) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.read_input(input) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        // A constant, and it says so: `SERIAL_CTS_STATE | SERIAL_DSR_STATE |
        // SERIAL_DCD_STATE` (`queue.cpp:524`).
        codes::IOCTL_SERIAL_GET_MODEMSTATUS => {
            let modem_status = serial::MODEM_STATUS;
            // SAFETY: a `u32`.
            let output = unsafe { bytes_of(&modem_status) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }

        // ---- line control ----------------------------------------------------------
        codes::IOCTL_SERIAL_GET_LINE_CONTROL => {
            let line_control = serial::decode_line_control(*device.line_control_register());
            // SAFETY: `SERIAL_LINE_CONTROL` is three `UCHAR`s.
            let output = unsafe { bytes_of(&line_control) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_SERIAL_SET_LINE_CONTROL => {
            let mut requested = SERIAL_LINE_CONTROL {
                StopBits: 0,
                Parity: 0,
                WordLength: 0,
            };
            // SAFETY: as above.
            let input = unsafe { bytes_of_mut(&mut requested) };
            // SAFETY: the caller's contract.
            let mut status = unsafe { request.read_input(input) };

            // The C++ updates the register unconditionally after its decode switches
            // (`queue.cpp:1177-1205`). A zeroed `requested` — what a failed copy
            // leaves behind — decodes to "invalid word length", whose register value
            // is `current & SERIAL_LCR_BREAK`, which is exactly the C++ result.
            let current = *device.line_control_register();
            let update = serial::apply_line_control(current, &requested);
            if let Some(mask) = update.valid_data_mask {
                device.set_valid_data_mask(mask);
            }
            *device.line_control_register() = update.register;

            // A failed copy keeps the copy's status: the C++ guards each decode on
            // `NT_SUCCESS(status)` and so never overwrites it.
            if nt_success(status) {
                status = update.status;
            }
            // SAFETY: the caller's contract.
            unsafe { request.complete(status) }
        }

        // ---- timeouts --------------------------------------------------------------
        codes::IOCTL_SERIAL_GET_TIMEOUTS => {
            // Quirk #3: a zeroed struct, not the stored values (`queue.cpp:563-571`).
            let timeouts = SERIAL_TIMEOUTS {
                ReadIntervalTimeout: 0,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 0,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 0,
            };
            // SAFETY: five `ULONG`s, no padding.
            let output = unsafe { bytes_of(&timeouts) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_SERIAL_SET_TIMEOUTS => {
            let mut timeouts = SERIAL_TIMEOUTS {
                ReadIntervalTimeout: 0,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 0,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 0,
            };
            // SAFETY: as above.
            let input = unsafe { bytes_of_mut(&mut timeouts) };
            // SAFETY: the caller's contract.
            let mut status = unsafe { request.read_input(input) };

            if nt_success(status)
                && timeouts.ReadIntervalTimeout == u32::MAX
                && timeouts.ReadTotalTimeoutMultiplier == u32::MAX
                && timeouts.ReadTotalTimeoutConstant == u32::MAX
            {
                // `queue.cpp:583-588`: the all-MAXULONG triple is the one rejected
                // combination, and nothing is stored when it is hit.
                status = STATUS_INVALID_PARAMETER;
            }
            if nt_success(status) {
                device.set_timeouts(timeouts);
            }
            // SAFETY: the caller's contract.
            unsafe { request.complete(status) }
        }

        // ---- wait mask -------------------------------------------------------------
        codes::IOCTL_SERIAL_WAIT_ON_MASK => {
            // `queue.cpp:598-638`: complete any request left parked from before with
            // STATUS_UNSUCCESSFUL, then park this one and never complete it here —
            // the C++ `return`s instead of `break`ing.
            // SAFETY: the wait-mask queue is a live manual queue this device owns.
            if let Ok(previously_parked) =
                unsafe { wdf_queue::retrieve_next(device.wait_mask_queue()) }
            {
                // SAFETY: retrieved from the queue, so this code owns it.
                unsafe { previously_parked.complete(STATUS_UNSUCCESSFUL) }
            }

            // SAFETY: live request, live queue. On failure the forward hands the
            // request back, which is the C++ error path.
            if let Err((request, status)) = unsafe { request.forward_to(device.wait_mask_queue()) }
            {
                // SAFETY: the failed forward returned ownership.
                unsafe { request.complete(status) }
            }
        }
        codes::IOCTL_SERIAL_SET_WAIT_MASK => {
            // `queue.cpp:640-669`: if a wait is parked, complete it with a zero mask
            // and the copy's status; then answer STATUS_SUCCESS regardless.
            // SAFETY: the wait-mask queue is a live manual queue this device owns.
            if let Ok(mut parked) = unsafe { wdf_queue::retrieve_next(device.wait_mask_queue()) } {
                let event_mask: u32 = 0;
                // SAFETY: a `u32`.
                let output = unsafe { bytes_of(&event_mask) };
                // SAFETY: we own the retrieved request.
                let status = unsafe { parked.write_output(output) };
                // SAFETY: as above.
                unsafe { parked.complete(status) }
            }
            // "The application expects STATUS_SUCCESS for these IOCTLs."
            // SAFETY: the caller's contract.
            unsafe { request.complete(STATUS_SUCCESS) }
        }

        // ---- the 11 success-only no-ops (`queue.cpp:671-686`) ----------------------
        codes::IOCTL_SERIAL_SET_QUEUE_SIZE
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
            // SAFETY: the caller's contract.
            unsafe { request.complete(STATUS_SUCCESS) }
        }

        // Not reachable through `dispatch`.
        // SAFETY: the caller's contract.
        _ => unsafe { request.complete(STATUS_INVALID_PARAMETER) },
    }
}
