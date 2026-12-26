//! Server mode — `ConfigureService` and `ServiceThread` (`ComPort/network.cpp:949-1054`,
//! `1129-1236`): one listener, one client at a time, and the hand-off to the same reader thread
//! the client path uses.
//!
//! ## What service mode is
//!
//! `IOCTL_HTSVSP_CONFIGURE` without `clientMode` binds `INADDR_ANY:port`, listens with a backlog
//! of [`LISTEN_BACKLOG`] and returns. From then on the port is a listening TCP server: whatever a
//! peer sends appears on the read side, whatever the application writes goes to that peer.
//!
//! ## One client at a time, without the C++'s spin
//!
//! The C++ keeps a three-handle event array — the accept event, the terminate event, and the
//! **client thread handle** — and on the accept branch it does nothing at all when a client is
//! already connected (`network.cpp:974-1011`). The accept event is still signalled in that case
//! (the second peer's SYN set it), so the loop returns from `WSAWaitForMultipleEvents`
//! immediately and spins until the first peer goes away. That is a real idle-CPU bug, and §7.4
//! is the gate that would catch it.
//!
//! The port keeps the C++'s *rule* — exactly one connection is served, a second one waits in the
//! backlog — and changes the *wait*: while a connection is up the loop waits on the terminate
//! event and the client-exited event only, so it blocks instead of spinning. Behaviour a peer can
//! observe is identical; this is recorded as an M6 deviation in `PLAN.md`.
//!
//! The third C++ handle is a thread handle, which Rust has no waitable equivalent of, so the
//! reader sets a manual-reset `client_exited_event` when it leaves (`client::signal_client_exited`)
//! and the accept loop clears it before it starts the next reader.

use htsvsp_abi::{HTS_VSP_CONFIG, HTS_VSP_TRANSPORT_NONE, HTS_VSP_TRANSPORT_SERVICE};
use htsvsp_wdf::nt::{STATUS_SUCCESS, STATUS_UNSUCCESSFUL};
use htsvsp_wdf::win32::{
    self, FD_ACCEPT, FD_READ, INFINITE_TIMEOUT, INVALID_SOCKET, WSA_WAIT_EVENT_0, WSA_WAIT_FAILED,
};
use wdk_sys::{HANDLE, NTSTATUS, WDFDEVICE};

use crate::device::{DEVICE_CONTEXT, DeviceContext};
use crate::network::client::{self, ReaderSlot};
use crate::network::shutdown::{self, JoinOutcome, THREAD_STOP_TIMEOUT_MS};

/// `listen(…, 2)` (`network.cpp:1180`) — the C++'s backlog, and the size of the "second peer
/// waits" queue.
pub const LISTEN_BACKLOG: i32 = 2;

/// The two events the accept loop waits on, in index order.
///
/// When a connection is up the loop waits for it to end; otherwise it waits for a peer. The
/// terminate event is always the last slot, so `WSA_WAIT_EVENT_0 + 1` means "stop" in both
/// shapes — the C++'s layout, with the reader's thread handle replaced by the exit latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitShape {
    /// `[ServiceSocketEvent, ThreadEvent]` — nothing is connected, so a peer may be accepted.
    Accepting,
    /// `[ClientExitedEvent, ThreadEvent]` — one client is being served; wait for it to finish.
    Serving,
}

impl WaitShape {
    /// Which shape a given connection state calls for.
    #[must_use]
    pub fn of(client_connected: bool) -> Self {
        if client_connected {
            Self::Serving
        } else {
            Self::Accepting
        }
    }

    /// The index of the terminate event in this shape.
    #[must_use]
    pub fn terminate_index(self) -> u32 {
        1
    }
}

/// May the loop call `accept`? The C++'s one-client-at-a-time rule (`network.cpp:974`).
#[must_use]
pub fn accepts_new_connection(client_connected: bool) -> bool {
    !client_connected
}

