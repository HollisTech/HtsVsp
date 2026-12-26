//! The transport shutdown protocol — `CleanupNetwork`/`CloseNetwork` (`ComPort/network.cpp:354-453`)
//! plus the two fixes that make an uninstall bounded: **#9**, no `TerminateThread`, and **#1**,
//! `WSACleanup` from the driver cleanup callback (that half lives in [`crate::driver`], because
//! Winsock is process scope, not transport scope).
//!
//! ## Why this is a state machine and not a function body
//!
//! The M6 DoD asks for the shutdown state machine to be covered by `cargo test` **with the
//! socket layer mocked**. A driver cannot open a socket inside `cargo test` — there is no
//! `WUDFHost` and no device — so the protocol is written as
//!
//! 1. [`State`] — what the device looks like when a teardown starts (transport, live sockets,
//!    which threads are running);
//! 2. [`plan`] — the ordered [`Step`]s that state calls for, a pure function of `State`;
//! 3. [`run`] — executes the plan through a [`ShutdownLayer`], the trait that carries every side
//!    effect (event wakes, socket calls, timer stops, bounded joins).
//!
//! [`stop`] builds the state from a live context and runs the plan through [`DeviceLayer`], so
//! the unit tests exercise the same ordering, the same 5-second bound and the same "a thread
//! that will not stop is detached, never killed" rule the driver runs.
//!
//! ## The order, and why
//!
//! The PLAN's M6 wording is *stop flag → wake all events → join with timeout → stop timers →
//! `WSACleanup`*. Waking **every** event matters and is where the C++ was fragile: a thread
//! parked on the read-queue event, the cancel event or a timer event does not see
//! `ThreadEvent` alone. The sockets are shut down **before** the joins, with `shutdown(SD_BOTH)`
//! first: that is what makes the join bounded instead of a 5-second wait followed by the
//! `TerminateThread` the C++ needed (`network.cpp:376`). `WSACleanup` stays in the driver
//! cleanup callback, as fix #1 asks, and prints a trace line so the DUT run can prove it ran
//! (today it never does — the C++ never passes `EvtCleanupCallback` to `WdfDriverCreate`).

use core::ptr;

use htsvsp_abi::{
    HTS_VSP_TRANSPORT_CLIENT_DOWN, HTS_VSP_TRANSPORT_CLIENT_UP, HTS_VSP_TRANSPORT_NONE,
    HTS_VSP_TRANSPORT_SERVICE,
};
use htsvsp_wdf::nt::STATUS_CANCELLED;
use htsvsp_wdf::win32::{self, INVALID_SOCKET, Socket};
use wdk_sys::HANDLE;

use crate::device::DeviceContext;
use crate::network::client::ReadPath;
use crate::queue;

/// The bound on each thread join at teardown — the C++'s `WaitForSingleObject(…, 5000)`
/// (`network.cpp:365`), and the spike measured the join itself at ~15 ms once the socket is shut
/// down. The bound exists so a wedged thread cannot hang an uninstall.
pub const THREAD_STOP_TIMEOUT_MS: u64 = 5000;

/// Which transport the device is running (`HTS_VSP_TRANSPORT_*`, `deviceContext->TransportState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// No transport: `CONFIGURE{closeConnections}` left it this way, or one never started.
    None,
    /// A dialled connection plus its reader thread (M5).
    Client,
    /// A listening socket plus the accept loop (M6).
    Service,
}

impl Transport {
    /// Classify a raw `TransportState`. `CLIENT_DOWN` — the re-dial window — is still client
    /// mode: it has a socket (or is about to) and a reader thread.
    #[must_use]
    pub fn of(state: u32) -> Self {
        match state {
            HTS_VSP_TRANSPORT_CLIENT_UP | HTS_VSP_TRANSPORT_CLIENT_DOWN => Self::Client,
            HTS_VSP_TRANSPORT_SERVICE => Self::Service,
            _ => Self::None,
        }
    }
}

