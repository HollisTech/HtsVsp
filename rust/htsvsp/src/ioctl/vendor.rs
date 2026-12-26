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
use htsvsp_wdf::nt::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS, nt_success};
use htsvsp_wdf::request::Request;

use crate::device::DeviceContext;
use crate::driver::GLOBALS;
use crate::ioctl::{bytes_of, bytes_of_mut};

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
            // SAFETY: the caller's contract.
            let status = unsafe { request.read_input(input) };
            // The C++ quirk: no `nt_success` guard here, so a failed copy applies
            // the zero the local started with (`queue.cpp:432-437`). The range rule — a level
            // above `TRACE_LEVEL_MAX` is silently ignored and the level does not move — is
            // `log::request_level`'s, so this call site cannot restate it; probe case B8 measures
            // it against the C++ transcript.
            GLOBALS.set_trace_level(level);
            // SAFETY: as above.
            unsafe { request.complete(status) }
        }
        codes::IOCTL_HTSVSP_REPORT => {
            // `queue.cpp:440-447`: the three live fields are filled in at copy time, everything
            // else is the counter snapshot (M5's data path is the only writer of the counters).
            let stats = device.stats_snapshot();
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
            // `CloseNetwork` (`network.cpp:422`): the shared shutdown protocol, whichever
            // transport is running (M6 owns the service half).
            // SAFETY: the request path runs under the device synchronization scope, so no other
            // callback is inside the context, and `shutdown::stop` joins every thread before it
            // returns.
            unsafe { crate::network::shutdown::stop(device) };
            device.set_transport_state(htsvsp_abi::HTS_VSP_TRANSPORT_NONE);
        } else if client_mode {
            // `ConfigureClient` (`network.cpp:1073`). The ABI struct is rebuilt from the bytes
            // the caller sent so the address array keeps its exact contents.
            // SAFETY: `raw` is exactly `HTS_VSP_CONFIG` bytes and every field of the struct is
            // plain data; the two leading flags are read as bytes above, not as `bool`s.
            let config: HTS_VSP_CONFIG = unsafe { core::mem::transmute_copy(&raw) };
            // SAFETY: the caller's request path owns the device context for this call.
            status = unsafe { crate::network::client::configure(device, &config) };
        } else {
            // `ConfigureService` (`network.cpp:1132`, M6): bind, listen and start the accept
            // loop. `STATUS_UNSUCCESSFUL` is what a failed Win32 call maps to (§5 #12).
            // SAFETY: `raw` is exactly `HTS_VSP_CONFIG` bytes and every field is plain data.
            let config: HTS_VSP_CONFIG = unsafe { core::mem::transmute_copy(&raw) };
            // SAFETY: the caller's request path owns the device context for this call.
            status = unsafe { crate::network::service::configure(device, &config) };
        }
    }

    // SAFETY: the caller owns the request.
    unsafe { request.complete(status) }
}