/// `ConfigureService` (`network.cpp:1132`): tear the old transport down, bind, listen, start the
/// accept loop.
///
/// # Safety
/// `device` must be the live device context and no transport thread may be running for it
/// (`shutdown::stop` is called first, and it joins whatever was).
pub unsafe fn configure(device: &mut DeviceContext, config: &HTS_VSP_CONFIG) -> NTSTATUS {
    // `CleanupNetwork` first: a re-configure starts from an empty transport (F9).
    // SAFETY: the caller's contract.
    unsafe { shutdown::stop(device) };

    // The port number is the listen port; `Config` is also what the service trace prints.
    // SAFETY: the read path is device lifetime and no thread is running.
    let path = device.read_path();
    if path.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    // SAFETY: as above.
    unsafe { (*path).set_config(config) };
    device.set_transport_state(HTS_VSP_TRANSPORT_NONE);

    // F11: the accept loop waits on the same primitives the reader does and must never be handed
    // a null handle. They are device lifetime; this is a guard, not a repair.
    // SAFETY: the context is live and no thread runs.
    if !unsafe { device.thread_primitives_ready() } {
        crate::trace!("service configure: thread primitives unavailable");
        return STATUS_UNSUCCESSFUL;
    }

    let port = config.port;
    // `ConfigureService` used to skip this call entirely, so `bind` always failed and service
    // mode could not be exercised at all (`network.cpp:1155-1166`).
    // SAFETY: `WSAStartup` ran in `DriverEntry`.
    let listener = match unsafe { win32::socket_tcp() } {
        Ok(socket) => socket,
        Err(error) => {
            crate::trace!("WinSockCreate(service) error: {error:#x}");
            return STATUS_UNSUCCESSFUL;
        }
    };
    device.set_service_socket(listener);

    // SAFETY: a live socket, a well-formed `sockaddr_in`, and a port the caller supplied.
    let bound = unsafe { win32::bind_any(listener, port) };
    if let Err(error) = bound {
        crate::trace!("service configure: bind port {port} failed {error:#x}");
        // SAFETY: as above.
        unsafe { close_listener(device) };
        return STATUS_UNSUCCESSFUL;
    }
    // SAFETY: as above.
    if let Err(error) = unsafe { win32::listen_socket(listener, LISTEN_BACKLOG) } {
        crate::trace!("service configure: listen failed {error:#x}");
        // SAFETY: as above.
        unsafe { close_listener(device) };
        return STATUS_UNSUCCESSFUL;
    }
    // SAFETY: as above; the accept event is device lifetime.
    if let Err(error) =
        unsafe { win32::wsa_event_select(listener, device.service_socket_event(), FD_ACCEPT) }
    {
        crate::trace!("service configure: WSAEventSelect(FD_ACCEPT) failed {error:#x}");
        // SAFETY: as above.
        unsafe { close_listener(device) };
        return STATUS_UNSUCCESSFUL;
    }

    // `resetThreadState`: clear every latch a previous teardown left signalled, so the accept
    // loop's first wait means something (F8).
    // SAFETY: no transport thread is running.
    unsafe { shutdown::reset_signals(device, path) };

    // SAFETY: the device handle is live for as long as the thread uses it — teardown joins the
    // thread before the device context is freed.
    if unsafe { spawn_accept_loop(device) }.is_err() {
        crate::trace!("service configure: could not start the accept thread");
        // SAFETY: as above.
        unsafe { close_listener(device) };
        return STATUS_UNSUCCESSFUL;
    }

    device.set_transport_state(HTS_VSP_TRANSPORT_SERVICE);
    crate::trace!("service thread is ready; listening on port {port}");
    STATUS_SUCCESS
}

/// Close the listener and forget it (`ConfigureService`'s `cleanup:` label).
///
/// # Safety
/// `device` must be a live device context and no accept loop may be using the socket.
unsafe fn close_listener(device: &DeviceContext) {
    let listener = device.service_socket();
    if listener == INVALID_SOCKET {
        return;
    }
    device.set_service_socket(INVALID_SOCKET);
    // SAFETY: the socket is ours and this is the only close.
    unsafe {
        win32::wsa_event_select(listener, device.service_socket_event(), 0).ok();
        win32::close_socket(listener);
    }
}

