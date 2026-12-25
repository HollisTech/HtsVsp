//! The client data path — `ConfigureClient`, `ConnectClientSocket`, `WinSockSend` and the
//! reader thread `ClientThread` (`ComPort/network.cpp`).
//!
//! What M5 owns, and what it deliberately does not:
//!
//! * **in scope**: the outbound connection (a `getaddrinfo`/`connect`/`TCP_NODELAY` dial
//!   with `WSAEventSelect(FD_READ)`), the reader thread and its six-handle wait, `recv` into
//!   the caller's buffer with the two WDF timers bounding it, cancellation, the fail-fast
//!   read rule (F8), the bounded re-dial after a peer close (F8's second half) and the
//!   counters `IOCTL_HTSVSP_REPORT` copies out;
//! * **not in scope**: the listener and the accept loop, the uninstall/shutdown protocol and
//!   `WSACleanup` (M6). `stop` here exists because a client transport that cannot be torn
//!   down cannot be reconfigured or unloaded — it stops the thread, wakes it with
//!   `shutdown(SD_BOTH)` and closes the socket, with no `TerminateThread` (fix #9). What it
//!   does **not** do is release the thread primitives: they are device lifetime (F11), and
//!   closing them is what broke every second `CONFIGURE` in the C++.
//!
//! ## Why the state is behind a raw pointer
//!
//! The reader thread runs concurrently with the WDF queue callbacks, and both need parts of
//! the same device. The split is explicit:
//!
//! * **atomics** on the device context for everything two threads touch — the socket, the
//!   transport state, the current-request slot, the counters, the terminate flag;
//! * a heap-allocated [`ReadPath`] for the read-path state only the reader thread mutates
//!   while it runs (the timer policy, the byte counters of the request in flight, the dial
//!   target). `CONFIGURE` writes it while no thread is running, and teardown reads it only
//!   after the thread has left.
//!
//! That is the same discipline the C++ relies on with `InterlockedExchangePointer`, written
//! down instead of remembered.
//!
//! ## The wait loop's three rules (measured by the M1 spike, §4 of `04-spike-findings.md`)
//!
//! 1. `WSAEventSelect` makes the socket non-blocking: `recv` says `WSAEWOULDBLOCK` until
//!    `FD_READ`, and the loop retries rather than treating it as an error.
//! 2. `WSAWaitForMultipleEvents` reports the **lowest** signalled index, so no event may be
//!    left signalled. `WSAEnumNetworkEvents` clears the socket event and its recorded events;
//!    the four plain wake events are auto-reset (the wait itself clears them) and the thread
//!    event is the manual-reset terminate latch.
//! 3. A socket that has seen `FD_CLOSE` keeps re-signalling, so the loop closes it and lets
//!    the top of the loop take the peer-gone path.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use htsvsp_abi::{
    HTS_VSP_CONFIG, HTS_VSP_TRANSPORT_CLIENT_DOWN, HTS_VSP_TRANSPORT_CLIENT_UP,
    HTS_VSP_TRANSPORT_NONE,
};
use htsvsp_wdf::nt::{
    STATUS_CANCELLED, STATUS_CONNECTION_ABORTED, STATUS_SUCCESS, STATUS_TIMEOUT,
    STATUS_UNSUCCESSFUL, nt_success,
};
use htsvsp_wdf::queue as wdf_queue;
use htsvsp_wdf::request::Request;
use htsvsp_wdf::win32::{
    self, FD_CLOSE, FD_READ, INVALID_SOCKET, NO_ERROR, Socket, WSA_WAIT_EVENT_0, WSA_WAIT_FAILED,
    WSA_WAIT_TIMEOUT, WSAEWOULDBLOCK, WsaNetworkEvents,
};
use wdk_sys::{NTSTATUS, WDFDEVICE, WDFREQUEST};

use crate::device::{DEVICE_CONTEXT, DeviceContext};
use crate::driver::GLOBALS;
use crate::network::timers::{calculate_read_timers, relative_timeout};
use crate::queue;

/// `RECONNECT_MAX_ATTEMPTS` (`network.cpp:183`).
pub const RECONNECT_MAX_ATTEMPTS: u32 = 10;
/// `RECONNECT_FIRST_DELAY_MS`.
pub const RECONNECT_FIRST_DELAY_MS: u32 = 200;
/// `RECONNECT_MAX_DELAY_MS`.
pub const RECONNECT_MAX_DELAY_MS: u32 = 2000;
/// The `500` ms poll a read with no timers set serves before counting a `WaitUnit`
/// (`network.cpp:798-803`).
pub const WAIT_POLL_MS: u32 = 500;

/// The read-path state the reader thread owns while it runs (`network.cpp`'s
/// `useIntervalTimer` … `crunchDownToOne`, plus the dial target from `Config`).
pub struct ReadPath {
    /// `deviceContext->CurrentRequest` — the request the thread is serving, as a raw handle.
    ///
    /// `0` means "none". Every clear is an atomic exchange, which is what makes "exactly one
    /// completion" true when the thread, the canceller and the teardown all want it.
    current_request: AtomicUsize,
    /// `deviceContext->TerminateThread`, but only ever set once per transport and cleared
    /// before a new thread starts (`resetThreadState`, `network.cpp:88`).
    terminate: AtomicBool,
    /// `deviceContext->ClientThreadActive`.
    thread_active: AtomicU32,
    /// `Config.address`, up to its NUL — what a re-dial resolves.
    address: [i8; 256],
    /// `Config.port`.
    port: u16,
    /// The rest of `calculateReadTimers`'s answer, as the thread last set it.
    timing: Timing,
}

