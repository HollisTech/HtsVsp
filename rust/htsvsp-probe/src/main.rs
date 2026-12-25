//! `htsvsp-probe` - the differential harness of PLAN.md 7.2/7.3.
//!
//! It sends the parity matrix's IOCTL case list to whichever HtsVsp driver owns
//! the port and writes what came back as JSON. The run against the C++ driver is
//! the fixture (`docs/rust-conversion/parity/baseline-ioctl.json`); the same
//! binary runs against the Rust driver at M4 and the two files are diffed.
//!
//! ```text
//! htsvsp-probe --port COM3 --out baseline-ioctl.json [--meta-out baseline-ioctl.meta.json]
//! ```
//!
//! Determinism is a hard requirement of M2: two consecutive runs against the
//! same driver must be byte-identical. Nothing volatile is in the transcript -
//! the timestamp, the elapsed time and the absolute counters are in the separate
//! `.meta.json`, and REPORT counters in the transcript are deltas from the
//! snapshot the run takes before its first case.

mod cases;
mod datapath;
mod json;
mod win32;

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use htsvsp_abi::HTS_VSP_REPORT;

use cases::{Case, Outcome, Shape, Step};
use json::Fields;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SCHEMA: &str = "htsvsp.parity.ioctl/1";
const META_SCHEMA: &str = "htsvsp.parity.ioctl.meta/1";
const DEFAULT_TIMEOUT_MS: u32 = 5_000;
/// How long the parked `WAIT_ON_MASK` is given to stay pending before the
/// transcript says so. Long enough that an unrelated scheduling delay cannot
/// turn a genuinely parked request into a "timed out" record.
const PARK_TIMEOUT_MS: u32 = 5_000;

fn usage() -> &'static str {
    "usage: htsvsp-probe --port COM3 [--out FILE] [--meta-out FILE] [--timeout-ms N]"
}

struct Options {
    port: String,
    out: Option<String>,
    meta: Option<String>,
    timeout_ms: u32,
}

fn parse_args() -> Result<Options, String> {
    let mut port = None;
    let mut out = None;
    let mut meta = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--port" => port = Some(args.next().ok_or("--port needs a value")?),
            "--out" => out = Some(args.next().ok_or("--out needs a value")?),
            "--meta-out" => meta = Some(args.next().ok_or("--meta-out needs a value")?),
            "--timeout-ms" => {
                timeout_ms = args
                    .next()
                    .ok_or("--timeout-ms needs a value")?
                    .parse()
                    .map_err(|error| format!("--timeout-ms: {error}"))?
            }
            "--version" => {
                println!("htsvsp-probe {VERSION}");
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}\n{}", usage())),
        }
    }
    Ok(Options {
        port: port.ok_or_else(|| format!("--port is required\n{}", usage()))?,
        out,
        meta,
        timeout_ms,
    })
}

fn main() -> ExitCode {
    // `datapath` is the behavioural harness (PLAN.md §7.2 layer 3, M5). It is dispatched before
    // the parity matrix's argument parsing so the matrix's transcript can never depend on it.
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().map(String::as_str) == Some("datapath") {
        return match datapath::run(&arguments[1..]) {
            Ok(0) => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(message) => {
                eprintln!("htsvsp-probe datapath: {message}");
                ExitCode::FAILURE
            }
        };
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("htsvsp-probe: {message}");
            ExitCode::FAILURE
        }
    }
}

/// One case and what the driver answered.
struct Record {
    case: Case,
    outcome: Option<Outcome>,
    /// For a REPORT case: the counter deltas, kept from the moment the reply was
    /// parsed (the bytes in `outcome.output` are already normalized).
    report_deltas: Option<Vec<(&'static str, i64)>>,
}

fn run() -> Result<(), String> {
    let options = parse_args()?;
    let started = Instant::now();
    let started_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);

    let handle = win32::open_port(&options.port)
        .map_err(|error| format!("cannot open \\\\.\\{}: {error}", options.port))?;
    let event = win32::create_event().map_err(|error| format!("CreateEvent: {error}"))?;