/// Start the accept loop on its own thread (`deviceContext->ThreadHandle` in service mode).
///
/// # Safety
/// The device context must be live, the listener bound and event-selected, and no transport
/// thread may be running.
unsafe fn spawn_accept_loop(device: &mut DeviceContext) -> Result<(), ()> {
    let raw = device.device();
    // WDFDEVICE is a pointer; the thread re-derives the context from it each iteration.
    let device_bits = raw as usize;
    let handle = std::thread::Builder::new()
        .name("htsvsp-accept".to_string())
        .spawn(move || accept_main(device_bits as WDFDEVICE))
        .map_err(|_| ())?;
    device.thread_slot_mut().set(handle);
    Ok(())
}

/// `ServiceThread` (`network.cpp:949`): accept one peer at a time and hand it to a reader.
fn accept_main(device: WDFDEVICE) {
    // SAFETY: teardown joins this thread before the device context is freed, and the handle was
    // live when the thread was started.
    let context = unsafe { DEVICE_CONTEXT.get_raw(device.cast()) };
    if context.is_null() {
        return;
    }
    // SAFETY: the context is live and the events are device lifetime.
    let (terminate, accept_event, exited) = unsafe {
        (
            (*context).thread_event(),
            (*context).service_socket_event(),
            (*context).client_exited_event(),
        )
    };
    if [terminate, accept_event, exited]
        .iter()
        .any(|event| event.is_null())
    {
        crate::trace!("ServiceThread: a wait handle is NULL; refusing to run");
        // SAFETY: as above.
        unsafe { (*context).set_transport_state(HTS_VSP_TRANSPORT_NONE) };
        return;
    }

    loop {
        // SAFETY: as above; every field is an atomic or a device-lifetime handle.
        let connected = unsafe { (*context).client_socket() } != INVALID_SOCKET;
        let shape = WaitShape::of(connected);
        let events: [HANDLE; 2] = match shape {
            WaitShape::Accepting => [accept_event, terminate],
            WaitShape::Serving => [exited, terminate],
        };

        // SAFETY: both handles are live and non-null (checked above).
        let result = unsafe { win32::wsa_wait_for_events(&events, INFINITE_TIMEOUT) };

        if result == WSA_WAIT_EVENT_0 {
            if !accepts_new_connection(connected) {
                // The reader for this connection has left: reap it and go back to accepting.
                // SAFETY: as above.
                unsafe {
                    win32::wsa_reset_event(exited);
                    reap_connection(context);
                }
                continue;
            }
            // SAFETY: as above; the listener is event-selected on the accept event, and the enum
            // is what resets that event (a signalled accept event would starve the terminate
            // slot).
            unsafe { accept_one(context, accept_event) };
            continue;
        }
        if result == WSA_WAIT_EVENT_0 + shape.terminate_index() {
            crate::trace!("ServiceThread: terminate event");
            break;
        }
        if result == WSA_WAIT_FAILED {
            // Never spin on a broken wait: leave, and let the teardown or the next configure
            // rebuild the transport.
            crate::trace!(
                "ServiceThread: WSAWaitForMultipleEvents failed {:#x}; leaving the accept loop",
                win32::last_error()
            );
            // SAFETY: as above.
            unsafe { (*context).set_transport_state(HTS_VSP_TRANSPORT_NONE) };
            break;
        }
        // `WSA_WAIT_TIMEOUT` (cannot happen with an infinite wait) and
        // `WSA_WAIT_IO_COMPLETION` (the wait is not alertable) simply retry.
    }
}