/// The device-context fields `calculateReadTimers` writes and `processRequest` reads
/// (`network.cpp:485-495`). Thread-owned while a thread runs.
#[derive(Clone, Copy, Default)]
struct Timing {
    use_interval_timer: bool,
    /// `IntervalTimeRelative`, in 100 ns units.
    interval_ticks: i64,
    use_total_timer: bool,
    /// `TotalTimeRelative`, in 100 ns units.
    total_ticks: i64,
    /// `NumberNeededForRead` — how many more bytes the caller asked for.
    number_needed_for_read: u32,
    /// `BytesFromLastRead`.
    bytes_from_last_read: u32,
    /// `returnWithWhatsPresent`.
    return_with_whats_present: bool,
    /// `os2ssreturn`.
    os2ssreturn: bool,
    /// `crunchDownToOne` — carried for the trace and for parity with the C++ field; the read
    /// path itself does not branch on it, exactly as the C++ (`network.cpp:553`).
    #[allow(dead_code)]
    crunch_down_to_one: bool,
}

impl ReadPath {
    /// A fresh read path: no request, not terminating, nothing configured.
    #[must_use]
    pub fn new() -> Self {
        Self {
            current_request: AtomicUsize::new(0),
            terminate: AtomicBool::new(false),
            thread_active: AtomicU32::new(0),
            address: [0; 256],
            port: 0,
            timing: Timing::default(),
        }
    }

    /// The request the thread is serving, as a raw handle.
    #[must_use]
    pub fn current(&self) -> Option<usize> {
        let raw = self.current_request.load(Ordering::SeqCst);
        (raw != 0).then_some(raw)
    }

    /// Take the current request, leaving the slot empty — `CompleteCurrentRequest`'s
    /// `InterlockedExchangePointer`.
    #[must_use]
    pub fn take_current(&self) -> Option<usize> {
        let raw = self.current_request.swap(0, Ordering::SeqCst);
        (raw != 0).then_some(raw)
    }

    /// Take the slot only if it still holds `request`, so a caller that has been overtaken
    /// does not complete a request twice.
    #[must_use]
    pub fn take_current_if(&self, request: WDFREQUEST) -> Option<usize> {
        let raw = request as usize;
        if self
            .current_request
            .compare_exchange(raw, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(raw)
        } else {
            None
        }
    }

    /// Park `request` in the slot.
    pub fn set_current(&self, request: WDFREQUEST) {
        self.current_request
            .store(request as usize, Ordering::SeqCst);
    }

    /// Raise the stop flag — `deviceContext->TerminateThread = true` (`network.cpp:362`).
    pub(crate) fn request_terminate(&self) {
        self.terminate.store(true, Ordering::SeqCst);
    }

    /// Clear it before a thread is created (`resetThreadState`, `network.cpp:88-94`).
    pub(crate) fn clear_terminate(&self) {
        self.terminate.store(false, Ordering::SeqCst);
    }

    /// `ClientThreadActive`.
    #[must_use]
    pub fn thread_active(&self) -> u32 {
        self.thread_active.load(Ordering::SeqCst)
    }

    fn enter(&self) {
        self.thread_active.fetch_add(1, Ordering::SeqCst);
    }

    fn leave(&self) {
        self.thread_active.fetch_sub(1, Ordering::SeqCst);
    }

    /// Copy the dial target out of `HTS_VSP_CONFIG` (`deviceContext->Config = *vspConfig`).
    pub(crate) fn set_config(&mut self, config: &HTS_VSP_CONFIG) {
        self.address = config.address;
        self.port = config.port;
    }

    fn address(&self) -> &[i8; 256] {
        &self.address
    }

    /// `Config.port`: the dial target in client mode, the listen port in service mode.
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    fn timing(&self) -> Timing {
        self.timing
    }

    fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
    }
}

impl Default for ReadPath {
    fn default() -> Self {
        Self::new()
    }
}

/// The thread handle slot: `deviceContext->ThreadHandle`, plus the join.
///
/// A `JoinHandle` cannot live inside the framework-allocated device context (its `Drop`
/// would never run), so it is boxed and freed by `evt_device_cleanup`.
pub struct ClientThreadSlot {
    handle: Option<JoinHandle<()>>,
}

impl ClientThreadSlot {
    #[must_use]
    pub fn new() -> Self {
        Self { handle: None }
    }

    pub(crate) fn set(&mut self, handle: JoinHandle<()>) {
        // A previous handle has already been joined or detached by `join_bounded`.
        self.handle = Some(handle);
    }

    fn take(&mut self) -> Option<JoinHandle<()>> {
        self.handle.take()
    }

    fn clear(&mut self) {
        self.handle = None;
    }

    /// Is a thread slot occupied? A finished thread whose handle has not been taken still
    /// answers `true`; the shutdown plan's join is what reaps it.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    /// Join the slot's thread, waiting at most `timeout_ms`.
    ///
    /// `JoinHandle::join` has no timeout, so this polls `is_finished` in 10 ms steps — the shape
    /// the first M5 teardown used. A handle that misses the bound is **dropped, which detaches
    /// the thread; it is never killed** (fix #9). The slot is emptied either way, so a later
    /// configure starts from a clean state.
    pub fn join_bounded(&mut self, timeout_ms: u64) -> crate::network::shutdown::JoinOutcome {
        let Some(handle) = self.take() else {
            // Nothing was running: the plan only asks for a join when the state said so, and a
            // second teardown must not wait five seconds for a thread that is already gone.
            return crate::network::shutdown::JoinOutcome::Joined;
        };
        let deadline = Duration::from_millis(timeout_ms);
        let step = Duration::from_millis(10);
        let mut waited = Duration::ZERO;
        while !handle.is_finished() && waited < deadline {
            thread::sleep(step);
            waited += step;
        }
        self.clear();
        if handle.is_finished() {
            let _ = handle.join();
            crate::network::shutdown::JoinOutcome::Joined
        } else {
            crate::trace!(
                "thread slot: the thread did not stop in {timeout_ms}ms; detaching it (never killed)"
            );
            drop(handle);
            crate::network::shutdown::JoinOutcome::TimedOut
        }
    }
}

impl Default for ClientThreadSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// `WSAStartup`, called once from `DriverEntry` (`driver.cpp:37`).
pub fn initialise() -> Result<(), i32> {
    // SAFETY: `DriverEntry` runs once per driver load, before any socket call.
    unsafe { win32::wsa_startup() }
}

