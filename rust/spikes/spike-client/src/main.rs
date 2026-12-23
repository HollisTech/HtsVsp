//! M1 spike exerciser (throwaway).
//!
//! Opens the `umdf-probe` device by its interface GUID, then runs one scenario
//! per M1 Definition-of-Done item and prints `CHECK <name> PASS|FAIL <detail>`
//! lines plus a JSON summary. Driven by `scripts/dut-smoke/payload-m1-spike.ps1`
//! on the DUT; see `docs/rust-conversion/04-spike-findings.md`.
//!
//! Usage: `spike-client.exe <result.json> [devcon.exe]`

// Win32 spellings (HANDLE, SOCKET) are kept on purpose: these are the API's own
// type names and renaming them would make the signatures harder to check.
#![allow(clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::io::Write;
use std::ptr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// raw Win32 / Winsock (spike-local, same as the driver's win32.rs)
// ---------------------------------------------------------------------------

type HANDLE = *mut c_void;
type SOCKET = usize;
const INVALID_SOCKET: SOCKET = usize::MAX;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const SPIKE_GUID: Guid = Guid {
    data1: 0x9a3c_1234,
    data2: 0x51ab,
    data3: 0x4c9e,
    data4: [0x9b, 0x2e, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
};

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: HANDLE,
}

#[repr(C)]
struct SockaddrIn {
    family: i16,
    port: u16,
    addr: u32,
    zero: [u8; 8],
}

const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const IPPROTO_TCP: i32 = 6;
const SOL_SOCKET: i32 = 0xffff;
const SO_REUSEADDR: i32 = 0x0004;
const SD_BOTH: i32 = 2;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

const ERROR_IO_PENDING: u32 = 997;
const ERROR_IO_INCOMPLETE: u32 = 996;
const ERROR_OPERATION_ABORTED: u32 = 995;