    let baseline = match read_report(handle, event, options.timeout_ms) {
        Ok(Some(report)) => report,
        Ok(None) => {
            close(handle, event);
            return Err(
                "IOCTL_HTSVSP_REPORT failed before the first case: this does not look like \
                 an htsvsp port"
                    .to_string(),
            );
        }
        Err(error) => {
            close(handle, event);
            return Err(format!("report snapshot: {error}"));
        }
    };

    let steps = cases::steps();
    let mut records: Vec<Record> = Vec::with_capacity(steps.len());
    let mut parked: Option<(usize, std::thread::JoinHandle<std::io::Result<Outcome>>)> = None;

    for step in steps {
        match step {
            Step::Case(case) => {
                let outcome = cases::run_one(
                    handle,
                    event,
                    case.code,
                    &case.input,
                    case.output_len,
                    options.timeout_ms,
                )
                .map_err(|error| {
                    close(handle, event);
                    format!("case {}: {error}", case.id)
                })?;
                let (outcome, report_deltas) = normalize(case.shape, outcome, baseline);
                records.push(Record {
                    case,
                    outcome: Some(outcome),
                    report_deltas,
                });
            }
            Step::Park(case) => {
                let (sender, receiver) = mpsc::channel();
                let code = case.code;
                let input = case.input.clone();
                let output_len = case.output_len;
                // `handle`/`event` are plain integers: the worker borrows nothing.
                let worker = std::thread::spawn(move || {
                    let _ = sender.send(());
                    cases::run_one(handle, event, code, &input, output_len, PARK_TIMEOUT_MS)
                });
                // Do not issue the completing case until the parked request is
                // really outstanding, or the case would prove nothing.
                let _ = receiver.recv_timeout(Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(100));
                parked = Some((records.len(), worker));
                records.push(Record {
                    case,
                    outcome: None,
                    report_deltas: None,
                });
            }
            Step::AwaitPark => {
                if let Some((index, worker)) = parked.take() {
                    let outcome = worker
                        .join()
                        .map_err(|_| "the parked case panicked".to_string())?
                        .map_err(|error| format!("parked case: {error}"))?;
                    let shape = records[index].case.shape;
                    let (outcome, report_deltas) = normalize(shape, outcome, baseline);
                    records[index].outcome = Some(outcome);
                    records[index].report_deltas = report_deltas;
                }
            }
        }
    }

    if let Some((index, worker)) = parked.take() {
        // Defence in depth: every Park is followed by an AwaitPark in the list,
        // and a silently missing case would weaken the fixture.
        let outcome = worker
            .join()
            .map_err(|_| "the parked case panicked".to_string())?
            .map_err(|error| format!("parked case: {error}"))?;
        let shape = records[index].case.shape;
        let (outcome, report_deltas) = normalize(shape, outcome, baseline);
        records[index].outcome = Some(outcome);
        records[index].report_deltas = report_deltas;
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    close(handle, event);

    let transcript = render_transcript(&options.port, &records);
    match &options.out {
        Some(path) => std::fs::write(path, &transcript)
            .map_err(|error| format!("cannot write {path}: {error}"))?,
        None => print!("{transcript}"),
    }

    if let Some(path) = &options.meta {
        let meta = render_meta(&options.port, started_unix_ms, elapsed_ms, &baseline);
        std::fs::write(path, meta).map_err(|error| format!("cannot write {path}: {error}"))?;
    }

    Ok(())
}

fn close(handle: win32::Handle, event: win32::Handle) {
    // SAFETY: both handles were created by this process and are not used again.
    unsafe {
        win32::CloseHandle(event);
        win32::CloseHandle(handle);
    }
}

/// Turns a REPORT reply into its normalized form plus the deltas it represents.
fn normalize(
    shape: Shape,
    outcome: Outcome,
    baseline: HTS_VSP_REPORT,
) -> (Outcome, Option<Vec<(&'static str, i64)>>) {
    if shape != Shape::Report || outcome.status != 0 || outcome.still_pending {
        return (outcome, None);
    }
    if outcome.output.len() < core::mem::size_of::<HTS_VSP_REPORT>() {
        return (outcome, None);
    }
    // SAFETY: `HTS_VSP_REPORT` is `#[repr(C)]`, all-integer (no invalid bit
    // patterns) and the buffer is at least its size; `read_unaligned` because a
    // `Vec<u8>` is only byte-aligned.
    let current =
        unsafe { core::ptr::read_unaligned(outcome.output.as_ptr().cast::<HTS_VSP_REPORT>()) };
    let (normalized, deltas) = cases::normalize_report(&current, &baseline);
    // SAFETY: reading one initialised ABI struct as bytes.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&normalized as *const HTS_VSP_REPORT).cast::<u8>(),
            core::mem::size_of::<HTS_VSP_REPORT>(),
        )
    };
    let mut outcome = outcome;
    outcome.output = bytes.to_vec();
    (outcome, Some(deltas.to_vec()))
}