/// `ConfigureClient` (`network.cpp:1073`): tear the old transport down, dial, start the
/// reader thread.
///
/// # Safety
/// `device` must be the live device context and no reader thread may be running for it
/// (`stop` is called first, and it waits for the thread).
pub unsafe fn configure(device: &mut DeviceContext, config: &HTS_VSP_CONFIG) -> NTSTATUS {
    // The C++ tears the old transport down first and, with it, every request left pending on
    // it (F9). A re-configure therefore starts from an empty queue.
    // SAFETY: the caller's contract.
    unsafe { super::shutdown::stop(device) };

    // `deviceContext->Config = *vspConfig; TransportState = CLIENT_DOWN`.
    // SAFETY: the read path is device lifetime and no thread is running.
    let path = device.read_path();
    if path.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    // SAFETY: as above.
    unsafe { (*path).set_config(config) };
    device.set_transport_state(HTS_VSP_TRANSPORT_CLIENT_DOWN);

    // SAFETY: the context is live and no thread runs; the primitives are device lifetime and
    // are created by `EvtDeviceAdd` (F11).
    if !unsafe { device.thread_primitives_ready() } {
        device.set_transport_state(HTS_VSP_TRANSPORT_NONE);
        crate::trace!("client configure: thread primitives unavailable; no transport");
        return STATUS_UNSUCCESSFUL;
    }

    // SAFETY: the context is live and no thread runs.
    if !unsafe { connect_client_socket(device) } {
        device.set_transport_state(HTS_VSP_TRANSPORT_NONE);
        crate::trace!("client configure failed: no transport, reads will fail fast");
        return STATUS_UNSUCCESSFUL;
    }

    device.set_transport_state(HTS_VSP_TRANSPORT_CLIENT_UP);

    // `resetThreadState`: a thread created after a previous teardown must not exit on its
    // first loop test (F8's own trap, `network.cpp:88-94`).
    // SAFETY: as above.
    unsafe { reset_thread_state(device, path) };

    // SAFETY: the device handle is live for as long as the thread uses it — teardown joins
    // the thread before the device context is freed.
    match unsafe { spawn_reader(device) } {
        Ok(()) => {
            crate::trace_at!(crate::TRACE_LEVEL_INFO, "client thread is ready");
            STATUS_SUCCESS
        }
        Err(()) => {
            // SAFETY: as above.
            unsafe { close_client_socket(device) };
            device.set_transport_state(HTS_VSP_TRANSPORT_NONE);
            STATUS_UNSUCCESSFUL
        }
    }
}

/// `resetThreadState` (`network.cpp:88-94`): clear what teardown leaves set, before a thread
/// is created.
///
/// `stop` sets `TerminateThread` **and** signals the manual-reset `ThreadEvent`, and neither
/// is cleared by the teardown itself. The first M5 DUT run cleared only the flag and re-armed
/// only the socket event, so the thread `configure` created next saw slot 1 already signalled
/// on its first `WSAWaitForMultipleEvents`, took the terminate branch and exited — leaving a
/// live socket, requests parked in the read queue and nobody to dequeue them
/// (`readDequeue=0` with `readQueueEvents` climbing, `transportState=2`, writes still working).
/// The C++ records the same trap as F8 and clears both; so does this.
///
/// # Safety
/// `device` must be a live device context and `path` its read path; no reader thread may be
/// running.
unsafe fn reset_thread_state(device: &DeviceContext, path: *mut ReadPath) {
    // SAFETY: the caller's contract; the read path is device lifetime.
    unsafe { super::shutdown::reset_signals(device, path) }
}

/// Start the reader thread for `device`, as the transport thread (client mode).
///
/// # Safety
/// The device context must be live, a socket must be connected, and no reader thread may be
/// running for it.
unsafe fn spawn_reader(device: &mut DeviceContext) -> Result<(), ()> {
    // SAFETY: the caller's contract.
    unsafe { spawn_reader_for(device, ReaderSlot::Transport) }
}

/// Which thread slot a reader is spawned into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReaderSlot {
    /// `ThreadHandle` — client mode's only thread.
    Transport,
    /// `ClientThreadHandle` — the reader the accept loop starts for one connection (M6).
    Connection,
}

/// Start a reader thread for `device` into `slot`.
///
/// # Safety
/// As [`spawn_reader`]; in service mode a connection must be accepted and event-selected on the
/// client socket event before this is called.
pub(crate) unsafe fn spawn_reader_for(
    device: &mut DeviceContext,
    slot: ReaderSlot,
) -> Result<(), ()> {
    let raw = device.device();
    // WDFDEVICE is a pointer; the thread re-derives the context from it every iteration, so a
    // stale `&mut` is never carried across the thread boundary.
    let device_bits = raw as usize;
    let handle = thread::Builder::new()
        .name("htsvsp-read".to_string())
        .spawn(move || reader_main(device_bits as WDFDEVICE))
        .map_err(|_| ())?;
    match slot {
        ReaderSlot::Transport => device.thread_slot_mut().set(handle),
        ReaderSlot::Connection => device.reader_slot_mut().set(handle),
    }
    Ok(())
}