const CM_GET_DEVICE_INTERFACE_LIST_PRESENT: u32 = 0;
const CR_SUCCESS: u32 = 0;

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT_MS: u32 = 258;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        path: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: HANDLE,
    ) -> HANDLE;
    fn DeviceIoControl(
        device: HANDLE,
        code: u32,
        in_buf: *mut c_void,
        in_len: u32,
        out_buf: *mut c_void,
        out_len: u32,
        returned: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResult(
        device: HANDLE,
        overlapped: *mut Overlapped,
        transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(device: HANDLE, overlapped: *const Overlapped) -> i32;
    fn CreateEventW(
        attributes: *mut c_void,
        manual_reset: i32,
        initial: i32,
        name: *const u16,
    ) -> HANDLE;
    fn WaitForSingleObject(handle: HANDLE, millis: u32) -> u32;
    fn ReadFile(
        file: HANDLE,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn GetLastError() -> u32;
    fn Sleep(millis: u32);
}

#[link(name = "cfgmgr32")]
unsafe extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(
        length: *mut u32,
        class_guid: *const Guid,
        device_id: *const u16,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_ListW(
        class_guid: *const Guid,
        device_id: *const u16,
        buffer: *mut u16,
        length: u32,
        flags: u32,
    ) -> u32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSACleanup() -> i32;
    fn socket(af: i32, ty: i32, protocol: i32) -> SOCKET;
    fn bind(s: SOCKET, name: *const SockaddrIn, len: i32) -> i32;
    fn listen(s: SOCKET, backlog: i32) -> i32;
    fn accept(s: SOCKET, name: *mut SockaddrIn, len: *mut i32) -> SOCKET;
    fn getsockname(s: SOCKET, name: *mut SockaddrIn, len: *mut i32) -> i32;
    fn send(s: SOCKET, buf: *const u8, len: i32, flags: i32) -> i32;
    fn shutdown(s: SOCKET, how: i32) -> i32;
    fn closesocket(s: SOCKET) -> i32;
    fn setsockopt(s: SOCKET, level: i32, optname: i32, optval: *const c_void, optlen: i32) -> i32;
    fn WSAGetLastError() -> i32;
}

// ---------------------------------------------------------------------------
// IOCTL contract: shared with the driver through the `spike-abi` crate
// ---------------------------------------------------------------------------

use spike_abi::{
    IOCTL_ARM_TIMER, IOCTL_CONNECT, IOCTL_ECHO, IOCTL_PARK_CANCELABLE, IOCTL_RECV_BLOCK,
    IOCTL_RECV_PARK, IOCTL_STATS, PAYLOAD_MAX, SpikeStats,
};

// ---------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------

struct Report {
    checks: Vec<(String, bool, String)>,
}

impl Report {
    fn new() -> Self {
        Self { checks: Vec::new() }
    }

    fn check(&mut self, name: &str, passed: bool, detail: impl Into<String>) {
        let detail = detail.into();
        println!(
            "CHECK {name} {} {detail}",
            if passed { "PASS" } else { "FAIL" }
        );
        self.checks.push((name.to_string(), passed, detail));
    }

    fn json(&self) -> String {
        let mut out = String::from("{\n  \"checks\": [\n");
        for (index, (name, passed, detail)) in self.checks.iter().enumerate() {
            let comma = if index + 1 == self.checks.len() {
                ""
            } else {
                ","
            };
            out.push_str(&format!(
                "    {{\"name\": \"{}\", \"passed\": {}, \"detail\": \"{}\"}}{comma}\n",
                escape(name),
                passed,
                escape(detail)
            ));
        }
        let passed = self.checks.iter().filter(|c| c.1).count();
        out.push_str(&format!(
            "  ],\n  \"passed\": {passed},\n  \"total\": {},\n  \"verdict\": \"{}\"\n}}\n",
            self.checks.len(),
            if passed == self.checks.len() {
                "PASS"
            } else {
                "FAIL"
            }
        ));
        out
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
}

fn open_device(extra_flags: u32) -> Result<HANDLE, String> {
    // SAFETY: all buffers are locals sized from the API's own first call.
    unsafe {
        let mut length: u32 = 0;
        let result = CM_Get_Device_Interface_List_SizeW(
            &mut length,
            &SPIKE_GUID,
            ptr::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        );
        if result != CR_SUCCESS {
            return Err(format!("CM_Get_Device_Interface_List_SizeW -> {result}"));
        }
        let mut buffer = vec![0u16; length as usize];
        let result = CM_Get_Device_Interface_ListW(
            &SPIKE_GUID,
            ptr::null(),
            buffer.as_mut_ptr(),
            length,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        );
        if result != CR_SUCCESS {
            return Err(format!("CM_Get_Device_Interface_ListW -> {result}"));
        }
        let path: Vec<u16> = buffer.iter().copied().take_while(|c| *c != 0).collect();
        if path.is_empty() {
            return Err("no device interface present (device not installed/started?)".into());
        }
        let shown = String::from_utf16_lossy(&path);
        println!("device interface: {shown}");

        // The interface path is the documented way in; the two DOS symlinks are
        // tried as fallbacks so a failure names every candidate that was refused.
        let mut candidates = vec![shown.clone()];
        candidates.push(r"\\.\Global\UmdfProbeSpike".to_string());
        candidates.push(r"\\.\UmdfProbeSpike".to_string());

        let mut last_error = 0;
        for candidate in candidates {
            let wide: Vec<u16> = candidate.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                extra_flags,
                ptr::null_mut(),
            );
            if handle != INVALID_HANDLE_VALUE {
                println!("opened: {candidate}");
                return Ok(handle);
            }
            let error = GetLastError();
            println!("open failed: {candidate} -> error {error}");
            last_error = error;
        }
        Err(format!(
            "CreateFileW failed for every candidate, last error {last_error}"
        ))
    }
}

fn stats(device: HANDLE) -> Result<SpikeStats, String> {
    let mut buffer = [0u8; std::mem::size_of::<SpikeStats>()];
    let size = std::mem::size_of::<SpikeStats>() as u32;
    let returned = ioctl_bounded(device, IOCTL_STATS, &[], &mut buffer, 5_000)?;
    if returned != size {
        return Err(format!("IOCTL_STATS returned {returned} of {size} bytes"));
    }
    // SAFETY: the driver wrote exactly `size` bytes into `buffer`.
    Ok(unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<SpikeStats>()) })
}

/// How `DeviceIoControl` returned. A request that completes synchronously must
/// not be waited on: the caller would block on an event the I/O manager has
/// already done with, and a 5 s "pending" report would be a lie about the driver.
enum Call {
    Completed(u32),
    Pending,
    Failed(u32),
}