/// One step of the protocol, in the order [`plan`] emits them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// `TerminateThread = true` (`network.cpp:362`) — the flag the loops test, not a kill.
    RaiseStopFlag,
    /// Signal the manual-reset terminate latch.
    WakeTerminateEvent,
    /// Wake whatever is parked on the read manual queue's ready notification.
    WakeReadQueueEvent,
    /// Wake the cancel event.
    WakeCancelEvent,
    /// Wake both timer events: a read with timers set waits on those, not on the socket.
    WakeTimerEvents,
    /// `WSAEventSelect(socket, event, 0)` — detach before closing.
    DetachClientSocketEvent,
    /// `shutdown(SD_BOTH)`: unblocks a `recv` in progress on this thread.
    ShutdownClientSocket,
    /// `closesocket` + re-arm the event for the next connection.
    CloseClientSocket,
    /// The same three for the listener.
    DetachServiceSocketEvent,
    /// Close the listening socket.
    CloseServiceSocket,
    /// Join the per-connection reader the accept loop started (service mode only).
    JoinConnectionThread,
    /// Join the transport thread: the reader in client mode, the accept loop in service mode.
    JoinTransportThread,
    /// `WdfTimerStop` on both timers, after the threads that arm them are gone.
    StopTimers,
    /// `CompleteCurrentRequest` + `QueueCancelPendingReads` (F9): nothing may stay pending on a
    /// transport that no longer exists.
    FailPendingRequests,
    /// `TransportState = HTS_VSP_TRANSPORT_NONE`.
    ArmTransportNone,
}

/// What a teardown starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub transport: Transport,
    pub client_socket: Socket,
    pub service_socket: Socket,
    /// A per-connection reader is running (service mode).
    pub connection_thread_running: bool,
    /// The transport thread is running (the reader in client mode, the accept loop in service
    /// mode).
    pub transport_thread_running: bool,
}

impl State {
    /// Read the state off a live context. Every field is an atomic or a slot flag, so this can
    /// run while the connection threads are still going.
    ///
    /// # Safety
    /// `device` must be a live device context.
    #[must_use]
    pub unsafe fn of(device: &DeviceContext) -> Self {
        // SAFETY: the caller's contract; the slots are heap boxes owned by the context.
        let (transport_thread_running, connection_thread_running) = unsafe {
            (
                device.transport_thread_running(),
                device.connection_thread_running(),
            )
        };
        Self {
            transport: Transport::of(device.transport_state()),
            client_socket: device.client_socket(),
            service_socket: device.service_socket(),
            connection_thread_running,
            transport_thread_running,
        }
    }
}

/// The ordered steps a teardown of `state` performs.
///
/// Pure: no side effects, no device access. That is what the unit tests pin.
#[must_use]
pub fn plan(state: &State) -> Vec<Step> {
    let mut steps = vec![
        Step::RaiseStopFlag,
        Step::WakeTerminateEvent,
        Step::WakeReadQueueEvent,
        Step::WakeCancelEvent,
        Step::WakeTimerEvents,
    ];

    if state.client_socket != INVALID_SOCKET {
        steps.push(Step::DetachClientSocketEvent);
        steps.push(Step::ShutdownClientSocket);
        steps.push(Step::CloseClientSocket);
    }
    if state.service_socket != INVALID_SOCKET {
        steps.push(Step::DetachServiceSocketEvent);
        steps.push(Step::CloseServiceSocket);
    }
    // The connection reader first: the accept loop's own wait can be woken by its event, but the
    // reader may be the thread holding the request the accept loop is about to reap.
    if state.connection_thread_running {
        steps.push(Step::JoinConnectionThread);
    }
    if state.transport_thread_running {
        steps.push(Step::JoinTransportThread);
    }

    steps.push(Step::StopTimers);
    steps.push(Step::FailPendingRequests);
    steps.push(Step::ArmTransportNone);
    steps
}

/// What an event wake addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Terminate,
    ReadQueue,
    Cancel,
    Timers,
}