/// `ClientThread` (`network.cpp:662`): the read loop.
///
/// Runs on its own thread inside `WUDFHost.exe` (the M1 spike proved a `std::thread` there
/// survives device unload). Everything it touches goes through `context`/`path` raw pointers
/// — see the module docs for why.
fn reader_main(device: WDFDEVICE) {
    // SAFETY: teardown joins this thread before the device context is freed, and the device
    // handle was live when the thread was started.
    let context = unsafe { DEVICE_CONTEXT.get_raw(device.cast()) };
    if context.is_null() {
        return;
    }
    // SAFETY: the read path is device lifetime and outlives the thread.
    let path = unsafe { (*context).read_path() };
    if path.is_null() {
        return;
    }
    // SAFETY: as above.
    unsafe { (*path).enter() };

    // SAFETY: the event handles are device lifetime and non-null by construction.
    let events = unsafe {
        [
            (*context).client_socket_event(),
            (*context).thread_event(),
            (*context).read_queue_event(),
            (*context).cancel_event(),
            (*context).interval_timer_event(),
            (*context).total_timer_event(),
        ]
    };
    // F11: `WSAWaitForMultipleEvents` rejects an array holding a null handle, and a loop that
    // kept calling it would spin for ever with every read dequeued and none served. Refuse to
    // run instead of failing silently — the C++ learnt this the hard way.
    if events.iter().any(|event| event.is_null()) {
        crate::trace!("ClientThread: a wait handle is NULL; refusing to run");
        // SAFETY: as above.
        unsafe {
            (*context).set_transport_state(HTS_VSP_TRANSPORT_NONE);
            signal_client_exited(&*context);
            (*path).leave();
        }
        return;
    }

    let mut network_events = WsaNetworkEvents::default();
    let mut wait_timed_out = false;
    let mut wait_failed = false;

    loop {
        // SAFETY: as above.
        if unsafe { (*path).terminate.load(Ordering::SeqCst) } || wait_failed {
            break;
        }
        // SAFETY: as above.
        let socket = unsafe { (*context).client_socket() };

        if socket == INVALID_SOCKET {
            // The transport went away: the peer closed, recv reported a broken connection, or
            // the socket was torn down. The in-flight read fails with a named status instead
            // of hanging.
            // SAFETY: as above.
            unsafe {
                (*context)
                    .stats
                    .peer_disconnects
                    .fetch_add(1, Ordering::SeqCst);
                queue::complete_current_request(context, STATUS_CONNECTION_ABORTED);
            }

            // SAFETY: as above.
            let transport = unsafe { (*context).transport_state() };
            if transport == HTS_VSP_TRANSPORT_CLIENT_UP
                || transport == HTS_VSP_TRANSPORT_CLIENT_DOWN
            {
                // Client mode: re-dial on our own. Reads issued while the attempt series runs
                // fail fast (EvtIoRead, CLIENT_DOWN).
                // SAFETY: as above.
                if !unsafe { reconnect(context, path) } {
                    // The attempt budget is spent (or a teardown is in flight): nothing can
                    // serve a read any more, so fail the queued ones too.
                    // SAFETY: as above.
                    unsafe { queue::cancel_pending_reads(context, None, "reconnect gave up") };
                    break;
                }
                network_events = WsaNetworkEvents::default();
                // SAFETY: the socket event is a live WSA event.
                unsafe { win32::wsa_reset_event(events[0]) };
                continue;
            }

            // Service mode (M6) or never configured: leave the loop.
            crate::trace!("peer closed; leaving the read loop");
            break;
        }

        // SAFETY: as above.
        if unsafe { (*path).current() }.is_none() {
            // SAFETY: the read queue is a live manual queue of this device.
            if let Ok(request) = unsafe { wdf_queue::retrieve_next((*context).read_queue()) } {
                let handle = request.handle();
                // SAFETY: as above.
                unsafe {
                    (*path).set_current(handle);
                    (*context).stats.read_dequeue.fetch_add(1, Ordering::SeqCst);
                    calculate_timers(context, path, handle);
                }
                // The slot owns the handle now; completing is the slot's job.
                request.leak();
            }
        }

        // SAFETY: as above.
        if let Some(handle) = unsafe { (*path).current() } {
            if (network_events.lNetworkEvents & FD_READ) != 0 || wait_timed_out {
                wait_timed_out = false;
                // SAFETY: as above.
                unsafe { process_request(context, path, socket, &mut network_events) };
            }
            let _ = handle;
        }

        // Mark cancelable, arm the timers, wait, unmark. The thread does not touch the
        // request between the mark and the unmark: that window belongs to the cancel path.
        // SAFETY: as above.
        let current = unsafe { (*path).current() };
        let mut timeout = win32::INFINITE_TIMEOUT;
        if let Some(handle) = current {
            // SAFETY: the slot holds a live request.
            let Some(mut request) = (unsafe { Request::from_raw(handle as WDFREQUEST) }) else {
                // SAFETY: as above.
                let _ = unsafe { (*path).take_current() };
                continue;
            };
            // SAFETY: live request, owned by this thread.
            let status = unsafe { request.mark_cancelable(Some(queue::evt_read_request_cancel)) };
            if !nt_success(status) {
                // Already cancelled before it could be marked: the cancel callback will not
                // run, so this thread is the one that must complete it.
                crate::trace!("read {handle:#x}: mark cancelable {status:#x}; completing");
                request.leak();
                // SAFETY: as above.
                unsafe { queue::complete_current_request(context, STATUS_CANCELLED) };
                continue;
            }
            // SAFETY: as above.
            let timing = unsafe { (*path).timing() };
            // SAFETY: the timers are device lifetime; stopping a stopped timer is harmless.
            unsafe {
                if timing.use_interval_timer {
                    if let Some(timer) = &(*context).interval_timer() {
                        let _ = timer.start(timing.interval_ticks);
                    }
                } else if let Some(timer) = &(*context).interval_timer() {
                    let _ = timer.stop(false);
                }
                if timing.use_total_timer {
                    if let Some(timer) = &(*context).total_timer() {
                        let _ = timer.start(timing.total_ticks);
                    }
                } else if let Some(timer) = &(*context).total_timer() {
                    let _ = timer.stop(false);
                }
            }
            if !timing.use_interval_timer && !timing.use_total_timer {
                // No timer bounds this read: poll in 500 ms steps, which is what counts a
                // `WaitUnit` (`network.cpp:798-803`).
                timeout = WAIT_POLL_MS;
            }
            request.leak();
        }

        // SAFETY: every handle is live and non-null (checked above).
        let result = unsafe { win32::wsa_wait_for_events(&events, timeout) };

        // Take the request back before touching it again. `STATUS_CANCELLED` means the cancel
        // callback has run (or will): the request is no longer this thread's to complete, and
        // this thread is nevertheless the only completer — see `evt_read_request_cancel`.
        // SAFETY: as above.
        if let Some(handle) = unsafe { (*path).current() } {
            // SAFETY: the slot holds a live request.
            if let Some(mut request) = unsafe { Request::from_raw(handle as WDFREQUEST) } {
                // SAFETY: live request, previously marked cancelable by this thread.
                let status = unsafe { request.unmark_cancelable() };
                request.leak();
                if status == STATUS_CANCELLED {
                    crate::trace_at!(
                        crate::TRACE_LEVEL_INFO,
                        "read {handle:#x}: cancelled; completing once"
                    );
                    // SAFETY: as above.
                    unsafe { queue::complete_current_request(context, STATUS_CANCELLED) };
                    continue;
                }
            }
        }

        match result {
            WSA_WAIT_TIMEOUT => {
                wait_timed_out = true;
                // SAFETY: as above.
                unsafe { handle_wait_timeout(context, path) };
            }
            result if result == WSA_WAIT_EVENT_0 => {
                // SAFETY: as above.
                unsafe {
                    (*context)
                        .stats
                        .total_socket_events
                        .fetch_add(1, Ordering::SeqCst);
                }
                network_events = WsaNetworkEvents::default();
                // SAFETY: the socket is event-selected on `events[0]`; the call also resets the
                // event, which is what keeps the other five slots reachable.
                match unsafe { win32::wsa_enum_network_events(socket, events[0]) } {
                    Ok(reported) => network_events = reported,
                    Err(error) => {
                        crate::trace!("WSAEnumNetworkEvents error {error}");
                    }
                }
                if (network_events.lNetworkEvents & FD_READ) != 0 {
                    // SAFETY: as above.
                    unsafe {
                        (*context)
                            .stats
                            .sock_read_events
                            .fetch_add(1, Ordering::SeqCst)
                    };
                } else if network_events.lNetworkEvents == 0 {
                    crate::trace_at!(crate::TRACE_LEVEL_VERBOSE, "socket event zero (normal)");
                } else {
                    crate::trace_at!(
                        crate::TRACE_LEVEL_INFO,
                        "unexpected socket event {:#x}",
                        network_events.lNetworkEvents
                    );
                }
                // A socket that has seen FD_CLOSE keeps its event signalled and would starve
                // the other five slots; close it and let the top of the loop take the
                // peer-gone path.
                if (network_events.lNetworkEvents & FD_CLOSE) != 0 {
                    crate::trace!("socket closed on FD_CLOSE; leaving the read loop's socket");
                    // SAFETY: as above.
                    unsafe { close_client_socket(&*context) };
                }
            }
            result if result == WSA_WAIT_EVENT_0 + 1 => {
                crate::trace!("thread terminate event");
                // SAFETY: as above.
                unsafe { queue::complete_current_request(context, STATUS_CANCELLED) };
                break;
            }
            result if result == WSA_WAIT_EVENT_0 + 2 => {
                // A read was parked; the next iteration dequeues it.
                crate::trace_at!(crate::TRACE_LEVEL_VERBOSE, "read queue event");
            }
            result if result == WSA_WAIT_EVENT_0 + 3 => {
                // Cancel event. The request has already been completed by the unmark branch
                // above when the framework cancelled it; this branch covers a cancel that
                // arrived while the thread was serving a request it owns.
                // SAFETY: as above.
                if unsafe { (*path).current() }.is_some() {
                    // SAFETY: as above.
                    unsafe { queue::complete_current_request(context, STATUS_CANCELLED) };
                }
            }
            result if result == WSA_WAIT_EVENT_0 + 4 => {
                // SAFETY: as above.
                unsafe { handle_interval_timer(context, path) };
            }
            result if result == WSA_WAIT_EVENT_0 + 5 => {
                // SAFETY: as above.
                unsafe { handle_total_timer(context, path) };
            }
            WSA_WAIT_FAILED => {
                // The wait itself is broken (an invalid handle, a broken object). Never spin
                // on it and never leave a read pending: fail this one and everything queued
                // behind it, then leave.
                crate::trace!(
                    "WSAWaitForMultipleEvents failed: {:#x}; failing the read path",
                    win32::last_error()
                );
                // SAFETY: as above.
                unsafe {
                    queue::complete_current_request(context, STATUS_CONNECTION_ABORTED);
                    queue::cancel_pending_reads(context, None, "wait failed");
                    (*context).set_transport_state(HTS_VSP_TRANSPORT_NONE);
                }
                wait_failed = true;
            }
            _ => {}
        }
    }

    // Leaving the loop: the peer is gone, the re-dial budget is spent, or the thread was told
    // to stop. Never leave a request owned by a thread that is exiting.
    // SAFETY: as above.
    unsafe {
        queue::complete_current_request(context, STATUS_CANCELLED);
        // In service mode the accept loop is waiting for exactly this: the connection it handed
        // us is finished, so it can reap it and accept the next peer (`network.cpp:1009`).
        signal_client_exited(&*context);
        (*path).leave();
    }
}