/// Bounded variant used by every scenario that must not hang a DUT run: issues
/// the request overlapped, waits at most `timeout_ms`, and cancels on timeout.
fn ioctl_bounded(
    device: HANDLE,
    code: u32,
    input: &[u8],
    output: &mut [u8],
    timeout_ms: u32,
) -> Result<u32, String> {
    // SAFETY: OVERLAPPED/buffer live in this frame for the whole call.
    unsafe {
        let (event, mut overlapped, call) = overlapped_ioctl(device, code, input, output);
        match call {
            Call::Failed(err) => {
                CloseHandle(event);
                return Err(format!("DeviceIoControl rejected, err {err}"));
            }
            Call::Completed(bytes) => {
                // The handle is overlapped, so `lpBytesReturned` is not a
                // trustworthy transferred count: with a non-NULL OVERLAPPED the
                // I/O manager reports through the IO_STATUS_BLOCK, and a request
                // that WUDF completes on its own thread can return TRUE with 0 in
                // `lpBytesReturned`. GetOverlappedResult reads the real value and
                // is valid for a synchronous completion too (bWait is harmless
                // once the operation is done). Reading the wrong field is what
                // made the first run report "the Information field arrives as 0".
                let mut transferred: u32 = 0;
                let gsr = GetOverlappedResult(device, &mut *overlapped, &mut transferred, 1);
                let gsr_err = GetLastError();
                let reported = if gsr != 0 { transferred } else { bytes };
                println!(
                    "ioctl {code:#x} path=sync lpBytesReturned={bytes} transferred={transferred} gsr={gsr} err={gsr_err}"
                );
                CloseHandle(event);
                return Ok(reported);
            }
            Call::Pending => {
                println!("ioctl {code:#x} path=pending");
            }
        }
        let wait = WaitForSingleObject(event, timeout_ms);
        if wait != WAIT_OBJECT_0 {
            let _ = CancelIoEx(device, &*overlapped);
            WaitForSingleObject(event, 2_000);
            CloseHandle(event);
            return Err(format!(
                "request still pending after {timeout_ms} ms (wait={wait})"
            ));
        }
        let mut transferred: u32 = 0;
        // bWait = TRUE: the event is already signalled, so this returns at once.
        // With bWait = FALSE the call can report ERROR_IO_INCOMPLETE (996) even
        // though the I/O has completed and the event is set, which is exactly the
        // false failure this run produced.
        let ok = GetOverlappedResult(device, &mut *overlapped, &mut transferred, 1);
        let error = GetLastError();
        CloseHandle(event);
        if ok == 0 {
            Err(format!("GetOverlappedResult failed, err {error}"))
        } else {
            Ok(transferred)
        }
    }
}

fn open_named(path: &str, extra_flags: u32) -> Result<HANDLE, u32> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            extra_flags,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle)
    }
}

/// Is the fault in the interface path? Open the two DOS symlinks the driver
/// created and ask each for IOCTL_STATS. If a symlink handle dispatches while the
/// interface handle does not, the problem is the interface path, not WDF.
fn scenario_symlink(device: &HANDLE, report: &mut Report) {
    let _ = device;
    for path in [r"\\.\UmdfProbeSpike", r"\\.\Global\UmdfProbeSpike"] {
        match open_named(path, FILE_FLAG_OVERLAPPED) {
            Ok(handle) => {
                let size = std::mem::size_of::<SpikeStats>();
                let mut buffer = [0u8; std::mem::size_of::<SpikeStats>()];
                let result = ioctl_bounded(handle, IOCTL_STATS, &[], &mut buffer, 3_000);
                // SAFETY: handle opened above and used once.
                unsafe { CloseHandle(handle) };
                match result {
                    // PASS only on the byte count this IOCTL is defined to
                    // return: `Ok(0)` is exactly what a non-dispatching or
                    // zero-Information path produces, so accepting any Ok()
                    // would make the check unable to fail.
                    Ok(bytes) if bytes as usize == size => report.check(
                        "symlink_dispatch",
                        true,
                        format!("{path} dispatched, IOCTL_STATS returned {bytes} bytes"),
                    ),
                    Ok(bytes) => report.check(
                        "symlink_dispatch",
                        false,
                        format!(
                            "{path} dispatched but IOCTL_STATS returned {bytes} of {size} bytes"
                        ),
                    ),
                    Err(err) => report.check(
                        "symlink_dispatch",
                        false,
                        format!("{path} opened but no dispatch: {err}"),
                    ),
                }
            }
            Err(err) => report.check(
                "symlink_dispatch",
                false,
                format!("{path} CreateFile failed, err {err}"),
            ),
        }
    }
}

