//! `htsvsp-probe datapath …` — the behavioural half of PLAN.md §7.2/§7.3 (B1–B5) and the
//! data-path gates of M5.
//!
//! The parity matrix in [`crate::cases`] is a *contract* harness: one IOCTL per case, one
//! JSON record, byte-identical between runs. This module is the opposite: it exercises the
//! read and write paths the way an application does, and asserts on what came back and how
//! long it took. It is a separate subcommand so the matrix's transcript can never change
//! because a data-path check was added.
//!
//! ```text
//! htsvsp-probe datapath transfer --port COM3 --socket-port 19000 --mb 10
//! htsvsp-probe datapath timeouts --port COM3 --socket-port 19000
//! htsvsp-probe datapath cancel   --port COM3 --socket-port 19000 --iterations 1000
//! htsvsp-probe datapath report   --port COM3
//! ```
//!
//! The peer is `vspControl.exe --echoservice <socket-port>` on the same machine: client mode
//! dials `127.0.0.1:<socket-port>`, and everything written to the port comes back on the read
//! side, which is what makes a byte-for-byte round trip possible without a second host.
//!
//! Every check prints `CHECK <name> PASS|FAIL <detail>` and the run ends with
//! `VERDICT=PASS|FAIL`, so the payload can fail the milestone on the log alone.
//!
//! # The two rules this harness learned the hard way
//!
//! M5's first DUT run had every read answer `STATUS_INVALID_PARAMETER` in ~0 ms and every
//! write complete `STATUS_SUCCESS` with 0 bytes — identically on the Rust build *and* on the
//! C++ baseline. It looked like two broken drivers. It was this file:
//!
//! * **`ByteOffset` must be a live `i64`, never NULL, on a handle opened with
//!   `FILE_FLAG_OVERLAPPED`.** `NtReadFile`/`NtWriteFile` reject a NULL `ByteOffset` with
//!   `STATUS_INVALID_PARAMETER` *before the request reaches any driver*, so no driver
//!   counter moves and both builds look equally broken. `ReadFile`/`WriteFile` hide this by
//!   taking the offset from `OVERLAPPED.Offset` instead of a pointer.
//! * **a completion object belongs to the request.** Its own `IO_STATUS_BLOCK`, its own
//!   auto-reset event, its own `ByteOffset` — never one event reused across requests, which
//!   cannot say which request signalled it.
//!
//! Both live in [`Completion`]. `scripts/dut-smoke/probe-read.c` is the positive control the
//! payload runs first in each phase: it is the client that is known to move bytes, so a
//! "both drivers failed" line can be read as a harness defect with evidence.

use std::time::{Duration, Instant};

use htsvsp_abi::{HTS_VSP_CONFIG, SERIAL_TIMEOUTS, codes};

use crate::win32::{self, Handle, IoStatusBlock};

/// Bytes of a read that must time out with `STATUS_TIMEOUT` (~1.5 s at 3 × `WaitUnits`).
const STATUS_TIMEOUT: i32 = 0x0000_0102;
const STATUS_PENDING: i32 = 0x0000_0103;
const STATUS_SUCCESS: i32 = 0;
const STATUS_CANCELLED: i32 = 0xC000_0120u32 as i32;

struct Results {
    passed: u32,
    failed: u32,
}

impl Results {
    fn new() -> Self {
        Self {
            passed: 0,
            failed: 0,
        }
    }

    fn check(&mut self, name: &str, ok: bool, detail: impl core::fmt::Display) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        println!("CHECK {name} {} {detail}", if ok { "PASS" } else { "FAIL" });
    }
}

struct Options {
    port: String,
    socket_port: u16,
    megabytes: u64,
    iterations: u32,
    chunk: usize,
    /// How many identical transfers to run before the throughput sample is taken. One 10 MB
    /// round trip is ~1.5 s, so a single sample can be a scheduler artefact; the DoD's 95 % bar
    /// deserves a median.
    repeat: u32,
}