/// Tell the service accept loop that this connection's reader is leaving.
///
/// The C++ waits on the reader's **thread handle** as the third element of its event array
/// (`network.cpp:1009`), which Windows signals when the thread ends. A Rust `JoinHandle` cannot
/// be waited on, so the reader sets a manual-reset event instead; the accept loop clears it
/// before it starts the next reader, exactly as `resetThreadState` clears the other latches.
///
/// # Safety
/// `context` must be a live device context.
unsafe fn signal_client_exited(context: &DeviceContext) {
    let event = context.client_exited_event();
    if !event.is_null() {
        // SAFETY: created in `create_thread_primitives`, closed only in `evt_device_cleanup`.
        unsafe { win32::set_event(event) };
    }
}

/// The `WAIT_TIMEOUT` branch (`network.cpp:812`): count the wait and give up after
/// `WaitUnits`.
///
/// # Safety
/// `context` must be a live device context and `path` its read path.
unsafe fn handle_wait_timeout(context: *mut DeviceContext, path: *mut ReadPath) {
    // SAFETY: the caller's contract.
    let Some(handle) = (unsafe { (*path).current() }) else {
        return;
    };
    // SAFETY: the slot holds a live request carrying `REQUEST_CONTEXT`.
    let Some(request_context) = (unsafe { queue::request_context(handle as WDFREQUEST) }) else {
        return;
    };
    // SAFETY: as above; the thread is the only reader/writer of this counter.
    let waits = unsafe { (*request_context).wait_timeouts + 1 };
    // SAFETY: as above.
    unsafe { (*request_context).wait_timeouts = waits };
    if waits >= GLOBALS.wait_units() {
        let information = unsafe { (*request_context).information() };
        // SAFETY: as above.
        unsafe {
            (*context)
                .stats
                .wait_timeouts
                .fetch_add(1, Ordering::SeqCst)
        };
        let level = if information > 0 {
            crate::TRACE_LEVEL_INFO
        } else {
            crate::TRACE_LEVEL_VERBOSE
        };
        crate::trace_at!(
            level,
            "complete request STATUS_TIMEOUT n={waits} Info: {information}"
        );
        // SAFETY: as above.
        unsafe {
            queue::complete_current_with_information(
                context,
                handle as WDFREQUEST,
                STATUS_TIMEOUT,
                0,
            )
        };
    }
}