fn probe_read(device: &HANDLE, report: &mut Report) {
    // M1 diagnosis: is ANYTHING dispatched? A read on this handle is answered by
    // EvtIoRead, which completes it STATUS_INVALID_DEVICE_REQUEST. The assertion
    // is therefore "the request completed with *the driver's* status", not "no
    // exception was raised": the previous version passed on any outcome,
    // including a read that never dispatched.
    let mut buffer = [0u8; 8];
    let mut transferred: u32 = 0;
    // SAFETY: OVERLAPPED + event + buffer live for the whole call.
    unsafe {
        let event = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event,
        };
        let ok = ReadFile(
            *device,
            buffer.as_mut_ptr() as *mut c_void,
            buffer.len() as u32,
            &mut transferred,
            &mut overlapped,
        );
        let err = if ok == 0 { GetLastError() } else { 0 };
        let mut completed = ok != 0;
        let mut status_err = err;
        let mut read = transferred;
        if ok == 0 && err == ERROR_IO_PENDING {
            let wait = WaitForSingleObject(event, 3_000);
            if wait == WAIT_OBJECT_0 {
                let mut done: u32 = 0;
                let r = GetOverlappedResult(*device, &mut overlapped, &mut done, 1);
                let _ = r;
                status_err = GetLastError();
                read = done;
                // The event fired, so the IRP left the pending state; GSR then
                // reports the operation's own status (0 = failed, error = why).
                completed = status_err != ERROR_IO_INCOMPLETE;
            } else {
                let _ = CancelIoEx(*device, &overlapped);
            }
        }
        CloseHandle(event);
        // ERROR_INVALID_FUNCTION (1) is STATUS_INVALID_DEVICE_REQUEST surfaced to
        // user mode: proof that the driver's EvtIoRead answered the request.
        report.check(
            "probe_read_dispatch",
            completed && status_err == 1 && read == 0,
            format!(
                "completed={completed} status_err={status_err} read={read} (want status_err=1, read=0)"
            ),
        );
    }
    let log =
        std::fs::read_to_string(r"C:\ProgramData\umdf-probe-spike\driver.log").unwrap_or_default();
    report.check(
        "read_dispatch_logged",
        log.contains("EvtIoRead"),
        format!(
            "driver.log EvtIoRead lines={}",
            log.lines().filter(|l| l.contains("EvtIoRead")).count()
        ),
    );
}

/// Start a loopback listener on an ephemeral port; returns the port and a
/// channel that yields the accepted socket once the driver connects.
fn start_listener() -> Result<(u16, mpsc::Receiver<SOCKET>), String> {
    // SAFETY: plain Winsock setup; every handle is closed on the error paths.
    unsafe {
        let listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if listener == INVALID_SOCKET {
            return Err(format!("socket() failed, err {}", WSAGetLastError()));
        }
        let reuse: i32 = 1;
        setsockopt(
            listener,
            SOL_SOCKET,
            SO_REUSEADDR,
            (&raw const reuse).cast(),
            std::mem::size_of::<i32>() as i32,
        );
        let addr = SockaddrIn {
            family: AF_INET as i16,
            port: 0,
            addr: u32::from_ne_bytes([127, 0, 0, 1]),
            zero: [0; 8],
        };
        if bind(listener, &addr, std::mem::size_of::<SockaddrIn>() as i32) != 0 {
            let err = WSAGetLastError();
            closesocket(listener);
            return Err(format!("bind() failed, err {err}"));
        }
        let mut bound = addr;
        let mut len = std::mem::size_of::<SockaddrIn>() as i32;
        if getsockname(listener, &mut bound, &mut len) != 0 {
            let err = WSAGetLastError();
            closesocket(listener);
            return Err(format!("getsockname() failed, err {err}"));
        }
        let port = u16::from_be(bound.port);
        if listen(listener, 1) != 0 {
            let err = WSAGetLastError();
            closesocket(listener);
            return Err(format!("listen() failed, err {err}"));
        }

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let accepted = accept(listener, ptr::null_mut(), ptr::null_mut());
            let _ = tx.send(accepted);
            // The listener socket is deliberately left open for the process
            // lifetime: closing it here would reset the accepted connection.
        });
        Ok((port, rx))
    }
}