/// Which thread a join addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadKind {
    /// `deviceContext->ClientThreadHandle` — the reader the accept loop started.
    Connection,
    /// `deviceContext->ThreadHandle` — the client reader, or the accept loop.
    Transport,
}

/// How a bounded join ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinOutcome {
    /// The thread finished inside the bound and was joined.
    Joined,
    /// It did not. It is **detached**, never killed (fix #9); the teardown continues.
    TimedOut,
}

/// Every side effect the protocol needs. One trait, because the same object has to be both the
/// socket layer and the thread layer when the plan runs against a live device.
pub trait ShutdownLayer {
    fn raise_stop_flag(&mut self);
    fn wake(&mut self, what: Wake);
    fn detach_socket_event(&mut self, socket: Socket);
    fn shutdown_socket(&mut self, socket: Socket);
    fn close_socket(&mut self, socket: Socket);
    fn join(&mut self, kind: ThreadKind, timeout_ms: u64) -> JoinOutcome;
    fn stop_timers(&mut self);
    fn fail_pending_requests(&mut self);
    fn arm_transport_none(&mut self);
}

/// What the protocol observed while it ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The first join that hit the bound. `None` means every thread stopped in time.
    pub timed_out: Option<ThreadKind>,
    /// The steps that actually ran, in order.
    pub steps: usize,
}

/// Run `plan(state)` through `layer`.
pub fn run(state: &State, layer: &mut dyn ShutdownLayer) -> Report {
    let steps = plan(state);
    let mut report = Report::default();
    for step in steps {
        match step {
            Step::RaiseStopFlag => layer.raise_stop_flag(),
            Step::WakeTerminateEvent => layer.wake(Wake::Terminate),
            Step::WakeReadQueueEvent => layer.wake(Wake::ReadQueue),
            Step::WakeCancelEvent => layer.wake(Wake::Cancel),
            Step::WakeTimerEvents => layer.wake(Wake::Timers),
            Step::DetachClientSocketEvent | Step::DetachServiceSocketEvent => {
                let socket = if step == Step::DetachClientSocketEvent {
                    state.client_socket
                } else {
                    state.service_socket
                };
                layer.detach_socket_event(socket);
            }
            Step::ShutdownClientSocket => layer.shutdown_socket(state.client_socket),
            Step::CloseClientSocket => layer.close_socket(state.client_socket),
            Step::CloseServiceSocket => layer.close_socket(state.service_socket),
            Step::JoinConnectionThread => {
                let outcome = layer.join(ThreadKind::Connection, THREAD_STOP_TIMEOUT_MS);
                note_join(&mut report, outcome, ThreadKind::Connection);
            }
            Step::JoinTransportThread => {
                let outcome = layer.join(ThreadKind::Transport, THREAD_STOP_TIMEOUT_MS);
                note_join(&mut report, outcome, ThreadKind::Transport);
            }
            Step::StopTimers => layer.stop_timers(),
            Step::FailPendingRequests => layer.fail_pending_requests(),
            Step::ArmTransportNone => layer.arm_transport_none(),
        }
        report.steps += 1;
    }
    report
}

fn note_join(report: &mut Report, outcome: JoinOutcome, kind: ThreadKind) {
    if outcome == JoinOutcome::TimedOut && report.timed_out.is_none() {
        report.timed_out = Some(kind);
    }
}

/// The live implementation: every method reaches into the device context through one raw
/// pointer, because [`run`] hands out a single `&mut dyn ShutdownLayer` and the context has to
/// stay behind it.
struct DeviceLayer {
    context: *mut DeviceContext,
}

impl DeviceLayer {
    /// # Safety
    /// `context` must be a live device context for the whole `run`.
    #[must_use]
    fn new(context: *mut DeviceContext) -> Self {
        Self { context }
    }
}

impl ShutdownLayer for DeviceLayer {
    fn raise_stop_flag(&mut self) {
        // SAFETY: the caller of `stop` guaranteed a live context.
        unsafe {
            let path = (*self.context).read_path();
            if !path.is_null() {
                (*path).request_terminate();
            }
        }
    }