/// One accept (`network.cpp:972-1011`): take the peer, event-select it on the client event, and
/// start the reader.
///
/// # Safety
/// `context` must be a live service-mode device context and `accept_event` its accept event.
unsafe fn accept_one(context: *mut DeviceContext, accept_event: HANDLE) {
    let listener = unsafe { (*context).service_socket() };
    if listener == INVALID_SOCKET {
        return;
    }
    // The enum clears the accept event *and* reports why it fired; without it the wait would
    // return on the same signalled event for ever.
    // SAFETY: the listener is event-selected on this event.
    if let Err(error) = unsafe { win32::wsa_enum_network_events(listener, accept_event) } {
        crate::trace!("WSAEnumNetworkEvents(service) error {error}");
    }
    // SAFETY: a live listening socket.
    let accepted = match unsafe { win32::accept_socket(listener) } {
        Ok(socket) => socket,
        Err(error) => {
            // `accept` failing is not fatal for a listener: the C++ traces and keeps waiting.
            crate::trace!("accept failure {error:#x}");
            return;
        }
    };

    // `WSAEventSelect(FD_READ)` on the peer, so the reader thread's wait sees data.
    // SAFETY: a live accepted socket and the device's client event.
    if let Err(error) =
        unsafe { win32::wsa_event_select(accepted, (*context).client_socket_event(), FD_READ) }
    {
        crate::trace!("WSAEventSelect(accepted) error {error:#x}");
        // SAFETY: the accepted socket is ours and nobody else has it.
        unsafe { win32::close_socket(accepted) };
        return;
    }

    // SAFETY: as above.
    unsafe {
        (*context).set_client_socket(accepted);
        // Clear the exit latch before the reader can set it: a peer that is already gone is then
        // still reported by the next wait rather than being missed.
        win32::wsa_reset_event((*context).client_exited_event());
        // A stale signal from the previous connection would be read as data on this one.
        win32::wsa_reset_event((*context).client_socket_event());
        (*context).set_transport_state(HTS_VSP_TRANSPORT_SERVICE);
    }

    // SAFETY: a live context with a connected, event-selected socket and the accept loop as the
    // only other thread.
    match unsafe { client::spawn_reader_for(&mut *context, ReaderSlot::Connection) } {
        Ok(()) => {
            crate::trace!("service: accepted a connection and started its reader");
        }
        Err(()) => {
            crate::trace!("service: could not start the reader; dropping the connection");
            // SAFETY: the socket is ours.
            unsafe {
                (*context).set_client_socket(INVALID_SOCKET);
                win32::wsa_event_select(accepted, (*context).client_socket_event(), 0).ok();
                win32::close_socket(accepted);
            }
        }
    }
}

/// Reap the connection whose reader has left: join it (it has finished, so this is immediate),
/// close the socket and leave the read queue alone.
///
/// Reads parked while no peer is connected are **kept**, which is what a listening port is for
/// (`network.cpp:739-746`); they are bounded by the serial timeouts and by F9's drain at teardown.
///
/// # Safety
/// `context` must be a live device context; called from the accept loop.
unsafe fn reap_connection(context: *mut DeviceContext) {
    // SAFETY: the slot is a device-lifetime box and the reader has signalled that it left.
    let outcome = unsafe {
        (*context)
            .reader_slot_mut()
            .join_bounded(THREAD_STOP_TIMEOUT_MS)
    };
    if outcome == JoinOutcome::TimedOut {
        crate::trace!(
            "service: the connection reader did not stop in {THREAD_STOP_TIMEOUT_MS}ms; detached"
        );
    }

    // SAFETY: as above.
    let socket = unsafe { (*context).client_socket() };
    if socket != INVALID_SOCKET {
        // SAFETY: the socket is ours and the reader that used it has gone.
        unsafe {
            (*context).set_client_socket(INVALID_SOCKET);
            win32::wsa_event_select(socket, (*context).client_socket_event(), 0).ok();
            win32::close_socket(socket);
            win32::wsa_reset_event((*context).client_socket_event());
        }
    }
    crate::trace!(
        "client read thread finished; back to accept (state {})",
        // SAFETY: as above.
        unsafe { (*context).transport_state() }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backlog_is_the_cpp_two() {
        assert_eq!(LISTEN_BACKLOG, 2);
    }

    #[test]
    fn one_connection_at_a_time_is_the_rule() {
        assert!(accepts_new_connection(false));
        assert!(!accepts_new_connection(true));
        assert_eq!(WaitShape::of(false), WaitShape::Accepting);
        assert_eq!(WaitShape::of(true), WaitShape::Serving);
    }

    #[test]
    fn the_terminate_event_is_the_last_slot_in_both_wait_shapes() {
        // The loop indexes results off a two-handle array; if the shapes ever disagree about
        // where the terminate event sits, a stop turns into an accept.
        assert_eq!(WaitShape::Accepting.terminate_index(), 1);
        assert_eq!(WaitShape::Serving.terminate_index(), 1);
        assert!(WaitShape::Serving.terminate_index() > 0);
    }
}