fn overlapped_ioctl(
    device: HANDLE,
    code: u32,
    input: &[u8],
    output: &mut [u8],
) -> (HANDLE, Box<Overlapped>, Call) {
    // SAFETY: event created for this call; the OVERLAPPED lives on the heap so
    // its address cannot move while the I/O manager owns it.
    unsafe {
        let event = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
        let mut overlapped = Box::new(Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event,
        });
        let mut returned: u32 = 0;
        let ok = DeviceIoControl(
            device,
            code,
            input.as_ptr() as *mut c_void,
            input.len() as u32,
            output.as_mut_ptr() as *mut c_void,
            output.len() as u32,
            &mut returned,
            &mut *overlapped,
        );
        if ok != 0 {
            return (event, overlapped, Call::Completed(returned));
        }
        let err = GetLastError();
        let call = if err == ERROR_IO_PENDING {
            Call::Pending
        } else {
            Call::Failed(err)
        };
        (event, overlapped, call)
    }
}

// ---------------------------------------------------------------------------
// scenarios
// ---------------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let json_path = args.get(1).cloned();
    let devcon = args.get(2).cloned();

    println!("spike-client: M1 risk spike exerciser");
    // SAFETY: 2.2 Winsock.
    unsafe {
        let mut data = [0u8; 512];
        WSAStartup(0x0202, data.as_mut_ptr());
    }

    let mut report = Report::new();
    // Hard wall against a hung IOCTL taking the whole DUT payload with it.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(90));
        println!("WATCHDOG: 90 s elapsed, aborting");
        std::process::exit(99);
    });

    // Two handles on purpose: a synchronous one for the blocking IOCTLs and an
    // overlapped one for the cancellation test. Passing a NULL OVERLAPPED to a
    // DeviceIoControl on an overlapped handle blocks forever, which is exactly
    // how the first spike run hung.
    let device = match open_device(0) {
        Ok(handle) => handle,
        Err(err) => {
            report.check("device_open", false, err);
            finish(&report, json_path, 1);
            return;
        }
    };
    report.check("device_open", true, "interface opened");
    let overlapped_device = match open_device(FILE_FLAG_OVERLAPPED) {
        Ok(handle) => handle,
        Err(err) => {
            report.check("device_open_overlapped", false, err);
            finish(&report, json_path, 1);
            return;
        }
    };
    report.check(
        "device_open_overlapped",
        true,
        "interface opened overlapped",
    );

    // The synchronous handle exists only to prove a non-overlapped CreateFile
    // still works; every request below goes through the overlapped handle so a
    // stuck IRP can be cancelled instead of hanging the payload.
    // SAFETY: the synchronous handle was opened above and is not used again.
    unsafe { CloseHandle(device) };

    probe_read(&overlapped_device, &mut report);
    scenario_symlink(&overlapped_device, &mut report);
    scenario_echo_4(&overlapped_device, &mut report);
    scenario_echo_260(&overlapped_device, &mut report);
    scenario_connect_and_park(&overlapped_device, &mut report);
    scenario_timer(&overlapped_device, &mut report);
    scenario_cancel(&overlapped_device, &mut report);
    scenario_unload(&overlapped_device, &mut report, devcon);

    // SAFETY: balances the WSAStartup above.
    unsafe {
        WSACleanup();
    }
    let failures = report.checks.iter().filter(|c| !c.1).count();
    finish(&report, json_path, i32::from(failures > 0));
}

fn finish(report: &Report, json_path: Option<String>, code: i32) {
    let json = report.json();
    println!("{json}");
    if let Some(path) = json_path
        && let Ok(mut file) = std::fs::File::create(&path)
    {
        let _ = file.write_all(json.as_bytes());
    }
    std::process::exit(code);
}