/// The interval-timer branch (`network.cpp:880`): the line went quiet after some bytes.
///
/// # Safety
/// As [`handle_wait_timeout`].
unsafe fn handle_interval_timer(context: *mut DeviceContext, path: *mut ReadPath) {
    // SAFETY: the caller's contract.
    let Some(handle) = (unsafe { (*path).current() }) else {
        return;
    };
    // SAFETY: as above.
    let Some(request_context) = (unsafe { queue::request_context(handle as WDFREQUEST) }) else {
        return;
    };
    // SAFETY: as above.
    let information = unsafe { (*request_context).information() };
    let bytes_from_last_read = unsafe { (*path).timing().bytes_from_last_read };
    // SAFETY: as above.
    unsafe {
        (*context)
            .stats
            .interval_timer_events
            .fetch_add(1, Ordering::SeqCst)
    };
    if information > 0 && bytes_from_last_read == 0 {
        // The interval timer does not start until at least one byte has been read.
        crate::trace_at!(
            crate::TRACE_LEVEL_INFO,
            "interval timer event. bytes read: {information}"
        );
        // SAFETY: as above.
        unsafe {
            queue::complete_current_with_information(
                context,
                handle as WDFREQUEST,
                STATUS_SUCCESS,
                information,
            )
        };
    }
}

/// The total-timer branch (`network.cpp:899`): the whole read ran out of time, and the bytes
/// received so far are the caller's.
///
/// # Safety
/// As [`handle_wait_timeout`].
unsafe fn handle_total_timer(context: *mut DeviceContext, path: *mut ReadPath) {
    // SAFETY: the caller's contract.
    let Some(handle) = (unsafe { (*path).current() }) else {
        return;
    };
    // SAFETY: as above.
    let Some(request_context) = (unsafe { queue::request_context(handle as WDFREQUEST) }) else {
        return;
    };
    // SAFETY: as above.
    let information = unsafe { (*request_context).information() };
    // SAFETY: as above.
    unsafe {
        (*context)
            .stats
            .total_timer_events
            .fetch_add(1, Ordering::SeqCst)
    };
    crate::trace_at!(crate::TRACE_LEVEL_INFO, "total timer event");
    // SAFETY: as above.
    unsafe {
        queue::complete_current_with_information(
            context,
            handle as WDFREQUEST,
            STATUS_CANCELLED,
            information,
        )
    };
}

/// `calculateReadTimers` (`network.cpp:482`), wired onto the two WDF timers.
///
/// The arithmetic is [`crate::network::timers`]'s (M4, unit-tested against the C++ branch
/// table); this function only stores the answer and stops both timers first, as the C++ does.
///
/// # Safety
/// `context` must be a live device context, `path` its read path and `request` the live
/// request the thread just dequeued.
unsafe fn calculate_timers(context: *mut DeviceContext, path: *mut ReadPath, request: WDFREQUEST) {
    // SAFETY: the caller's contract.
    let Some(request_context) = (unsafe { queue::request_context(request) }) else {
        return;
    };
    // SAFETY: as above.
    let length = unsafe { (*request_context).length };
    // SAFETY: as above; stopping a stopped timer is harmless and the C++ does the same.
    unsafe {
        if let Some(timer) = &(*context).interval_timer() {
            let _ = timer.stop(false);
        }
        if let Some(timer) = &(*context).total_timer() {
            let _ = timer.stop(false);
        }
    }

    // SAFETY: as above.
    let timeouts = unsafe { (*context).timeouts() };
    let calculated = calculate_read_timers(&timeouts, length);
    let mut timing = Timing {
        use_interval_timer: calculated.use_interval_timer,
        interval_ticks: relative_timeout(u64::from(calculated.interval_ms)),
        use_total_timer: calculated.use_total_timer,
        total_ticks: relative_timeout(calculated.total_ms),
        number_needed_for_read: length,
        bytes_from_last_read: 0,
        return_with_whats_present: calculated.return_with_whats_present,
        os2ssreturn: calculated.os2ssreturn,
        crunch_down_to_one: calculated.crunch_down_to_one,
    };
    if timing.use_interval_timer {
        timing.bytes_from_last_read = 0;
    }
    // SAFETY: as above.
    unsafe { (*path).set_timing(timing) };
}