    fn wake(&mut self, what: Wake) {
        // SAFETY: every handle is device lifetime (F11) and non-null once `EvtDeviceAdd` built
        // the primitives.
        unsafe {
            let context = &*self.context;
            let events: [HANDLE; 2] = match what {
                Wake::Terminate => [context.thread_event(), ptr::null_mut()],
                Wake::ReadQueue => [context.read_queue_event(), ptr::null_mut()],
                Wake::Cancel => [context.cancel_event(), ptr::null_mut()],
                Wake::Timers => [context.interval_timer_event(), context.total_timer_event()],
            };
            for event in events {
                if !event.is_null() {
                    win32::set_event(event);
                }
            }
        }
    }

    fn detach_socket_event(&mut self, socket: Socket) {
        if socket == INVALID_SOCKET {
            return;
        }
        // SAFETY: a live socket, and the event belongs to this device.
        unsafe {
            let event = (*self.context).client_socket_event();
            win32::wsa_event_select(socket, event, 0).ok();
        }
    }

    fn shutdown_socket(&mut self, socket: Socket) {
        // SAFETY: `shutdown` on a socket the caller owns; a broken socket answers an error the
        // C++ also ignores (`network.cpp:458-470`).
        unsafe { win32::shutdown_both(socket) }
    }

    fn close_socket(&mut self, socket: Socket) {
        if socket == INVALID_SOCKET {
            return;
        }
        // SAFETY: the socket is ours and this is the only close.
        unsafe {
            let context = &*self.context;
            if socket == context.client_socket() {
                context.set_client_socket(INVALID_SOCKET);
                win32::close_socket(socket);
                // Drop any signal the dead connection left behind, so the next one is not read
                // as an event on the new socket (F11).
                let event = context.client_socket_event();
                if !event.is_null() {
                    win32::wsa_reset_event(event);
                }
            } else if socket == context.service_socket() {
                context.set_service_socket(INVALID_SOCKET);
                win32::close_socket(socket);
                let event = context.service_socket_event();
                if !event.is_null() {
                    win32::wsa_reset_event(event);
                }
            }
        }
    }

    fn join(&mut self, kind: ThreadKind, timeout_ms: u64) -> JoinOutcome {
        // SAFETY: the context is live and the slots are its heap boxes.
        unsafe {
            let context = &mut *self.context;
            let slot = match kind {
                ThreadKind::Connection => context.reader_slot_mut(),
                ThreadKind::Transport => context.thread_slot_mut(),
            };
            slot.join_bounded(timeout_ms)
        }
    }

    fn stop_timers(&mut self) {
        // SAFETY: the timers are device lifetime; stopping a stopped timer is harmless.
        unsafe {
            let context = &*self.context;
            if let Some(timer) = context.interval_timer() {
                let _ = timer.stop(false);
            }
            if let Some(timer) = context.total_timer() {
                let _ = timer.stop(false);
            }
        }
    }

    fn fail_pending_requests(&mut self) {
        // SAFETY: F9 — a transport that is gone may not leave a request pending, including one
        // a detached thread still holds (the atomic exchange makes exactly one completion).
        unsafe {
            queue::complete_current_request(self.context, STATUS_CANCELLED);
            queue::cancel_pending_reads(self.context, None, "network teardown");
        }
    }

    fn arm_transport_none(&mut self) {
        // SAFETY: the context is live.
        unsafe { (*self.context).set_transport_state(HTS_VSP_TRANSPORT_NONE) }
    }
}