fn scenario_echo_4(device: &HANDLE, report: &mut Report) {
    let input = [0x11u8, 0x22, 0x33, 0x44];
    let mut output = [0u8; 4];
    match ioctl_bounded(*device, IOCTL_ECHO, &input, &mut output, 5_000) {
        Ok(returned) => report.check(
            "ioctl_echo_4",
            returned == 4 && output == input,
            format!("returned={returned} out={output:02x?}"),
        ),
        Err(err) => report.check("ioctl_echo_4", false, format!("error {err}")),
    }
}

fn scenario_echo_260(device: &HANDLE, report: &mut Report) {
    let input: Vec<u8> = (0..PAYLOAD_MAX).map(|i| (i % 251) as u8).collect();
    let mut output = vec![0u8; PAYLOAD_MAX];
    match ioctl_bounded(*device, IOCTL_ECHO, &input, &mut output, 5_000) {
        Ok(returned) => report.check(
            "ioctl_echo_260",
            returned as usize == PAYLOAD_MAX && output == input,
            format!("returned={returned} bytes_equal={}", output == input),
        ),
        Err(err) => report.check("ioctl_echo_260", false, format!("error {err}")),
    }
}

/// M1 DoD 2 + 3a: a request parked in the manual queue is retrieved and completed
/// from the driver thread with bytes that arrived over a connected socket.
fn scenario_connect_and_park(device: &HANDLE, report: &mut Report) {
    let (port, accept_rx) = match start_listener() {
        Ok(value) => value,
        Err(err) => {
            report.check("loopback_listener", false, err);
            return;
        }
    };
    report.check(
        "loopback_listener",
        true,
        format!("listening on 127.0.0.1:{port}"),
    );

    let mut connected = [0u8; 4];
    match ioctl_bounded(
        *device,
        IOCTL_CONNECT,
        &(port as u32).to_ne_bytes(),
        &mut connected,
        15_000,
    ) {
        Ok(_) => report.check("ioctl_connect", true, format!("port {port}")),
        Err(err) => {
            report.check("ioctl_connect", false, format!("error {err}"));
            return;
        }
    }

    let accepted = match accept_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(socket) if socket != INVALID_SOCKET => socket,
        Ok(_) => {
            report.check("loopback_accept", false, "accept() returned INVALID_SOCKET");
            return;
        }
        Err(err) => {
            report.check("loopback_accept", false, format!("{err}"));
            return;
        }
    };
    report.check("loopback_accept", true, "driver connected out");

    let handle = *device as usize;
    let parked = std::thread::spawn(move || {
        let device = handle as HANDLE;
        let mut output = [0u8; PAYLOAD_MAX];
        let result = ioctl_bounded(device, IOCTL_RECV_PARK, &[], &mut output, 15_000);
        (result, output)
    });

    unsafe { Sleep(300) };
    let payload = b"SPIKE-HELLO-42";
    let sent = unsafe { send(accepted, payload.as_ptr(), payload.len() as i32, 0) };
    report.check(
        "peer_send",
        sent == payload.len() as i32,
        format!("sent={sent}"),
    );
    // Keep the peer open until the request completes, otherwise recv() sees
    // an orderly close instead of the payload.
    let (result, output) = parked.join().expect("parked request thread panicked");
    unsafe {
        shutdown(accepted, SD_BOTH);
        closesocket(accepted);
    }

    match result {
        Ok(returned) => report.check(
            "parked_recv_completed_from_thread",
            returned as usize == payload.len() && &output[..payload.len()] == payload,
            format!(
                "returned={returned} bytes={:?}",
                String::from_utf8_lossy(&output[..(returned as usize).min(PAYLOAD_MAX)])
            ),
        ),
        Err(err) => report.check(
            "parked_recv_completed_from_thread",
            false,
            format!("error {err}"),
        ),
    }

    match stats(*device) {
        Ok(stats) => report.check(
            "stats_after_recv",
            stats.connect_ok >= 1
                && stats.park_retrieved >= 1
                && stats.park_completed >= 1
                && stats.recv_bytes >= payload.len() as u64,
            format!(
                "connect_ok={} retrieved={} completed={} recv_bytes={}",
                stats.connect_ok, stats.park_retrieved, stats.park_completed, stats.recv_bytes
            ),
        ),
        Err(err) => report.check("stats_after_recv", false, err),
    }
}