/// `processRequest` (`network.cpp:591`): `recv` into the caller's buffer and complete when the
/// read's rules say so.
///
/// # Safety
/// `context` must be a live device context, `path` its read path, `socket` the connected
/// socket and `network_events` the events `WSAEnumNetworkEvents` just reported.
unsafe fn process_request(
    context: *mut DeviceContext,
    path: *mut ReadPath,
    socket: Socket,
    network_events: &mut WsaNetworkEvents,
) {
    // SAFETY: the caller's contract.
    let Some(handle) = (unsafe { (*path).current() }) else {
        return;
    };
    // SAFETY: as above.
    let Some(request_context) = (unsafe { queue::request_context(handle as WDFREQUEST) }) else {
        return;
    };
    // SAFETY: as above.
    let information = unsafe { (*request_context).information() };
    // SAFETY: as above.
    let buffer = unsafe { (*request_context).buffer_mut() };
    let filled = information.min(buffer.len());
    // SAFETY: the socket is connected and event-selected on the read event.
    match unsafe { win32::recv_into(socket, &mut buffer[filled..]) } {
        Ok(0) => {
            // The peer closed its side.
            crate::trace!("recv 0: peer closed the connection");
            // SAFETY: as above.
            unsafe {
                queue::complete_current_request(context, STATUS_CONNECTION_ABORTED);
                close_client_socket(&*context);
            }
        }
        Ok(received) => {
            crate::trace_at!(
                crate::TRACE_LEVEL_VERBOSE,
                "recv {received} bytes. Len: {} Info: {information}",
                buffer.len()
            );
            // SAFETY: as above.
            unsafe {
                (*context)
                    .stats
                    .sock_recv_data
                    .fetch_add(1, Ordering::SeqCst);
                (*context).stats.bytes_read.fetch_add(
                    i64::try_from(received).unwrap_or(i64::MAX),
                    Ordering::SeqCst,
                );
            }
            // SAFETY: as above; the thread owns the timing while it runs.
            let timing = unsafe {
                let timing = (*path).timing();
                let mut updated = timing;
                updated.number_needed_for_read = timing
                    .number_needed_for_read
                    .saturating_sub(received as u32);
                updated.bytes_from_last_read = received as u32;
                (*path).set_timing(updated);
                updated
            };
            let information = information + received;
            // SAFETY: as above.
            unsafe { (*request_context).information = information as u32 };

            if timing.return_with_whats_present
                || timing.number_needed_for_read == 0
                || (timing.os2ssreturn && information > 0)
            {
                crate::trace_at!(
                    crate::TRACE_LEVEL_VERBOSE,
                    "complete request {handle:#x} info {information}"
                );
                // SAFETY: as above.
                unsafe {
                    queue::complete_current_with_information(
                        context,
                        handle as WDFREQUEST,
                        STATUS_SUCCESS,
                        information,
                    )
                };
            }
        }
        Err(error) if error == WSAEWOULDBLOCK => {
            // No data for this request yet — expected for an event-selected socket.
            if (FD_READ & network_events.lNetworkEvents) != 0 {
                network_events.lNetworkEvents = 0;
            }
            // SAFETY: as above.
            unsafe {
                let timing = (*path).timing();
                let mut updated = timing;
                updated.bytes_from_last_read = 0;
                (*path).set_timing(updated);
            }
        }
        Err(error) => {
            crate::trace!("recv error: {error:#x} unexpected. Socket closed.");
            // SAFETY: as above.
            unsafe {
                queue::complete_current_request(context, STATUS_CONNECTION_ABORTED);
                close_client_socket(&*context);
            }
        }
    }
}

/// `ConnectClientSocket` (`network.cpp:191`): one dial attempt. Leaves the socket connected
/// and event-selected, or `INVALID_SOCKET`.
///
/// # Safety
/// `context` must be a live device context and no reader thread may be running.
unsafe fn connect_client_socket(context: &DeviceContext) -> bool {
    // SAFETY: the caller's contract.
    let path = context.read_path();
    if path.is_null() {
        return false;
    }
    // SAFETY: as above.
    let (address, port) = unsafe { ((*path).address().to_owned(), (*path).port()) };

    // SAFETY: as above.
    unsafe { close_client_socket(context) };

    // SAFETY: `WSAStartup` ran in `DriverEntry`.
    let socket = match unsafe { win32::socket_tcp() } {
        Ok(socket) => socket,
        Err(error) => {
            crate::trace!("WinSockCreate error: {error:#x}");
            return false;
        }
    };

    // SAFETY: as above.
    let addresses = match unsafe { win32::resolve_ipv4(&host_bytes(&address), port) } {
        Ok(list) => list,
        Err(error) => {
            crate::trace!("getaddrinfo error {error:#x}");
            // SAFETY: the socket was just created and is ours.
            unsafe { win32::close_socket(socket) };
            return false;
        }
    };
    if let Err(error) = unsafe { win32::connect_any(socket, &addresses) } {
        crate::trace!("connect error {error:#x}");
        // SAFETY: as above.
        unsafe { win32::close_socket(socket) };
        return false;
    }
    drop(addresses);

    // Clear any signal the previous socket left on the shared event before associating the new
    // one (F11): the read loop must not take a stale signal for an event on this connection.
    // SAFETY: the event is device lifetime.
    unsafe { win32::wsa_reset_event(context.client_socket_event()) };

    // SAFETY: a live socket and a live WSA event.
    if let Err(error) =
        unsafe { win32::wsa_event_select(socket, context.client_socket_event(), FD_READ) }
    {
        crate::trace!("WSAEventSelect error: {error:#x}");
        // SAFETY: as above.
        unsafe { win32::close_socket(socket) };
        return false;
    }

    // Sets TCP_NODELAY, as the C++ comment says this call does.
    // SAFETY: as above.
    if let Err(error) = unsafe { win32::set_tcp_nodelay(socket) } {
        crate::trace!("setsockopt NO_DELAY error: {error:#x}");
        // SAFETY: as above.
        unsafe { win32::close_socket(socket) };
        return false;
    }

    crate::trace_at!(crate::TRACE_LEVEL_INFO, "connected to port {port}");
    context.set_client_socket(socket);
    true
}

/// The `[i8; 256]` address field as the bytes `getaddrinfo` wants.
fn host_bytes(address: &[i8; 256]) -> [u8; 256] {
    let mut bytes = [0u8; 256];
    for (slot, value) in bytes.iter_mut().zip(address.iter()) {
        *slot = *value as u8;
    }
    bytes
}