/// `CleanupNetwork`/`CloseNetwork` for whichever transport is running (`network.cpp:354-453`).
///
/// No `TerminateThread` (fix #9): the stop flag and the event wakes tell the loops to leave, the
/// sockets are shut down so a `recv` returns, and each join is bounded — a thread that will not
/// stop is detached and the trace says so, because an uninstall may not hang on it.
///
/// # Safety
/// `device` must be a live device context, and the caller must not use any transport handle
/// after it returns (the device cleanup callback closes the events next).
pub unsafe fn stop(device: &mut DeviceContext) {
    // SAFETY: the caller's contract.
    let state = unsafe { State::of(device) };
    let mut layer = DeviceLayer::new(device as *mut DeviceContext);
    let report = run(&state, &mut layer);

    if let Some(kind) = report.timed_out {
        let which = match kind {
            ThreadKind::Connection => "connection reader",
            ThreadKind::Transport => "transport thread",
        };
        crate::trace!(
            "shutdown: the {which} did not stop in {THREAD_STOP_TIMEOUT_MS}ms; detached (never killed)"
        );
    } else {
        crate::trace!(
            "shutdown: transport {:?} stopped in {} step(s), every thread joined",
            state.transport,
            report.steps
        );
    }
}

/// Clear what a previous teardown leaves set, before a thread is created.
///
/// `stop` sets the terminate flag and signals the manual-reset events, and neither is cleared by
/// the teardown itself (the C++ records the same trap as F8, `network.cpp:88-94`). Clearing only
/// the flag — the first M5 DUT run's mistake — leaves the next thread taking the terminate
/// branch on its first wait: `readDequeue=0` while reads keep queueing.
///
/// # Safety
/// `device` must be a live device context and `path` its read path; no transport thread may be
/// running.
pub unsafe fn reset_signals(device: &DeviceContext, path: *mut ReadPath) {
    // SAFETY: the caller's contract; the read path is device lifetime.
    unsafe {
        if !path.is_null() {
            (*path).clear_terminate();
        }
        for event in [
            device.thread_event(),
            device.client_exited_event(),
            device.read_queue_event(),
            device.cancel_event(),
        ] {
            if !event.is_null() {
                win32::reset_event(event);
            }
        }
        for event in [device.client_socket_event(), device.service_socket_event()] {
            if !event.is_null() {
                win32::wsa_reset_event(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mock socket layer: records every call, in order, and answers joins with what the test
    /// told it to.
    #[derive(Default)]
    struct MockLayer {
        calls: Vec<String>,
        join_outcome: Option<JoinOutcome>,
    }

    impl MockLayer {
        fn record(&mut self, what: impl Into<String>) {
            self.calls.push(what.into());
        }
    }

    impl ShutdownLayer for MockLayer {
        fn raise_stop_flag(&mut self) {
            self.record("stop_flag");
        }

        fn wake(&mut self, what: Wake) {
            self.record(format!("wake:{what:?}"));
        }

        fn detach_socket_event(&mut self, socket: Socket) {
            self.record(format!("detach:{socket:#x}"));
        }

        fn shutdown_socket(&mut self, socket: Socket) {
            self.record(format!("shutdown:{socket:#x}"));
        }

        fn close_socket(&mut self, socket: Socket) {
            self.record(format!("close:{socket:#x}"));
        }

        fn join(&mut self, kind: ThreadKind, timeout_ms: u64) -> JoinOutcome {
            self.record(format!("join:{kind:?}:{timeout_ms}"));
            self.join_outcome.unwrap_or(JoinOutcome::Joined)
        }

        fn stop_timers(&mut self) {
            self.record("stop_timers");
        }

        fn fail_pending_requests(&mut self) {
            self.record("fail_pending");
        }

        fn arm_transport_none(&mut self) {
            self.record("none");
        }
    }

    fn state(transport: Transport, client: Socket, service: Socket) -> State {
        State {
            transport,
            client_socket: client,
            service_socket: service,
            connection_thread_running: transport == Transport::Service,
            transport_thread_running: transport != Transport::None,
        }
    }

    #[test]
    fn a_client_teardown_wakes_every_event_before_it_joins_and_never_kills() {
        let mut layer = MockLayer::default();
        let report = run(&state(Transport::Client, 0x100, INVALID_SOCKET), &mut layer);

        assert_eq!(
            layer.calls,
            vec![
                "stop_flag",
                "wake:Terminate",
                "wake:ReadQueue",
                "wake:Cancel",
                "wake:Timers",
                "detach:0x100",
                "shutdown:0x100",
                "close:0x100",
                "join:Transport:5000",
                "stop_timers",
                "fail_pending",
                "none",
            ]
        );
        // Every wake precedes the join: a thread parked on the read-queue or a timer event does
        // not see the terminate latch alone, which is the trap the C++ records as F8/F11.
        let join = layer
            .calls
            .iter()
            .position(|call| call.starts_with("join:"))
            .expect("a join");
        for wake in [
            "wake:Terminate",
            "wake:ReadQueue",
            "wake:Cancel",
            "wake:Timers",
        ] {
            let at = layer
                .calls
                .iter()
                .position(|call| call == wake)
                .expect("wake");
            assert!(at < join, "{wake} must precede the join");
        }
        assert_eq!(report.timed_out, None);
        assert_eq!(report.steps, layer.calls.len());
    }

    #[test]
    fn a_service_teardown_joins_the_connection_reader_before_the_accept_loop() {
        let mut layer = MockLayer::default();
        run(&state(Transport::Service, 0x200, 0x300), &mut layer);

        let connection = layer
            .calls
            .iter()
            .position(|call| call == "join:Connection:5000")
            .expect("the connection join");
        let transport = layer
            .calls
            .iter()
            .position(|call| call == "join:Transport:5000")
            .expect("the accept-loop join");
        assert!(connection < transport);
        // The listener is closed before either join, so a pending accept cannot arrive after the
        // loop was told to stop.
        let close = layer
            .calls
            .iter()
            .position(|call| call == "close:0x300")
            .expect("the listener close");
        assert!(close < connection);
        // Both sockets are closed, and the client one is shut down first.
        assert!(layer.calls.contains(&"shutdown:0x200".to_string()));
        assert!(layer.calls.contains(&"detach:0x300".to_string()));
    }

    #[test]
    fn an_idle_device_plans_no_socket_or_thread_work() {
        let plan = plan(&state(Transport::None, INVALID_SOCKET, INVALID_SOCKET));
        assert!(!plan.contains(&Step::JoinTransportThread));
        assert!(!plan.contains(&Step::ShutdownClientSocket));
        assert!(!plan.contains(&Step::CloseServiceSocket));
        // F9 still runs: a request parked on a transport that never existed must not survive a
        // CONFIGURE{closeConnections}.
        assert!(plan.contains(&Step::FailPendingRequests));
        assert_eq!(*plan.last().expect("a last step"), Step::ArmTransportNone);
    }

    #[test]
    fn a_thread_that_misses_the_bound_is_reported_detached_not_killed() {
        let mut layer = MockLayer {
            join_outcome: Some(JoinOutcome::TimedOut),
            ..MockLayer::default()
        };
        let report = run(&state(Transport::Service, 0x200, 0x300), &mut layer);
        assert_eq!(report.timed_out, Some(ThreadKind::Connection));
        // The plan still reached its end: an uninstall does not stop at a stuck thread, and the
        // only step vocabulary is the list above — there is no TerminateThread step to reach.
        assert_eq!(layer.calls.last().map(String::as_str), Some("none"));
        assert!(
            !layer
                .calls
                .iter()
                .any(|call| call.contains("terminate_thread"))
        );
    }

    #[test]
    fn the_join_bound_is_the_cpp_five_seconds() {
        assert_eq!(THREAD_STOP_TIMEOUT_MS, 5000);
    }

    #[test]
    fn a_client_down_transport_is_still_client_mode() {
        assert_eq!(
            Transport::of(HTS_VSP_TRANSPORT_CLIENT_UP),
            Transport::Client
        );
        assert_eq!(
            Transport::of(HTS_VSP_TRANSPORT_CLIENT_DOWN),
            Transport::Client
        );
        assert_eq!(Transport::of(HTS_VSP_TRANSPORT_SERVICE), Transport::Service);
        assert_eq!(Transport::of(HTS_VSP_TRANSPORT_NONE), Transport::None);
    }
}
