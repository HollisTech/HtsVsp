//! The seven `IOCTL_HTSVSP_*` codes — `ComPort/queue.cpp:399-460`.
//!
//! All seven are small, and three of them carry a quirk the transcript records:
//!
//! * `SET_LOGLEVEL` applies its value **whatever the copy status was**
//!   (`queue.cpp:432-437`: `level` is initialised to 0, the copy's failure is not
//!   checked, and a client that sends no input buffer therefore sets the level to 0
//!   and gets `STATUS_BUFFER_TOO_SMALL` back). It is preserved.
//! * `REPORT` fills three live fields (`traceLevel`, `waitUnits`, `transportState`)
//!   before copying the whole 144-byte structure, and refuses to truncate: an
//!   88-byte legacy buffer gets `STATUS_INVALID_BUFFER_SIZE` with
//!   `information = 0`.
//! * `CONFIGURE`'s `closeConnections` path is the only configuration M4 can honour;
//!   the client and service paths need the socket (M5/M6) and answer
//!   `STATUS_UNSUCCESSFUL`, which is the status a failed Win32 call maps to
//!   (§5 quirk #12) and is recorded as a deviation against the plan.

use htsvsp_abi::{HTS_VSP_CONFIG, codes};
use htsvsp_wdf::nt::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS, STATUS_UNSUCCESSFUL, nt_success};
use htsvsp_wdf::request::Request;

use crate::device::DeviceContext;
use crate::driver::GLOBALS;
use crate::ioctl::{bytes_of, bytes_of_mut};

/// `TRACE_LEVEL_MAX` — `TRACE_LEVEL_VERBOSE` = `DPFLTR_INFO_LEVEL` = 3
/// (`ComPort/internal.h:62`). `SET_LOGLEVEL` above this is silently ignored.
pub const TRACE_LEVEL_MAX: u32 = 3;

/// The switch for the vendor half.
///
/// # Safety
/// As [`crate::ioctl::dispatch`]: the request must be live and owned, and `device`
/// the context of the live device.
pub unsafe fn handle(mut request: Request, device: &mut DeviceContext, code: u32) {
    match code {
        // "returns success if this port is a htsvsp port" (inc/htsvsp.h).
        codes::IOCTL_HTSVSP_IDENTIFY => {
            // SAFETY: the caller owns the request.
            unsafe { request.complete(STATUS_SUCCESS) }
        }
        codes::IOCTL_HTSVSP_CONFIGURE => {
            // SAFETY: the caller's contract.
            unsafe { configure(request, device) }
        }
        codes::IOCTL_HTSVSP_GET_LOGLEVEL => {
            let level = GLOBALS.trace_level();
            // SAFETY: a `u32` is padding-free.
            let output = unsafe { bytes_of(&level) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_HTSVSP_SET_LOGLEVEL => {
            let mut level: u32 = 0;
            // SAFETY: a `u32` is padding-free.
            let input = unsafe { bytes_of_mut(&mut level) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.read_input(input) };
            // The C++ quirk: no `nt_success` guard here, so a failed copy applies
            // the zero the local started with (`queue.cpp:432-437`).
            if level <= TRACE_LEVEL_MAX {
                GLOBALS.set_trace_level(level);
            }
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_HTSVSP_REPORT => {
            let mut stats = device.stats();
            stats.traceLevel = GLOBALS.trace_level();
            stats.waitUnits = GLOBALS.wait_units();
            stats.transportState = i64::from(device.transport_state());
            // SAFETY: `HTS_VSP_REPORT` is all `INT64`/`DWORD`, no padding.
            let output = unsafe { bytes_of(&stats) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_HTSVSP_GET_WAIT_UNITS => {
            let units = GLOBALS.wait_units();
            // SAFETY: a `u32` is padding-free.
            let output = unsafe { bytes_of(&units) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.write_output(output) };
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_HTSVSP_SET_WAIT_UNITS => {
            let mut units: u32 = 0;
            // SAFETY: a `u32` is padding-free.
            let input = unsafe { bytes_of_mut(&mut units) };
            // SAFETY: the caller's contract.
            let status = unsafe { request.read_input(input) };
            if nt_success(status) {
                GLOBALS.set_wait_units(units);
            }
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        // Not reachable through `dispatch`; answering the default keeps the two
        // switches from disagreeing if either is edited alone.
        _ => {
            // SAFETY: the caller owns the request.
            unsafe { request.complete(STATUS_INVALID_PARAMETER) }
        }
    }
}

/// `IOCTL_HTSVSP_CONFIGURE` (`queue.cpp:403-421`).
///
/// The input is read as **bytes** and the two leading flags are decoded from them
/// rather than as a `HTS_VSP_CONFIG` with `bool` fields: a client may send any byte
/// there, a Rust `bool` may only hold 0 or 1, and reading the struct directly would
/// therefore be undefined behaviour for a value the C++ accepts as "true". The
/// field offsets come from the generated struct, so the ABI is still the single
/// authority (D4).
unsafe fn configure(mut request: Request, device: &mut DeviceContext) {
    let mut raw = [0u8; core::mem::size_of::<HTS_VSP_CONFIG>()];
    // SAFETY: the caller's contract; `raw` is exactly the struct's size.
    let mut status = unsafe { request.read_input(&mut raw) };

    if nt_success(status) {
        let close_connections = raw[core::mem::offset_of!(HTS_VSP_CONFIG, closeConnections)] != 0;
        let client_mode = raw[core::mem::offset_of!(HTS_VSP_CONFIG, clientMode)] != 0;

        if close_connections {
            // `CloseNetwork` (`network.cpp:236`) at M4: there is no socket yet, so
            // the state it owns is the transport state, which goes back to NONE.
            device.set_transport_state(htsvsp_abi::HTS_VSP_TRANSPORT_NONE);
        } else if client_mode {
            // `ConfigureClient` is M5: the plan's M4 scope is the IOCTL surface, and
            // a port that claimed to be configured without a socket would lie to the
            // caller. STATUS_UNSUCCESSFUL is what a failed Win32 call maps to (§5 #12).
            status = STATUS_UNSUCCESSFUL;
        } else {
            // `ConfigureService` is M6, for the same reason.
            status = STATUS_UNSUCCESSFUL;
        }
    }

    // SAFETY: the caller owns the request.
    unsafe { request.complete(status) }
}