/// `ReconnectClient` (`network.cpp:286`): the bounded back-off after a peer close.
///
/// While the series runs `TransportState` is `CLIENT_DOWN`, which makes `EvtIoRead` fail
/// immediately — a read is never left pending on a port that cannot serve it.
///
/// # Safety
/// `context` must be a live device context and `path` its read path; called from the reader
/// thread only.
unsafe fn reconnect(context: *mut DeviceContext, path: *mut ReadPath) -> bool {
    // SAFETY: the caller's contract.
    unsafe { (*context).set_transport_state(HTS_VSP_TRANSPORT_CLIENT_DOWN) };

    let mut delay = RECONNECT_FIRST_DELAY_MS;
    let mut attempt = 1;
    while attempt <= RECONNECT_MAX_ATTEMPTS {
        // SAFETY: as above.
        if unsafe { (*path).terminate.load(Ordering::SeqCst) } {
            return false;
        }
        // SAFETY: as above; `&*context` is only read.
        if unsafe { connect_client_socket(&*context) } {
            // SAFETY: as above.
            unsafe {
                (*context).stats.reconnects.fetch_add(1, Ordering::SeqCst);
                (*context).set_transport_state(HTS_VSP_TRANSPORT_CLIENT_UP);
            }
            return true;
        }
        if attempt == RECONNECT_MAX_ATTEMPTS {
            break;
        }
        // Interruptible back-off: the thread event is the terminate signal.
        // SAFETY: the event is device lifetime.
        let event = unsafe { (*context).thread_event() };
        // SAFETY: a live event handle; the wait is a one-element array.
        let result = unsafe { win32::wsa_wait_for_events(&[event], delay) };
        if result != WSA_WAIT_TIMEOUT {
            return false;
        }
        delay = (delay * 2).min(RECONNECT_MAX_DELAY_MS);
        attempt += 1;
    }

    // SAFETY: as above.
    unsafe {
        (*context)
            .stats
            .reconnect_give_ups
            .fetch_add(1, Ordering::SeqCst);
        (*context).set_transport_state(HTS_VSP_TRANSPORT_NONE);
    }
    crate::trace!(
        "gave up after {RECONNECT_MAX_ATTEMPTS} re-connect attempt(s); reads fail fast with STATUS_DEVICE_NOT_CONNECTED until the application re-configures"
    );
    false
}

/// `WinSockSend` (`network.cpp:458`): hand the bytes to the socket, ignoring failures.
///
/// Completes the whole `length` whatever happens, as the C++ does — a write to a port with no
/// peer is swallowed, not failed.
///
/// # Safety
/// `context` must be a live device context and no reader thread may free the socket under the
/// call (it only does so from the reader thread or from `stop`, which is serialised with the
/// queue callbacks by the device synchronization scope).
pub unsafe fn send(context: &DeviceContext, bytes: &[u8]) -> i32 {
    let socket = context.client_socket();
    if socket == INVALID_SOCKET {
        return NO_ERROR;
    }
    let mut sent = 0;
    while sent < bytes.len() {
        // SAFETY: a live socket and the remaining slice of a live buffer.
        match unsafe { win32::send_some(socket, &bytes[sent..]) } {
            Ok(0) => {
                crate::trace!("send returned zero!");
                break;
            }
            Ok(count) => {
                sent += count;
                context
                    .stats
                    .bytes_written
                    .fetch_add(i64::try_from(count).unwrap_or(i64::MAX), Ordering::SeqCst);
            }
            Err(error) => {
                crate::trace!("send error {error:#x}");
                break;
            }
        }
    }
    NO_ERROR
}

/// Close and forget the client socket (`cleanupSocket`, `network.cpp:1063`).
///
/// # Safety
/// `context` must be a live device context.
pub(crate) unsafe fn close_client_socket(context: &DeviceContext) {
    let socket = context.client_socket();
    if socket == INVALID_SOCKET {
        return;
    }
    context.set_client_socket(INVALID_SOCKET);
    // SAFETY: the socket was live and this is the only place that closes it.
    unsafe {
        win32::wsa_event_select(socket, context.client_socket_event(), 0).ok();
        win32::close_socket(socket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_read_path_holds_no_request_and_is_not_terminating() {
        let path = ReadPath::new();
        assert!(path.current().is_none());
        assert!(!path.terminate.load(Ordering::SeqCst));
        assert_eq!(path.thread_active(), 0);
        assert_eq!(path.port(), 0);
        assert_eq!(path.address(), &[0; 256]);
    }

    #[test]
    fn taking_the_current_request_empties_the_slot_exactly_once() {
        let path = ReadPath::new();
        path.set_current(0x1000 as WDFREQUEST);
        assert_eq!(path.current(), Some(0x1000));
        assert_eq!(path.take_current(), Some(0x1000));
        assert_eq!(path.take_current(), None);
    }

    #[test]
    fn a_completion_that_has_been_overtaken_does_not_take_the_slot() {
        let path = ReadPath::new();
        path.set_current(0x1000 as WDFREQUEST);
        // A different request cannot take it, so it cannot complete it either.
        assert_eq!(path.take_current_if(0x2000 as WDFREQUEST), None);
        assert_eq!(path.current(), Some(0x1000));
        assert_eq!(path.take_current_if(0x1000 as WDFREQUEST), Some(0x1000));
        assert_eq!(path.current(), None);
    }

    #[test]
    fn the_dial_target_keeps_the_abi_address_and_port() {
        let mut config = HTS_VSP_CONFIG {
            closeConnections: false,
            clientMode: true,
            port: 19_000,
            address: [0; 256],
        };
        config.address[0] = b'1' as i8;
        config.address[1] = b'0' as i8;
        let mut path = ReadPath::new();
        path.set_config(&config);
        assert_eq!(path.port(), 19_000);
        assert_eq!(&host_bytes(path.address())[..3], b"10\0");
    }

    #[test]
    fn the_reconnect_budget_and_backoff_are_the_cpp_values() {
        assert_eq!(RECONNECT_MAX_ATTEMPTS, 10);
        assert_eq!(RECONNECT_FIRST_DELAY_MS, 200);
        assert_eq!(RECONNECT_MAX_DELAY_MS, 2000);
        assert_eq!(WAIT_POLL_MS, 500);
        assert_eq!(crate::network::shutdown::THREAD_STOP_TIMEOUT_MS, 5000);
    }
}