fn read_report(
    handle: win32::Handle,
    event: win32::Handle,
    timeout_ms: u32,
) -> Result<Option<HTS_VSP_REPORT>, std::io::Error> {
    let output_len = core::mem::size_of::<HTS_VSP_REPORT>();
    let outcome = cases::run_one(
        handle,
        event,
        htsvsp_abi::codes::IOCTL_HTSVSP_REPORT,
        &[],
        output_len,
        timeout_ms,
    )?;
    if outcome.status != 0 || outcome.output.len() < output_len {
        return Ok(None);
    }
    // SAFETY: as in `normalize`.
    let report =
        unsafe { core::ptr::read_unaligned(outcome.output.as_ptr().cast::<HTS_VSP_REPORT>()) };
    Ok(Some(report))
}

fn render_transcript(port: &str, records: &[Record]) -> String {
    let mut case_blocks = Vec::with_capacity(records.len());
    for record in records {
        case_blocks.push(render_record(record));
    }

    let mut header = Fields::new(2);
    header
        .string("schema", SCHEMA)
        .string("probe_version", VERSION)
        .string("port", port)
        .string("matrix", "PLAN.md 7.3")
        .number("codes_covered", 30)
        .number("must_fail_codes", 4)
        .number("case_count", records.len())
        .string(
            "normalization",
            "IOCTL_HTSVSP_REPORT counters are deltas from the run-start snapshot; traceLevel and \
             waitUnits are absolute; no timestamps, durations or absolute counters are recorded",
        )
        .string(
            "environment",
            "see the matching .meta.json for the run stamp",
        );

    format!(
        "{{\n{},\n  \"cases\": [\n{}\n  ]\n}}\n",
        header.render(),
        case_blocks.join(",\n")
    )
}

fn render_record(record: &Record) -> String {
    let case = &record.case;
    let mut fields = Fields::new(6);
    fields
        .string("id", case.id)
        .string("code", &format!("0x{:08x}", case.code))
        .number("input_len", case.input.len())
        .number("output_len", case.output_len)
        .string("note", case.note);

    match &record.outcome {
        Some(outcome) => {
            fields.string("status", &format!("0x{:08x}", outcome.status as u32));
            fields.number("information", outcome.information);
            fields.number("pending", u8::from(outcome.still_pending));
            fields.hex("output", &outcome.output);
            if let Some(deltas) = &record.report_deltas {
                let mut counters = Fields::new(10);
                for (name, value) in deltas {
                    counters.number(name, *value);
                }
                fields.raw("report_counters_delta", &counters.render_object());
            }
        }
        None => {
            fields
                .string("status", "pending")
                .number("information", 0)
                .number("pending", 1)
                .hex("output", &[]);
        }
    }

    fields.render_object()
}

fn render_meta(
    port: &str,
    started_unix_ms: u128,
    elapsed_ms: u64,
    baseline: &HTS_VSP_REPORT,
) -> String {
    let mut fields = Fields::new(2);
    fields
        .string("schema", META_SCHEMA)
        .string("probe_version", VERSION)
        .string("port", port)
        .string("device_path", &format!("\\\\.\\{port}"))
        .number("started_unix_ms", started_unix_ms)
        .number("elapsed_ms", elapsed_ms)
        .number("report_bytes_written_at_start", baseline.bytesWritten)
        .number("report_bytes_read_at_start", baseline.bytesRead)
        .number("report_file_cleanups_at_start", baseline.fileCleanups)
        .number("report_wait_units_at_start", baseline.waitUnits)
        .string(
            "note",
            "Volatile facts only: the run stamp and the absolute counters the transcript's \
             deltas are relative to. Not part of the byte-for-byte comparison.",
        );
    format!("{{\n{}\n}}\n", fields.render())
}