impl Options {
    fn parse(args: &[String], default_chunk: usize, default_repeat: u32) -> Result<Self, String> {
        let mut options = Self {
            port: String::new(),
            socket_port: 19000,
            megabytes: 10,
            iterations: 1000,
            chunk: default_chunk,
            repeat: default_repeat,
        };
        let mut args = args.iter();
        while let Some(argument) = args.next() {
            let mut value = || {
                args.next()
                    .cloned()
                    .ok_or_else(|| format!("{argument} needs a value"))
            };
            match argument.as_str() {
                "--port" => options.port = value()?,
                "--socket-port" => {
                    options.socket_port = value()?
                        .parse()
                        .map_err(|e| format!("--socket-port: {e}"))?
                }
                "--mb" => options.megabytes = value()?.parse().map_err(|e| format!("--mb: {e}"))?,
                "--iterations" => {
                    options.iterations =
                        value()?.parse().map_err(|e| format!("--iterations: {e}"))?
                }
                "--chunk" => {
                    options.chunk = value()?.parse().map_err(|e| format!("--chunk: {e}"))?
                }
                "--repeat" => {
                    options.repeat = value()?.parse().map_err(|e| format!("--repeat: {e}"))?
                }
                other => return Err(format!("unknown datapath argument {other:?}")),
            }
        }
        if options.port.is_empty() {
            return Err("datapath needs --port COMx".to_string());
        }
        Ok(options)
    }
}

/// One request's completion state: its own `IO_STATUS_BLOCK`, its own auto-reset event and
/// the live `ByteOffset` a native read or write must be handed.
///
/// The event is created per request and dropped with it, so a completion can never be
/// attributed to the wrong request; `ByteOffset` is `0` and alive because the calls reject
/// NULL on an overlapped handle (see the module docs).
struct Completion {
    status_block: Box<IoStatusBlock>,
    event: Handle,
    byte_offset: i64,
}

impl Completion {
    fn new() -> Result<Self, String> {
        let event = win32::create_event().map_err(|error| format!("CreateEvent: {error}"))?;
        Ok(Self {
            status_block: Box::new(IoStatusBlock::default()),
            event,
            byte_offset: 0,
        })
    }

    /// The request's status and information, waiting for it when the call returned
    /// `STATUS_PENDING`.
    ///
    /// A call that fails synchronously never touched the `IO_STATUS_BLOCK`, so its own status
    /// is what gets reported — reading the block in that case would report a zeroed success.
    fn settle(&self, call: i32, timeout_ms: u32) -> (i32, usize) {
        if call == STATUS_PENDING {
            if !self.wait(timeout_ms) {
                return (STATUS_PENDING, 0);
            }
            (self.status_block.status, self.status_block.information)
        } else if call == STATUS_SUCCESS {
            (self.status_block.status, self.status_block.information)
        } else {
            (call, 0)
        }
    }

    /// Waits for this request's own event. Only meaningful once its call returned pending.
    fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: the event is this request's own, created in `new` and closed in `Drop`.
        unsafe { win32::WaitForSingleObject(self.event, timeout_ms) == win32::WAIT_OBJECT_0 }
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        // SAFETY: the event is live and this is its only owner.
        unsafe { win32::CloseHandle(self.event) };
    }
}

/// One overlapped `NtDeviceIoControlFile`. Returns the driver's exact status and information.
fn ioctl(
    handle: Handle,
    code: u32,
    input: &mut [u8],
    output: &mut [u8],
) -> Result<(i32, usize), String> {
    let mut completion = Completion::new()?;
    // SAFETY: the handle is live for the whole call; every pointer describes a live buffer
    // whose length is passed alongside it, and the boxed `IO_STATUS_BLOCK` outlives the wait.
    let call = unsafe {
        win32::NtDeviceIoControlFile(
            handle,
            completion.event,
            core::ptr::null(),
            core::ptr::null(),
            &mut *completion.status_block,
            code,
            input.as_mut_ptr().cast(),
            input.len() as u32,
            output.as_mut_ptr().cast(),
            output.len() as u32,
        )
    };
    let (status, information) = completion.settle(call, 10_000);
    if status == STATUS_PENDING {
        return Err(format!("ioctl {code:#x} did not complete within 10 s"));
    }
    Ok((status, information))
}