/// M1 DoD 4: a WdfTimer used only as a SetEvent wakeup wakes the six-handle wait.
fn scenario_timer(device: &HANDLE, report: &mut Report) {
    let before = match stats(*device) {
        Ok(stats) => stats,
        Err(err) => {
            report.check("timer_arm", false, err);
            return;
        }
    };
    match ioctl_bounded(
        *device,
        IOCTL_ARM_TIMER,
        &250u32.to_ne_bytes(),
        &mut [],
        5_000,
    ) {
        Ok(_) => report.check("timer_arm", true, "armed for 250 ms"),
        Err(err) => {
            report.check("timer_arm", false, format!("error {err}"));
            return;
        }
    }
    unsafe { Sleep(1000) };
    match stats(*device) {
        Ok(after) => report.check(
            "timer_wakes_six_handle_wait",
            after.timer_fires > before.timer_fires && after.timer_wakes > before.timer_wakes,
            format!(
                "fires {}->{} wakes {}->{} last_index={}",
                before.timer_fires,
                after.timer_fires,
                before.timer_wakes,
                after.timer_wakes,
                after.wait_last_index
            ),
        ),
        Err(err) => report.check("timer_wakes_six_handle_wait", false, err),
    }
}

/// M1 DoD 3b: cancellation from user mode sets the driver's cancel event.
fn scenario_cancel(device: &HANDLE, report: &mut Report) {
    let before = match stats(*device) {
        Ok(stats) => stats,
        Err(err) => {
            report.check("cancel_park", false, err);
            return;
        }
    };

    let mut output = [0u8; PAYLOAD_MAX];
    // SAFETY: OVERLAPPED and buffer live until the request completes below.
    let (event, mut overlapped, call) =
        overlapped_ioctl(*device, IOCTL_PARK_CANCELABLE, &[], &mut output);
    match call {
        Call::Failed(err) => {
            unsafe { CloseHandle(event) };
            report.check(
                "cancel_park",
                false,
                format!("DeviceIoControl rejected, err {err}"),
            );
            return;
        }
        Call::Completed(bytes) => {
            unsafe { CloseHandle(event) };
            report.check(
                "cancel_park",
                false,
                format!("request completed instead of parking (returned={bytes})"),
            );
            return;
        }
        Call::Pending => {}
    }

    // The request must still be pending, otherwise there is nothing to cancel.
    let wait = unsafe { WaitForSingleObject(event, 300) };
    if wait != WAIT_TIMEOUT_MS {
        report.check(
            "cancel_park",
            false,
            format!("request completed before CancelIoEx (wait={wait})"),
        );
        return;
    }

    let cancelled = unsafe { CancelIoEx(*device, &*overlapped) };
    let cancel_err = unsafe { GetLastError() };
    let wait = unsafe { WaitForSingleObject(event, 5_000) };
    let mut transferred: u32 = 0;
    let completed = unsafe { GetOverlappedResult(*device, &mut *overlapped, &mut transferred, 1) };
    let complete_err = unsafe { GetLastError() };
    unsafe {
        CloseHandle(event);
    }

    report.check(
        "cancel_park",
        cancelled != 0
            && wait == WAIT_OBJECT_0
            && completed == 0
            && complete_err == ERROR_OPERATION_ABORTED,
        format!(
            "CancelIoEx={cancelled} err={cancel_err} wait={wait} GetOverlappedResult={completed} err={complete_err}"
        ),
    );

    unsafe { Sleep(300) };
    match stats(*device) {
        Ok(after) => report.check(
            "cancel_event_observed",
            after.cancel_events > before.cancel_events && after.cancel_seen > before.cancel_seen,
            format!(
                "cancel_events {}->{} cancel_seen {}->{}",
                before.cancel_events, after.cancel_events, before.cancel_seen, after.cancel_seen
            ),
        ),
        Err(err) => report.check("cancel_event_observed", false, err),
    }
}