/// `IOCTL_HTSVSP_CONFIGURE` in client mode (`vspControl -c`).
fn configure_client(handle: Handle, socket_port: u16) -> Result<(), String> {
    let mut config = HTS_VSP_CONFIG {
        closeConnections: false,
        clientMode: true,
        port: socket_port,
        address: [0; 256],
    };
    for (slot, byte) in config.address.iter_mut().zip(b"127.0.0.1".iter()) {
        *slot = *byte as i8;
    }
    // SAFETY: `HTS_VSP_CONFIG` is plain data and `bytes_of` only reads the initialised bytes.
    let mut input = crate::cases::bytes_of(&config).to_vec();
    let (status, _) = ioctl(handle, codes::IOCTL_HTSVSP_CONFIGURE, &mut input, &mut [])?;
    if status != STATUS_SUCCESS {
        return Err(format!("CONFIGURE client status {status:#x}"));
    }
    Ok(())
}

fn set_timeouts(handle: Handle, timeouts: SERIAL_TIMEOUTS) -> Result<(), String> {
    // SAFETY: `SERIAL_TIMEOUTS` is five `u32`s, no padding.
    let mut input = crate::cases::bytes_of(&timeouts).to_vec();
    let (status, _) = ioctl(
        handle,
        codes::IOCTL_SERIAL_SET_TIMEOUTS,
        &mut input,
        &mut [],
    )?;
    if status != STATUS_SUCCESS {
        return Err(format!("SET_TIMEOUTS status {status:#x}"));
    }
    Ok(())
}

fn read_report(handle: Handle) -> Option<htsvsp_abi::HTS_VSP_REPORT> {
    let mut output = vec![0u8; core::mem::size_of::<htsvsp_abi::HTS_VSP_REPORT>()];
    let (status, information) =
        ioctl(handle, codes::IOCTL_HTSVSP_REPORT, &mut [], &mut output).ok()?;
    if status != STATUS_SUCCESS || information < output.len() {
        return None;
    }
    // SAFETY: the driver filled `information` bytes of a buffer the size of the structure.
    Some(unsafe { core::ptr::read_unaligned(output.as_ptr().cast()) })
}

/// One overlapped write, waited for, with its own completion object.
fn write_all(handle: Handle, buffer: &mut [u8]) -> Result<usize, String> {
    let mut completion = Completion::new()?;
    // SAFETY: the handle is live; the buffer is live for the call and the wait; the boxed
    // `IO_STATUS_BLOCK` and the `ByteOffset` both outlive the request.
    let call = unsafe {
        win32::NtWriteFile(
            handle,
            completion.event,
            core::ptr::null(),
            core::ptr::null(),
            &mut *completion.status_block,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut completion.byte_offset,
            core::ptr::null_mut(),
        )
    };
    let (status, information) = completion.settle(call, 10_000);
    if status != STATUS_SUCCESS {
        return Err(format!("write status {status:#x}"));
    }
    Ok(information)
}

/// One overlapped read, waited for, with the driver's own status kept.
fn read_exact(handle: Handle, buffer: &mut [u8], timeout_ms: u32) -> Result<(i32, usize), String> {
    let mut completion = Completion::new()?;
    // SAFETY: the handle is live; the buffer outlives the wait; the completion object keeps
    // the `IO_STATUS_BLOCK` and `ByteOffset` alive for the whole request.
    let call = unsafe {
        win32::NtReadFile(
            handle,
            completion.event,
            core::ptr::null(),
            core::ptr::null(),
            &mut *completion.status_block,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut completion.byte_offset,
            core::ptr::null_mut(),
        )
    };
    Ok(completion.settle(call, timeout_ms))
}

/// A read left pending so it can be cancelled from user mode (B5).
///
/// The completion object is returned rather than dropped: its `IO_STATUS_BLOCK` is what
/// `NtCancelIoFileEx` names, and its event is what the cancel's completion signals.
fn read_pending(handle: Handle, buffer: &mut [u8]) -> Result<Completion, String> {
    let mut completion = Completion::new()?;
    // SAFETY: the handle is live; the buffer outlives the request.
    let call = unsafe {
        win32::NtReadFile(
            handle,
            completion.event,
            core::ptr::null(),
            core::ptr::null(),
            &mut *completion.status_block,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut completion.byte_offset,
            core::ptr::null_mut(),
        )
    };
    if call == STATUS_PENDING {
        Ok(completion)
    } else {
        Err(format!("expected STATUS_PENDING, got {call:#x}"))
    }
}

/// Opens `\\.\COMx` for overlapped I/O, with the port named in the error.
fn open_port(port: &str) -> Result<Handle, String> {
    win32::open_port(port).map_err(|error| format!("cannot open the port {port:?}: {error}"))
}

/// The payload of the round trip, as a function of the **absolute** offset, so the comparison
/// does not depend on how the transfer is chunked or how many bytes a single read returned.
fn pattern_byte(offset: usize) -> u8 {
    (offset % 251) as u8
}

/// One whole round trip's outcome, so a run can be repeated and compared without re-printing
/// the same code five times.
struct RoundTrip {
    written: usize,
    received: usize,
    mismatches: usize,
    first_mismatch: Option<usize>,
    identical: bool,
    elapsed: Duration,
    mbps: f64,
}

/// One 10 MB round trip: write a 4096-byte chunk, read exactly that chunk back, repeat.
fn round_trip(handle: Handle, total: usize, chunk: usize) -> Result<RoundTrip, String> {
    let started = Instant::now();
    let mut written = 0usize;
    let mut received = 0usize;
    let mut mismatches = 0usize;
    let mut first_mismatch = None;
    let mut outbound = vec![0u8; chunk];
    let mut readback = vec![0u8; chunk];
    while received < total {
        let want = chunk.min(total - received);
        for (index, byte) in outbound.iter_mut().take(want).enumerate() {
            *byte = pattern_byte(received + index);
        }
        let count = write_all(handle, &mut outbound[..want])?;
        if count != want {
            return Err(format!("write returned {count} of {want}"));
        }
        written += count;

        // Read exactly this chunk back before writing the next one.
        let mut filled = 0usize;
        while filled < want {
            let (status, count) = read_exact(handle, &mut readback[filled..want], 10_000)?;
            if status != STATUS_SUCCESS {
                return Err(format!(
                    "read at {received} of {total} ({filled} of {want} bytes of this chunk back) completed {status:#x} with {count} bytes"
                ));
            }
            if count == 0 {
                return Err(format!("read at {received} returned 0 bytes"));
            }
            filled += count;
        }
        for (index, byte) in readback.iter().enumerate().take(want) {
            if *byte != pattern_byte(received + index) {
                mismatches += 1;
                if first_mismatch.is_none() {
                    first_mismatch = Some(received + index);
                }
            }
        }
        received += want;
    }
    let elapsed = started.elapsed();
    let mbps = if elapsed.as_secs_f64() > 0.0 {
        (total as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64()
    } else {
        0.0
    };
    Ok(RoundTrip {
        written,
        received,
        mismatches,
        first_mismatch,
        identical: mismatches == 0 && received == written && received == total,
        elapsed,
        mbps,
    })
}

/// `datapath transfer`: 10 MB (by default) through the port and back, compared byte for byte.
///
/// The read size is 4096 to match the P0 baseline's access pattern
/// (`baseline-perf.json`: "a 4 KB-at-a-time reader … any Rust comparison must use the same
/// 4096-byte read size").
///
/// **One chunk is in flight at a time: write it, then take its echo back.** The first version
/// wrote all 10 MB and only then started reading, and it aborted at ~4.58 MB on the C++
/// baseline *and* on Rust. That was not a driver defect and not the read total timer: the
/// driver's `WinSockSend` is best-effort on a non-blocking socket (`WSAEventSelect` makes the
/// socket non-blocking, and the C++ ignores `WSAEWOULDBLOCK`), so a writer that runs 10 MB
/// ahead of the reader fills the socket buffers, gets `WSAEWOULDBLOCK`, and silently drops the
/// rest — `REPORT` showed `bytesWritten=4583471` for a 10 MB write. Interleaving keeps the
/// in-flight window at one 4 KB chunk, which is the access pattern the DoD describes, and it
/// makes the round trip measurable instead of dependent on how much the loopback buffers hold.
fn transfer(options: &Options, results: &mut Results) -> Result<(), String> {
    let handle = open_port(&options.port)?;
    configure_client(handle, options.socket_port)?;
    // The total timer bounds one read. With a chunk in flight, its echo is milliseconds away;
    // 2 s is therefore a timeout and not a throughput limit, and it turns "the echo stopped"
    // into a named status with the bytes received instead of a 10 s client wait.
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 0,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 2000,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;

    let total = (options.megabytes * 1024 * 1024) as usize;
    let chunk = options.chunk.clamp(1, 65_536);
    let runs = options.repeat.max(1) as usize;
    // Counters are cumulative for the device instance (`docs/dut-runbook.md` R-19/"counters are
    // cumulative"): a previous scenario in the same boot has already moved bytes through this
    // devnode, so every comparison below is a delta across *this* run's transfers, never an
    // absolute value. Reading the first version's failure
    // (`driver wrote 10485795 ... tool 10485760`) as a dropped write would have been wrong.
    let before = read_report(handle);

    let mut samples = Vec::with_capacity(runs);
    let mut written = 0usize;
    let mut received = 0usize;
    let mut mismatches = 0usize;
    let mut first_mismatch = None;
    let mut identical = true;
    for run in 1..=runs {
        let outcome = round_trip(handle, total, chunk)?;
        println!(
            "DP-TRANSFER run={run} bytes={total} written={} received={} identical={} mismatches={} firstMismatch={:?}",
            outcome.written,
            outcome.received,
            outcome.identical,
            outcome.mismatches,
            outcome.first_mismatch
        );
        println!(
            "DP-TRANSFER run={run} roundTripSeconds={:.3} mbps={:.3} chunk={chunk}",
            outcome.elapsed.as_secs_f64(),
            outcome.mbps
        );
        written += outcome.written;
        received += outcome.received;
        mismatches += outcome.mismatches;
        identical &= outcome.identical;
        if first_mismatch.is_none() {
            first_mismatch = outcome.first_mismatch;
        }
        samples.push(outcome.mbps);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let median = samples[samples.len() / 2];
    println!(
        "DP-TRANSFER-SUMMARY runs={runs} mbpsMin={:.3} mbpsMedian={median:.3} mbpsMax={:.3}",
        samples[0],
        samples[samples.len() - 1]
    );

    results.check(
        "transfer_byte_identical",
        identical && mismatches == 0 && received == written && received == total * runs,
        format!(
            "{mismatches} mismatching byte(s) over {runs} run(s), {received} of {} bytes back",
            total * runs
        ),
    );

    match (before, read_report(handle)) {
        (Some(before), Some(after)) => {
            let driver_written = after.bytesWritten - before.bytesWritten;
            let driver_read = after.bytesRead - before.bytesRead;
            println!(
                "DP-TRANSFER-REPORT bytesWritten={driver_written} bytesRead={driver_read} (delta over {runs} run(s); tool wrote {written}, read {received})"
            );
            results.check(
                "transfer_report_matches_the_tool",
                driver_written == written as i64 && driver_read == received as i64,
                format!("driver wrote {driver_written} / read {driver_read} (tool {written} / {received})"),
            );
            // With one chunk in flight the socket must never push back, so the driver's own send
            // counter has to account for every byte the tool wrote. A shortfall is a dropped
            // write, which is the defect the interleaved shape exists to expose rather than mask.
            let expected = (total * runs) as i64;
            results.check(
                "transfer_no_write_was_dropped",
                driver_written == expected,
                format!("driver accepted {driver_written} of {expected} bytes"),
            );
        }
        _ => {
            results.check("transfer_report_matches_the_tool", false, "REPORT failed");
            results.check("transfer_no_write_was_dropped", false, "REPORT failed");
        }
    }

    // SAFETY: both handles are live and this is the last use.
    unsafe {
        win32::CloseHandle(handle);
    }
    Ok(())
}

/// `datapath timeouts`: B1 (no timers), B2 (interval timer), B3 (total timer).
fn timeouts(options: &Options, results: &mut Results) -> Result<(), String> {
    let handle = open_port(&options.port)?;
    configure_client(handle, options.socket_port)?;

    // B1: no timeouts at all. The driver polls in 500 ms steps and gives up after
    // `WaitUnits` (3) of them: STATUS_TIMEOUT, 0 bytes, ~1.5 s.
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 0,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;
    let mut buffer = vec![0u8; 64];
    let started = Instant::now();
    let (status, count) = read_exact(handle, &mut buffer, 10_000)?;
    let elapsed = started.elapsed();
    println!(
        "DP-B1 status={status:#x} bytes={count} elapsedMs={}",
        elapsed.as_millis()
    );
    results.check(
        "b1_no_timeouts_status_timeout",
        status == STATUS_TIMEOUT && count == 0,
        format!("status {status:#x}, {count} bytes"),
    );
    results.check(
        "b1_about_1_5_seconds",
        (1_200..=2_600).contains(&elapsed.as_millis()),
        format!("{} ms (3 x 500 ms)", elapsed.as_millis()),
    );

    // B2: an interval timer with bytes present: the read completes with what arrived once the
    // line has been quiet for `ReadIntervalTimeout`.
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 300,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;
    let mut payload = *b"INTERVAL";
    write_all(handle, &mut payload)?;
    let mut buffer = vec![0u8; 4096];
    let started = Instant::now();
    let (status, count) = read_exact(handle, &mut buffer, 10_000)?;
    let elapsed = started.elapsed();
    println!(
        "DP-B2 status={status:#x} bytes={count} elapsedMs={}",
        elapsed.as_millis()
    );
    results.check(
        "b2_interval_timer_partial_read",
        status == STATUS_SUCCESS && count == payload.len(),
        format!("status {status:#x}, {count} bytes of {}", payload.len()),
    );
    // Discriminating, not decorative: this check existed to prove the *interval* timer ended
    // the read, and it used to pass on any read that took longer than 250 ms — including one
    // that never completed at all (10 s, STATUS_PENDING). The status and the byte count are
    // part of it now, and the upper bound is what makes "after the interval" mean the interval
    // and not the client's own 10 s wait.
    results.check(
        "b2_after_the_interval",
        status == STATUS_SUCCESS
            && count == payload.len()
            && (250..2_000).contains(&elapsed.as_millis()),
        format!(
            "{} ms (interval 300 ms, bounded above by 2 s)",
            elapsed.as_millis()
        ),
    );

    // B3: a total timer with bytes present: STATUS_CANCELLED carrying what arrived.
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 0,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 400,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;
    let mut payload = *b"TOTAL-TM";
    write_all(handle, &mut payload)?;
    let mut buffer = vec![0u8; 4096];
    let started = Instant::now();
    let (status, count) = read_exact(handle, &mut buffer, 10_000)?;
    let elapsed = started.elapsed();
    println!(
        "DP-B3 status={status:#x} bytes={count} elapsedMs={}",
        elapsed.as_millis()
    );
    results.check(
        "b3_total_timer_cancelled_with_bytes",
        status == STATUS_CANCELLED && count == payload.len(),
        format!("status {status:#x}, {count} bytes of {}", payload.len()),
    );
    results.check(
        "b3_after_the_total_timer",
        status == STATUS_CANCELLED
            && count == payload.len()
            && (350..2_000).contains(&elapsed.as_millis()),
        format!(
            "{} ms (total timer 400 ms, bounded above by 2 s)",
            elapsed.as_millis()
        ),
    );

    // The port must still work afterwards: a read with no data at all must terminate with a
    // named status rather than hanging, which is the property that matters after the timer
    // scenarios have run. **Measured, not assumed:** the C++ baseline answers
    // `STATUS_TIMEOUT` (0x102) here, and the Rust build answers the same, so the check asserts
    // termination — `STATUS_TIMEOUT` or `STATUS_CANCELLED`, 0 bytes, inside 3 s — and prints
    // which. (The DoD does not specify this case; writing `STATUS_CANCELLED` as the only
    // acceptable answer was a guess, and it failed on the reference build in
    // `docs/w11test-baseline/2026-12-25/m5/dut-run-m5-4-driver-fix.log`.) A read path that
    // never completes fails it: the probe's own wait is 10 s and `STATUS_PENDING` is not a
    // named terminal status.
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 0,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 200,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;
    let mut buffer = vec![0u8; 8];
    let started = Instant::now();
    let (status, count) = read_exact(handle, &mut buffer, 10_000)?;
    let elapsed = started.elapsed();
    println!(
        "DP-B3-RECOVER status={status:#x} bytes={count} elapsedMs={}",
        elapsed.as_millis()
    );
    results.check(
        "b3_path_recovers",
        (status == STATUS_TIMEOUT || status == STATUS_CANCELLED)
            && count == 0
            && elapsed.as_millis() < 3_000,
        format!(
            "status {status:#x}, {count} bytes, {} ms",
            elapsed.as_millis()
        ),
    );

    // SAFETY: both handles are live and this is the last use.
    unsafe {
        win32::CloseHandle(handle);
    }
    Ok(())
}

/// `datapath cancel`: B5 — a pending read cancelled from user mode completes `STATUS_CANCELLED`
/// exactly once, over the requested number of iterations.
///
/// "Exactly once" is asserted the only way user mode can: the request is issued with its own
/// completion object (`IO_STATUS_BLOCK`, auto-reset event and `ByteOffset` all its own),
/// `NtCancelIoFileEx` is asked to cancel that one request, and the completion is waited for.
/// Because the event belongs to that one request, a signal cannot survive into the next
/// iteration — a fresh event is the only thing its request can signal. A second completion of
/// the same request would complete the same `IO_STATUS_BLOCK` twice, which the framework
/// rejects with a bugcheck (a dead host in the payload), so the driver's `queueDrains` counter
/// is also compared with the number of cancels that actually returned `STATUS_CANCELLED`.
fn cancel(options: &Options, results: &mut Results) -> Result<(), String> {
    let handle = open_port(&options.port)?;
    configure_client(handle, options.socket_port)?;
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 0,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;

    let before = read_report(handle);
    let mut cancelled = 0u32;
    let mut not_cancelled = 0u32;
    let mut pending_timeouts = 0u32;
    let mut buffer = vec![0u8; 64];
    for iteration in 0..options.iterations {
        // A fresh completion object per iteration: a signal this request leaves behind cannot
        // be read as the next one's, which a shared event could never rule out.
        let completion = read_pending(handle, &mut buffer)?;
        let mut cancel_block = Box::new(IoStatusBlock::default());
        // SAFETY: the request's IOSB is live — `completion` owns it and outlives the cancel —
        // and the handle is live.
        let status = unsafe {
            win32::NtCancelIoFileEx(
                handle,
                &*completion.status_block as *const IoStatusBlock as *mut _,
                &mut *cancel_block,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(format!("iteration {iteration}: cancel status {status:#x}"));
        }
        if !completion.wait(5_000) {
            return Err(format!("iteration {iteration}: completion did not arrive"));
        }
        if completion.status_block.status == STATUS_CANCELLED {
            cancelled += 1;
        } else if completion.status_block.status == STATUS_TIMEOUT {
            // A read that timed out before the cancel arrived is not a lost cancel, but it makes
            // this iteration's evidence weaker; counted separately so the pass condition is
            // honest.
            pending_timeouts += 1;
        } else {
            not_cancelled += 1;
        }
    }

    let after = read_report(handle);
    println!(
        "DP-B5 iterations={} cancelled={cancelled} timeouts={pending_timeouts} other={not_cancelled}",
        options.iterations
    );
    results.check(
        "b5_every_cancel_completed_status_cancelled",
        cancelled == options.iterations && not_cancelled == 0,
        format!("{cancelled} cancelled, {pending_timeouts} timed out first, {not_cancelled} other"),
    );
    match (before, after) {
        (Some(before), Some(after)) => {
            let drains = after.queueDrains - before.queueDrains;
            let waits = after.waitTimeouts - before.waitTimeouts;
            let dequeued = after.readDequeue - before.readDequeue;
            println!(
                "DP-B5-REPORT queueDrains={drains} waitTimeouts={waits} dequeued={dequeued} cancelled={cancelled}"
            );
            // The old check here (`drains + waits + cancelled >= cancelled`) was unfalsifiable:
            // on a build where no read ever reached the reader thread it passed on `0, 0, 0`.
            // The first replacement demanded `dequeued == iterations`, which is **not** what this
            // driver does and cannot be: when the caller cancels a read that is still sitting in
            // the manual queue, the framework completes it there — measured 73 (Rust) and 139
            // (C++) dequeues for 1,000 iterations in `dut-run-m5-5.log`. What is falsifiable, and
            // what a dead read path cannot produce, is that the reader thread **also** served
            // requests in this scenario (`dequeued > 0`; round 1 measured 0 with a dead thread),
            // that no request was left for the drain path, and that every cancel completed
            // exactly once.
            results.check(
                "b5_reader_thread_served_the_cancel_loop",
                dequeued > 0 && drains == 0 && not_cancelled == 0,
                format!(
                    "dequeued {dequeued} of {} iteration(s) (the rest were completed while still queued), {drains} drain(s), {not_cancelled} other",
                    options.iterations
                ),
            );
        }
        _ => results.check(
            "b5_reader_thread_served_the_cancel_loop",
            false,
            "REPORT failed before or after the loop, so the counters cannot be compared",
        ),
    }

    // The port still reads after 1000 cancellations. The read must finish with the bytes, so the
    // interval timer is the right instrument: with **no** timers set (what this loop used
    // before), a read that gets 9 of its 4096 bytes and then goes quiet is the B1 case, and the
    // driver completes it `STATUS_TIMEOUT` with information 0 — the partial bytes are discarded
    // by design (`network.cpp:826-829`), on both builds. `ReadIntervalTimeout` is what says
    // "return what arrived once the line is quiet".
    set_timeouts(
        handle,
        SERIAL_TIMEOUTS {
            ReadIntervalTimeout: 300,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 0,
        },
    )?;
    let mut payload = *b"AFTER-CANCEL";
    write_all(handle, &mut payload)?;
    let mut buffer = vec![0u8; 4096];
    let (status, count) = read_exact(handle, &mut buffer, 10_000)?;
    results.check(
        "b5_path_recovers",
        status == STATUS_SUCCESS && count == payload.len(),
        format!("status {status:#x}, {count} bytes of {}", payload.len()),
    );

    // SAFETY: both handles are live and this is the last use.
    unsafe {
        win32::CloseHandle(handle);
    }
    Ok(())
}

/// `datapath report`: print the counters, for the payload's own comparisons.
fn report(options: &Options, results: &mut Results) -> Result<(), String> {
    let handle = open_port(&options.port)?;
    match read_report(handle) {
        Some(report) => {
            println!(
                "DP-REPORT bytesRead={} bytesWritten={} readDequeue={} sockRecvData={} waitTimeouts={} peerDisconnects={} queueDrains={} readsNoTransport={} transportState={}",
                report.bytesRead,
                report.bytesWritten,
                report.readDequeue,
                report.sockRecvData,
                report.waitTimeouts,
                report.peerDisconnects,
                report.queueDrains,
                report.readsNoTransport,
                report.transportState
            );
            results.check("report_ok", true, "counters read");
        }
        None => results.check("report_ok", false, "IOCTL_HTSVSP_REPORT failed"),
    }
    // SAFETY: both handles are live and this is the last use.
    unsafe {
        win32::CloseHandle(handle);
    }
    Ok(())
}

/// Entry point for `htsvsp-probe datapath <scenario> …`.
pub fn run(args: &[String]) -> Result<u32, String> {
    let scenario = args
        .first()
        .ok_or("usage: htsvsp-probe datapath transfer|timeouts|cancel|report --port COMx …")?;
    let rest = &args[1..];
    let mut results = Results::new();
    match scenario.as_str() {
        "transfer" => {
            let options = Options::parse(rest, 4096, 3)?;
            transfer(&options, &mut results)?;
        }
        "timeouts" => {
            let options = Options::parse(rest, 4096, 1)?;
            timeouts(&options, &mut results)?;
        }
        "cancel" => {
            let options = Options::parse(rest, 64, 1)?;
            cancel(&options, &mut results)?;
        }
        "report" => {
            let options = Options::parse(rest, 1, 1)?;
            report(&options, &mut results)?;
        }
        other => return Err(format!("unknown datapath scenario {other:?}")),
    }
    println!(
        "DATAPATH passed={} failed={}",
        results.passed, results.failed
    );
    println!(
        "VERDICT={}",
        if results.failed == 0 { "PASS" } else { "FAIL" }
    );
    Ok(results.failed)
}