/// M1 DoD 5: removal while the driver thread is blocked in an unbounded `recv()`
/// must not hang the UMDF host.
///
/// The request that arms the recv is completed immediately and **no request is
/// held** while `recv()` blocks — the previous run held a parked request, so
/// `devcon remove` answered "Removed on reboot" and `EvtDeviceCleanup` never ran.
/// Here the client closes its handle before asking for removal, then reads the
/// driver's own cleanup lines out of `driver.log`.
fn scenario_unload(device: &HANDLE, report: &mut Report, devcon: Option<String>) {
    let log_path = r"C:\ProgramData\umdf-probe-spike\driver.log";
    let device = *device;
    let Some(devcon) = devcon else {
        report.check("unload_blocked_recv", false, "no devcon path supplied");
        return;
    };

    // A fresh connection whose peer never speaks: recv() has nothing to return.
    let (port, accept_rx) = match start_listener() {
        Ok(value) => value,
        Err(err) => {
            report.check("unload_blocked_recv", false, err);
            return;
        }
    };
    let mut connected = [0u8; 4];
    if let Err(err) = ioctl_bounded(
        device,
        IOCTL_CONNECT,
        &(port as u32).to_ne_bytes(),
        &mut connected,
        15_000,
    ) {
        report.check("unload_blocked_recv", false, format!("connect error {err}"));
        return;
    }
    let Ok(accepted) = accept_rx.recv_timeout(Duration::from_secs(5)) else {
        report.check("unload_blocked_recv", false, "no accept");
        return;
    };
    // Hold the peer open and send nothing: recv() must stay blocked.
    let _peer = accepted;

    if let Err(err) = ioctl_bounded(device, IOCTL_RECV_BLOCK, &[], &mut [], 5_000) {
        report.check(
            "unload_blocked_recv",
            false,
            format!("arm recv error {err}"),
        );
        return;
    }
    let blocked = wait_for_log(log_path, "recv blocked start", 10_000);
    report.check(
        "unload_blocked_recv",
        blocked,
        format!(
            "driver.log {}",
            if blocked {
                "has 'recv blocked start (no request held)'"
            } else {
                "never shows the blocked recv"
            }
        ),
    );

    // No handle, so no IRP can keep the devnode in a "remove on reboot" state.
    // SAFETY: this handle is not used again.
    unsafe { CloseHandle(device) };

    let started = Instant::now();
    let output = std::process::Command::new(&devcon)
        .args(["remove", r"UMDF\UmdfProbeSpike"])
        .output();
    let elapsed = started.elapsed();

    let (ok_exit, text) = match output {
        Ok(output) => (
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        ),
        Err(err) => (false, format!("spawn failed: {err}")),
    };
    let removed_in_session = ok_exit && !text.contains("reboot");
    report.check(
        "unload_remove_device",
        removed_in_session && elapsed < Duration::from_secs(30),
        format!(
            "elapsed_ms={} success={ok_exit} {}",
            elapsed.as_millis(),
            text.trim()
        ),
    );

    // The driver's own cleanup lines are the evidence for the bounded join, and
    // the recv() end line proves the thread left `recv()` rather than being
    // abandoned (no TerminateThread, no thread left in the host).
    let ended = wait_for_log(log_path, "recv blocked end", 10_000);
    let joined = wait_for_log(log_path, "EvtDeviceCleanup join after", 10_000);
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    let join_line = log
        .lines()
        .rev()
        .find(|line| line.contains("EvtDeviceCleanup join after"));
    report.check(
        "unload_recv_unblocked",
        ended,
        format!("recv blocked end line present={ended}"),
    );
    report.check(
        "unload_bounded_join",
        joined && join_line.is_some_and(|line| line.contains("joined=1")),
        join_line
            .unwrap_or("no EvtDeviceCleanup join line in driver.log")
            .trim()
            .to_string(),
    );
    report.check(
        "unload_cleanup_ran",
        log.contains("EvtDeviceCleanup enter"),
        format!(
            "EvtDeviceCleanup enter={}",
            log.lines()
                .filter(|l| l.contains("EvtDeviceCleanup enter"))
                .count()
        ),
    );
}

/// Poll the driver log until `needle` appears, bounded.
fn wait_for_log(path: &str, needle: &str, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if std::fs::read_to_string(path)
            .unwrap_or_default()
            .contains(needle)
        {
            return true;
        }
        unsafe { Sleep(100) }
    }
    false
}
